//! Durable channel (newsletter) metadata and post-metadata writes.

use diesel::prelude::*;
use oxidezap_core::{ChannelInfo, ChannelRole};
use waproto::whatsapp as wa;

use crate::schema;
use crate::storage_proto::encode_storage_proto;
use crate::store::chat_rows::ensure_preference_chat;
use crate::store::message_rows::{NewMessage, StoredRow, insert_message};
use crate::store::writer::ChangeSet;
use crate::types::StoredChannelPost;

fn role_to_db(role: ChannelRole) -> &'static str {
    match role {
        ChannelRole::Owner => "owner",
        ChannelRole::Admin => "admin",
        ChannelRole::Subscriber => "subscriber",
        ChannelRole::Guest => "guest",
    }
}

pub(crate) fn role_from_db(raw: &str) -> ChannelRole {
    match raw {
        "owner" => ChannelRole::Owner,
        "admin" => ChannelRole::Admin,
        "guest" => ChannelRole::Guest,
        _ => ChannelRole::Subscriber,
    }
}

pub(super) fn upsert_channel_metadata(
    conn: &mut SqliteConnection,
    device_id: i32,
    channels: &[(String, String, Option<bool>, ChannelInfo)],
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::{channel_metadata, chats};
    let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
    for (jid, name, muted, info) in channels {
        if !jid.ends_with("@newsletter") {
            continue;
        }
        // Ensure a `chats` row exists for every followed/owned channel so it
        // appears in the chat list immediately even before any message arrives.
        ensure_preference_chat(conn, device_id, jid)?;
        if !name.is_empty() {
            diesel::update(
                chats::table.filter(
                    chats::device_id
                        .eq(device_id)
                        .and(chats::jid.eq(jid))
                        .and(chats::name.is_null().or(chats::name.eq(""))),
                ),
            )
            .set(chats::name.eq(name.as_str()))
            .execute(conn)?;
        }
        if let Some(is_muted) = muted {
            let until = is_muted.then_some(i64::MAX);
            diesel::update(
                chats::table.filter(chats::device_id.eq(device_id).and(chats::jid.eq(jid))),
            )
            .set((
                chats::muted_until.eq(until),
                chats::mute_appstate_seen.eq(true),
            ))
            .execute(conn)?;
        }
        diesel::insert_into(channel_metadata::table)
            .values((
                channel_metadata::device_id.eq(device_id),
                channel_metadata::jid.eq(jid.as_str()),
                channel_metadata::role.eq(role_to_db(info.role)),
                channel_metadata::verified.eq(i32::from(info.verified)),
                channel_metadata::subscriber_count.eq(info.subscriber_count as i64),
                channel_metadata::description.eq(info.description.as_deref()),
                channel_metadata::invite_code.eq(info.invite_code.as_deref()),
                channel_metadata::picture_url.eq(info.picture_url.as_deref()),
                channel_metadata::following.eq(i32::from(info.following)),
                channel_metadata::category.eq(info.category.as_deref()),
                channel_metadata::updated_at.eq(now_ms),
            ))
            .on_conflict((channel_metadata::device_id, channel_metadata::jid))
            .do_update()
            .set((
                channel_metadata::role.eq(role_to_db(info.role)),
                channel_metadata::verified.eq(i32::from(info.verified)),
                channel_metadata::subscriber_count.eq(info.subscriber_count as i64),
                channel_metadata::description.eq(info.description.as_deref()),
                channel_metadata::invite_code.eq(info.invite_code.as_deref()),
                channel_metadata::picture_url.eq(info.picture_url.as_deref()),
                channel_metadata::following.eq(i32::from(info.following)),
                channel_metadata::category.eq(info.category.as_deref()),
                channel_metadata::updated_at.eq(now_ms),
            ))
            .execute(conn)?;
        cs.chats = true;
    }
    Ok(())
}

pub(super) fn set_channel_following(
    conn: &mut SqliteConnection,
    device_id: i32,
    jid: &str,
    following: bool,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::channel_metadata::dsl;
    let updated = diesel::update(
        dsl::channel_metadata.filter(dsl::device_id.eq(device_id).and(dsl::jid.eq(jid))),
    )
    .set(dsl::following.eq(i32::from(following)))
    .execute(conn)?;
    if updated > 0 {
        cs.chats = true;
    }
    Ok(())
}

pub(super) fn store_channel_messages(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat_jid: &str,
    posts: &[StoredChannelPost],
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    if posts.is_empty() || !chat_jid.ends_with("@newsletter") {
        return Ok(());
    }
    use schema::{channel_post_meta, chats};
    ensure_preference_chat(conn, device_id, chat_jid)?;

    let mut newest: Option<(i64, Option<&str>, &str)> = None;
    let mut changed_any = false;
    for post in posts {
        let encoded = post.proto.as_deref().map(encode_storage_proto);
        let (proto_bytes, proto_codec) = match &encoded {
            Some((bytes, codec)) => (Some(bytes.as_slice()), *codec),
            None => (None, 0),
        };
        let row_result = insert_message(
            conn,
            device_id,
            NewMessage {
                chat_jid,
                msg_id: &post.message_id,
                sender_jid: chat_jid,
                from_me: post.is_from_me,
                timestamp_ms: post.timestamp_ms,
                kind: &post.kind,
                text: post.text.as_deref(),
                proto: proto_bytes,
                proto_codec,
                rendition_parent_id: None,
                status: waproto::whatsapp::web_message_info::Status::READ as i32,
                history_status: None,
                starred: false,
                overwrite: true,
            },
            cs,
        )?;
        if !matches!(row_result, StoredRow::Skipped) {
            changed_any = true;
        }

        // Track channel-specific server id & view count independently of proto.
        let views_db = post.views_count.map(|v| v as i64);
        diesel::insert_into(channel_post_meta::table)
            .values((
                channel_post_meta::device_id.eq(device_id),
                channel_post_meta::chat_jid.eq(chat_jid),
                channel_post_meta::message_id.eq(&post.message_id),
                channel_post_meta::server_id.eq(post.server_id as i64),
                channel_post_meta::views_count.eq(views_db),
            ))
            .on_conflict((
                channel_post_meta::device_id,
                channel_post_meta::chat_jid,
                channel_post_meta::message_id,
            ))
            .do_update()
            .set((
                channel_post_meta::server_id.eq(post.server_id as i64),
                channel_post_meta::views_count.eq(views_db),
            ))
            .execute(conn)?;

        if newest.is_none_or(|(ts, _, _)| post.timestamp_ms >= ts) {
            newest = Some((post.timestamp_ms, post.text.as_deref(), &post.kind));
        }

        // Apply revoked/edited flags if the channel post carried them.
        if post.revoked {
            diesel::update(
                schema::messages::table.filter(
                    schema::messages::device_id
                        .eq(device_id)
                        .and(schema::messages::chat_jid.eq(chat_jid))
                        .and(schema::messages::msg_id.eq(&post.message_id)),
                ),
            )
            .set(schema::messages::revoked.eq(true))
            .execute(conn)?;
        } else if let Some(edited_ms) = post.edited_at_ms {
            diesel::update(
                schema::messages::table.filter(
                    schema::messages::device_id
                        .eq(device_id)
                        .and(schema::messages::chat_jid.eq(chat_jid))
                        .and(schema::messages::msg_id.eq(&post.message_id)),
                ),
            )
            .set(schema::messages::edited_at_ms.eq(Some(edited_ms)))
            .execute(conn)?;
        }

        // Unused warning guard if wa::Message isn't imported directly elsewhere.
        let _: Option<&wa::Message> = post.proto.as_deref();
    }

    if let Some((ts, preview, kind)) = newest {
        let updated = diesel::update(
            chats::table.filter(
                chats::device_id
                    .eq(device_id)
                    .and(chats::jid.eq(chat_jid))
                    .and(chats::last_message_ts.le(ts)),
            ),
        )
        .set((
            chats::last_message_ts.eq(ts),
            chats::last_message_preview.eq(preview),
            chats::last_message_kind.eq(Some(kind)),
        ))
        .execute(conn)?;
        if updated > 0 {
            cs.chats = true;
        }
    }

    if changed_any {
        cs.message_chats.insert(chat_jid.to_owned());
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::ChatStore;
    use crate::types::ChatArchiveFilter;
    use whatsapp_rust_sqlite_storage::SqliteStore;

    #[tokio::test]
    async fn channel_metadata_and_posts_persist_and_round_trip() {
        let sqlite = SqliteStore::open(&format!(
            "file:channels_test_{}?mode=memory&cache=shared",
            std::process::id()
        ))
        .await
        .unwrap();
        sqlite
            .database()
            .provision_device(sqlite.device_id())
            .await
            .unwrap();
        let store = ChatStore::new(&sqlite).await.unwrap();
        let owned = "120363000000000001@newsletter";
        let followed = "120363000000000002@newsletter";

        store
            .upsert_channel_metadata(vec![
                (
                    owned.into(),
                    "My Channel".into(),
                    Some(false),
                    ChannelInfo {
                        role: ChannelRole::Owner,
                        verified: true,
                        subscriber_count: 42,
                        description: Some("Updates".into()),
                        invite_code: Some("abc123".into()),
                        picture_url: None,
                        following: true,
                        category: None,
                    },
                ),
                (
                    followed.into(),
                    "News".into(),
                    Some(true),
                    ChannelInfo {
                        role: ChannelRole::Subscriber,
                        verified: false,
                        subscriber_count: 1000,
                        description: None,
                        invite_code: None,
                        picture_url: None,
                        following: true,
                        category: None,
                    },
                ),
            ])
            .unwrap();

        let posts = (1..=3)
            .map(|i| StoredChannelPost {
                message_id: format!("M{i}"),
                server_id: 100 + i,
                timestamp_ms: 1_700_000_000_000 + (i as i64) * 1000,
                is_from_me: true,
                kind: "text".into(),
                text: Some(format!("Post {i}")),
                proto: None,
                views_count: Some(i * 10),
                revoked: false,
                edited_at_ms: None,
            })
            .collect();
        store.store_channel_messages(owned.into(), posts).unwrap();
        store.flush().await.unwrap();

        let chats = store
            .chats_page(ChatArchiveFilter::All, None, 20)
            .await
            .unwrap();
        assert_eq!(chats.len(), 2);
        let owned_chat = chats.iter().find(|c| c.jid.to_string() == owned).unwrap();
        let info = owned_chat.channel_info.as_ref().unwrap();
        assert_eq!(info.role, ChannelRole::Owner);
        assert!(info.verified);
        assert_eq!(info.subscriber_count, 42);
        assert_eq!(info.invite_code.as_deref(), Some("abc123"));

        let (count, oldest) = store
            .channel_post_count_and_oldest_server_id(owned)
            .await
            .unwrap();
        assert_eq!(count, 3);
        assert_eq!(oldest, Some(101));

        let jid = owned.parse().unwrap();
        let msgs = store.messages(&jid, None, 10).await.unwrap();
        assert_eq!(msgs.len(), 3);
        let m3 = msgs.iter().find(|m| m.id == "M3").unwrap();
        assert_eq!(m3.channel_server_id, Some(103));
        assert_eq!(m3.views_count, Some(30));

        // Unfollow persists.
        store.set_channel_following(followed.into(), false).unwrap();
        store.flush().await.unwrap();
        let followed_chat = store
            .chat(&followed.parse().unwrap())
            .await
            .unwrap()
            .unwrap();
        assert!(!followed_chat.channel_info.unwrap().following);
    }
}
