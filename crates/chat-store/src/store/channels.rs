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
    for (jid, name, _muted, info) in channels {
        if !jid.ends_with("@newsletter") {
            continue;
        }
        // Ensure a `chats` row exists for every followed/owned channel so it
        // appears in the chat list immediately even before any message arrives.
        ensure_preference_chat(conn, device_id, jid)?;
        if !name.is_empty() {
            diesel::update(
                chats::table.filter(chats::device_id.eq(device_id).and(chats::jid.eq(jid))),
            )
            .set(chats::name.eq(name.as_str()))
            .execute(conn)?;
        }
        // Mute metadata is written exclusively by `apply_channel_mute_metadata`
        // with a pre-request revision check so an in-flight sync never undoes a
        // newer user mute/unmute decision.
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
    if !jid.ends_with("@newsletter") {
        return Ok(());
    }
    use schema::channel_metadata;
    let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
    diesel::insert_into(channel_metadata::table)
        .values((
            channel_metadata::device_id.eq(device_id),
            channel_metadata::jid.eq(jid),
            channel_metadata::role.eq(role_to_db(ChannelRole::Subscriber)),
            channel_metadata::verified.eq(0),
            channel_metadata::subscriber_count.eq(0_i64),
            channel_metadata::description.eq(Option::<&str>::None),
            channel_metadata::invite_code.eq(Option::<&str>::None),
            channel_metadata::picture_url.eq(Option::<&str>::None),
            channel_metadata::following.eq(i32::from(following)),
            channel_metadata::category.eq(Option::<&str>::None),
            channel_metadata::updated_at.eq(now_ms),
        ))
        .on_conflict((channel_metadata::device_id, channel_metadata::jid))
        .do_update()
        .set((
            channel_metadata::following.eq(i32::from(following)),
            channel_metadata::updated_at.eq(now_ms),
        ))
        .execute(conn)?;
    cs.chats = true;
    Ok(())
}

pub(super) fn reconcile_subscribed_channels(
    conn: &mut SqliteConnection,
    device_id: i32,
    subscribed_jids: &[String],
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::channel_metadata::dsl;
    let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
    let updated = if subscribed_jids.is_empty() {
        diesel::update(
            dsl::channel_metadata.filter(dsl::device_id.eq(device_id).and(dsl::following.eq(1))),
        )
        .set((dsl::following.eq(0), dsl::updated_at.eq(now_ms)))
        .execute(conn)?
    } else {
        let mut q = dsl::channel_metadata
            .filter(dsl::device_id.eq(device_id).and(dsl::following.eq(1)))
            .into_boxed();
        for chunk in subscribed_jids.chunks(500) {
            q = q.filter(diesel::dsl::not(dsl::jid.eq_any(chunk.to_vec())));
        }
        let stale: Vec<String> = q.select(dsl::jid).load(conn)?;
        let mut total = 0usize;
        for chunk in stale.chunks(500) {
            total += diesel::update(
                dsl::channel_metadata
                    .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(chunk))),
            )
            .set((dsl::following.eq(0), dsl::updated_at.eq(now_ms)))
            .execute(conn)?;
        }
        total
    };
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
    use schema::channel_post_meta;
    ensure_preference_chat(conn, device_id, chat_jid)?;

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

        // Track channel-specific server id & view count monotonically so a
        // response omitting `views_count` or finishing out of order never
        // erases or lowers a saved count.
        let prev_views: Option<Option<i64>> = channel_post_meta::table
            .filter(
                channel_post_meta::device_id
                    .eq(device_id)
                    .and(channel_post_meta::chat_jid.eq(chat_jid))
                    .and(channel_post_meta::message_id.eq(&post.message_id)),
            )
            .select(channel_post_meta::views_count)
            .first(conn)
            .optional()?;
        let merged_views = match (
            prev_views.flatten(),
            post.views_count.and_then(|v| i64::try_from(v).ok()),
        ) {
            (Some(old), Some(new)) => Some(old.max(new)),
            (Some(old), None) => Some(old),
            (None, new) => new,
        };
        if prev_views.flatten() != merged_views {
            changed_any = true;
        }
        diesel::insert_into(channel_post_meta::table)
            .values((
                channel_post_meta::device_id.eq(device_id),
                channel_post_meta::chat_jid.eq(chat_jid),
                channel_post_meta::message_id.eq(&post.message_id),
                channel_post_meta::server_id.eq(post.server_id as i64),
                channel_post_meta::views_count.eq(merged_views),
            ))
            .on_conflict((
                channel_post_meta::device_id,
                channel_post_meta::chat_jid,
                channel_post_meta::message_id,
            ))
            .do_update()
            .set((
                channel_post_meta::server_id.eq(post.server_id as i64),
                channel_post_meta::views_count.eq(merged_views),
            ))
            .execute(conn)?;

        // Apply revoked/edited flags if the channel post carried them,
        // refreshing text/proto/kind on a newer edit and marking `changed_any`
        // whenever an older post actually changes.
        if post.revoked {
            let updated = diesel::update(
                schema::messages::table.filter(
                    schema::messages::device_id
                        .eq(device_id)
                        .and(schema::messages::chat_jid.eq(chat_jid))
                        .and(schema::messages::msg_id.eq(&post.message_id))
                        .and(schema::messages::revoked.eq(false)),
                ),
            )
            .set((
                schema::messages::revoked.eq(true),
                schema::messages::text_content.eq(Option::<&str>::None),
                schema::messages::proto.eq(Option::<&[u8]>::None),
                schema::messages::proto_codec.eq(0),
            ))
            .execute(conn)?;
            if updated > 0 {
                changed_any = true;
            }
        } else if let Some(edited_ms) = post.edited_at_ms {
            let updated = diesel::update(
                schema::messages::table.filter(
                    schema::messages::device_id
                        .eq(device_id)
                        .and(schema::messages::chat_jid.eq(chat_jid))
                        .and(schema::messages::msg_id.eq(&post.message_id))
                        .and(schema::messages::revoked.eq(false))
                        .and(
                            schema::messages::edited_at_ms
                                .is_null()
                                .or(schema::messages::edited_at_ms.lt(edited_ms)),
                        ),
                ),
            )
            .set((
                schema::messages::kind.eq(&post.kind),
                schema::messages::text_content.eq(post.text.as_deref()),
                schema::messages::proto.eq(proto_bytes),
                schema::messages::proto_codec.eq(proto_codec),
                schema::messages::edited_at_ms.eq(Some(edited_ms)),
            ))
            .execute(conn)?;
            if updated > 0 {
                changed_any = true;
            }
        }

        // Persist aggregate channel reaction totals (`sender_jid = "count:<N>:<emoji>"`)
        // so reloaded/backfilled channel posts retain their reaction counts without
        // colliding when two emojis share a count, and clear stale rows on empty refresh.
        {
            use schema::reactions::dsl as r;
            let existing: Vec<(String, String)> = r::reactions
                .filter(
                    r::device_id
                        .eq(device_id)
                        .and(r::chat_jid.eq(chat_jid))
                        .and(r::msg_id.eq(&post.message_id))
                        .and(r::sender_jid.like("count:%")),
                )
                .select((r::emoji, r::sender_jid))
                .load(conn)?;
            let mut desired: Vec<(String, String)> = post
                .reactions
                .iter()
                .filter(|(code, count)| *count > 0 && !code.is_empty())
                .map(|(code, count)| (code.clone(), format!("count:{count}:{code}")))
                .collect();
            desired.sort();
            let mut existing_sorted = existing;
            existing_sorted.sort();
            if existing_sorted != desired {
                diesel::delete(
                    r::reactions.filter(
                        r::device_id
                            .eq(device_id)
                            .and(r::chat_jid.eq(chat_jid))
                            .and(r::msg_id.eq(&post.message_id))
                            .and(r::sender_jid.like("count:%")),
                    ),
                )
                .execute(conn)?;
                for (code, count_key) in &desired {
                    diesel::insert_into(r::reactions)
                        .values((
                            r::device_id.eq(device_id),
                            r::chat_jid.eq(chat_jid),
                            r::msg_id.eq(&post.message_id),
                            r::sender_jid.eq(count_key.as_str()),
                            r::emoji.eq(code.as_str()),
                            r::ts_ms.eq(post.timestamp_ms),
                        ))
                        .on_conflict((r::device_id, r::chat_jid, r::msg_id, r::sender_jid))
                        .do_update()
                        .set((r::emoji.eq(code.as_str()), r::ts_ms.eq(post.timestamp_ms)))
                        .execute(conn)?;
                }
                changed_any = true;
            }
        }

        // Unused warning guard if wa::Message isn't imported directly elsewhere.
        let _: Option<&wa::Message> = post.proto.as_deref();
    }

    // Recompute the chat preview directly from the authoritative stored
    // messages so a stale refresh payload never overwrites an edited or
    // revoked head post.
    super::chat_rows::recompute_chat_preview(conn, device_id, chat_jid)?;
    if changed_any {
        cs.chats = true;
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
                reactions: vec![],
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

    #[tokio::test]
    async fn clearing_channel_post_reactions_deletes_stale_count_rows() {
        let sqlite = SqliteStore::open(&format!(
            "file:channels_rx_clear_test_{}?mode=memory&cache=shared",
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
        let ch = "120363000000000009@newsletter";
        let jid: wacore_binary::jid::Jid = ch.parse().unwrap();

        let post_with_rx = StoredChannelPost {
            message_id: "M1".into(),
            server_id: 201,
            timestamp_ms: 1_700_000_001_000,
            is_from_me: false,
            kind: "text".into(),
            text: Some("hello".into()),
            proto: None,
            views_count: Some(5),
            revoked: false,
            edited_at_ms: None,
            reactions: vec![("👍".into(), 3), ("🔥".into(), 1)],
        };
        store
            .store_channel_messages(ch.into(), vec![post_with_rx.clone()])
            .unwrap();
        store.flush().await.unwrap();

        let rx = store.reactions(&jid, "M1").await.unwrap();
        assert_eq!(rx.len(), 2);

        let cleared = StoredChannelPost {
            reactions: vec![],
            ..post_with_rx
        };
        store
            .store_channel_messages(ch.into(), vec![cleared])
            .unwrap();
        store.flush().await.unwrap();

        let rx_after = store.reactions(&jid, "M1").await.unwrap();
        assert!(
            rx_after.is_empty(),
            "expected stale count:% rows to clear, got {rx_after:?}"
        );
    }

    #[tokio::test]
    async fn channel_reactions_with_equal_counts_both_persist_without_jid_parse() {
        let sqlite = SqliteStore::open(&format!(
            "file:channels_rx_equal_test_{}?mode=memory&cache=shared",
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
        let ch = "120363000000000010@newsletter";
        let jid: wacore_binary::jid::Jid = ch.parse().unwrap();

        let post = StoredChannelPost {
            message_id: "M2".into(),
            server_id: 202,
            timestamp_ms: 1_700_000_002_000,
            is_from_me: false,
            kind: "text".into(),
            text: Some("equal counts".into()),
            proto: None,
            views_count: Some(10),
            revoked: false,
            edited_at_ms: None,
            reactions: vec![("👍".into(), 5), ("🔥".into(), 5)],
        };
        store.store_channel_messages(ch.into(), vec![post]).unwrap();
        store.flush().await.unwrap();

        let rx = store.reactions(&jid, "M2").await.unwrap();
        assert_eq!(rx.len(), 2);
        assert!(rx.iter().all(|r| r.count == Some(5)));
    }
}
