//! Durable channel (newsletter) metadata and post-metadata writes.

use diesel::prelude::*;
use oxidezap_core::{ChannelInfo, ChannelRole};
use waproto::whatsapp as wa;

use crate::schema;
use crate::storage_proto::encode_storage_proto;
use crate::store::chat_rows::{ChatBump, bump_chat, ensure_preference_chat};
use crate::store::message_rows::{NewMessage, StoredRow, insert_message};
use crate::store::writer::ChangeSet;
use crate::types::{ChannelFollowSnapshot, StoredChannelPost};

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

/// Whether a metadata response may write `following` for `jid`: only when
/// no follow decision landed after the pre-request snapshot was taken. A
/// row known at snapshot time and gone since is a deletion the response
/// must not resurrect, reported as `None` (skip the channel entirely).
fn follow_write_allowed(
    expected: Option<&ChannelFollowSnapshot>,
    jid: &str,
    current: Option<(i32, i64)>,
) -> Option<bool> {
    let Some(expected) = expected else {
        return Some(true);
    };
    let before = expected.get(jid).copied();
    if before.is_some() && current.is_none() {
        return None;
    }
    Some(current.map_or(0, |(_, revision)| revision) == before.unwrap_or(0))
}

fn next_follow_revision(revision: i64) -> QueryResult<i64> {
    revision.checked_add(1).ok_or_else(|| {
        diesel::result::Error::SerializationError("follow revision exhausted".into())
    })
}

pub(super) fn upsert_channel_metadata(
    conn: &mut SqliteConnection,
    device_id: i32,
    channels: &[(String, String, Option<bool>, ChannelInfo)],
    expected: Option<&ChannelFollowSnapshot>,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::{channel_metadata, chats};
    let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
    for (jid, name, _muted, info) in channels {
        if !jid.ends_with("@newsletter") {
            continue;
        }
        let current: Option<(i32, i64)> = channel_metadata::table
            .filter(
                channel_metadata::device_id
                    .eq(device_id)
                    .and(channel_metadata::jid.eq(jid.as_str())),
            )
            .select((
                channel_metadata::following,
                channel_metadata::follow_revision,
            ))
            .first(conn)
            .optional()?;
        // A checked response whose follow state moved on still refreshes
        // the descriptive metadata, but preserves the newer follow
        // decision and its revision.
        let Some(write_following) = follow_write_allowed(expected, jid, current) else {
            continue;
        };
        let (following, follow_revision) = match (write_following, current) {
            (true, current) => (
                i32::from(info.following),
                next_follow_revision(current.map_or(0, |(_, revision)| revision))?,
            ),
            // Preserving a decision means a row holds it; the checked path
            // above already skipped a row deleted since the snapshot.
            (false, Some(current)) => current,
            (false, None) => continue,
        };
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
                channel_metadata::following.eq(following),
                channel_metadata::category.eq(info.category.as_deref()),
                channel_metadata::updated_at.eq(now_ms),
                channel_metadata::follow_revision.eq(follow_revision),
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
                channel_metadata::following.eq(following),
                channel_metadata::category.eq(info.category.as_deref()),
                channel_metadata::updated_at.eq(now_ms),
                channel_metadata::follow_revision.eq(follow_revision),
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
    let current_revision: Option<i64> = channel_metadata::table
        .filter(
            channel_metadata::device_id
                .eq(device_id)
                .and(channel_metadata::jid.eq(jid)),
        )
        .select(channel_metadata::follow_revision)
        .first(conn)
        .optional()?;
    // Every decision bumps the revision, even re-asserting the same state:
    // it is newer than any snapshot taken before it.
    let follow_revision = next_follow_revision(current_revision.unwrap_or(0))?;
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
            channel_metadata::follow_revision.eq(follow_revision),
        ))
        .on_conflict((channel_metadata::device_id, channel_metadata::jid))
        .do_update()
        .set((
            channel_metadata::following.eq(i32::from(following)),
            channel_metadata::updated_at.eq(now_ms),
            channel_metadata::follow_revision.eq(follow_revision),
        ))
        .execute(conn)?;
    cs.chats = true;
    Ok(())
}

pub(super) fn reconcile_subscribed_channels(
    conn: &mut SqliteConnection,
    device_id: i32,
    subscribed_jids: &[String],
    expected: Option<&ChannelFollowSnapshot>,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::channel_metadata::dsl;
    let now_ms = oxidezap_core::time::now_utc().timestamp_millis();
    let mut q = dsl::channel_metadata
        .filter(dsl::device_id.eq(device_id).and(dsl::following.eq(1)))
        .into_boxed();
    for chunk in subscribed_jids.chunks(500) {
        q = q.filter(diesel::dsl::not(dsl::jid.eq_any(chunk.to_vec())));
    }
    let candidates: Vec<(String, i64)> = q.select((dsl::jid, dsl::follow_revision)).load(conn)?;
    // A channel followed after the snapshot was taken is absent from the
    // older response through no fault of its own: its revision moved, so
    // the reconciliation leaves it followed.
    let stale: Vec<(String, i64)> = candidates
        .into_iter()
        .filter(|(jid, revision)| {
            expected.is_none_or(|expected| *revision == expected.get(jid).copied().unwrap_or(0))
        })
        .collect();
    let mut updated = 0usize;
    for (jid, revision) in &stale {
        updated += diesel::update(
            dsl::channel_metadata.filter(
                dsl::device_id
                    .eq(device_id)
                    .and(dsl::jid.eq(jid))
                    .and(dsl::follow_revision.eq(revision)),
            ),
        )
        .set((
            dsl::following.eq(0),
            dsl::updated_at.eq(now_ms),
            dsl::follow_revision.eq(next_follow_revision(*revision)?),
        ))
        .execute(conn)?;
    }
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

    let previous_head: Option<i64> = channel_post_meta::table
        .filter(channel_post_meta::device_id.eq(device_id))
        .filter(channel_post_meta::chat_jid.eq(chat_jid))
        .filter(channel_post_meta::server_id.gt(0))
        .select(diesel::dsl::max(channel_post_meta::server_id))
        .first(conn)?;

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
                scheduled_at_ms: None,
            },
            cs,
        )?;
        if !matches!(row_result, StoredRow::Skipped) {
            changed_any = true;
        }

        if row_result == StoredRow::Inserted && !post.is_from_me {
            let new = !post.revoked
                && super::read_state::counts_incoming(&post.kind)
                && previous_head.is_some_and(|head| post.server_id > head as u64);
            if new {
                bump_chat(
                    conn,
                    device_id,
                    chat_jid,
                    ChatBump {
                        msg_id: &post.message_id,
                        ts_ms: post.timestamp_ms,
                        preview: post.text.as_deref(),
                        kind: Some(&post.kind),
                        unread_delta: 1,
                    },
                )?;
            } else {
                use schema::messages as m;
                // Older posts fetched on demand are backfill, not new attention.
                diesel::update(
                    super::message_rows::message_row(device_id, chat_jid, &post.message_id)
                        .filter(m::from_me.eq(false)),
                )
                .set((m::viewport_read.eq(true), m::unread_live.eq(false)))
                .execute(conn)?;
            }
        }

        // Track channel-specific server id & view count monotonically so a
        // response omitting `views_count` or finishing out of order never
        // erases or lowers a saved count. A first-seen (or changed) server
        // id is news on its own: a live-received post whose body already
        // matches is skipped by `insert_message`, and with no view count
        // either side nothing else would tell the timeline to reload and
        // pick the id up.
        let prev_meta: Option<(i64, Option<i64>)> = channel_post_meta::table
            .filter(
                channel_post_meta::device_id
                    .eq(device_id)
                    .and(channel_post_meta::chat_jid.eq(chat_jid))
                    .and(channel_post_meta::message_id.eq(&post.message_id)),
            )
            .select((channel_post_meta::server_id, channel_post_meta::views_count))
            .first(conn)
            .optional()?;
        let prev_views = prev_meta.and_then(|(_, views)| views);
        let merged_views = match (
            prev_views,
            post.views_count.and_then(|v| i64::try_from(v).ok()),
        ) {
            (Some(old), Some(new)) => Some(old.max(new)),
            (Some(old), None) => Some(old),
            (None, new) => new,
        };
        // Zero is "the fetch did not carry one", not an id: it must not
        // erase a known server id.
        let merged_server_id = match prev_meta {
            Some((old, _)) if post.server_id == 0 => old,
            _ => post.server_id as i64,
        };
        if prev_views != merged_views || prev_meta.is_none_or(|(old, _)| old != merged_server_id) {
            changed_any = true;
        }
        diesel::insert_into(channel_post_meta::table)
            .values((
                channel_post_meta::device_id.eq(device_id),
                channel_post_meta::chat_jid.eq(chat_jid),
                channel_post_meta::message_id.eq(&post.message_id),
                channel_post_meta::server_id.eq(merged_server_id),
                channel_post_meta::views_count.eq(merged_views),
            ))
            .on_conflict((
                channel_post_meta::device_id,
                channel_post_meta::chat_jid,
                channel_post_meta::message_id,
            ))
            .do_update()
            .set((
                channel_post_meta::server_id.eq(merged_server_id),
                channel_post_meta::views_count.eq(merged_views),
            ))
            .execute(conn)?;

        // Apply revoked/edited flags if the channel post carried them,
        // refreshing text/proto/kind on a newer edit and marking `changed_any`
        // whenever an older post actually changes.
        if post.revoked {
            use schema::messages as m;
            let rows = super::message_rows::message_row(device_id, chat_jid, &post.message_id)
                .filter(super::read_state::unread_candidate())
                .select(m::id)
                .load::<i64>(conn)?;
            for row in rows {
                super::read_state::remove_row_badge(conn, device_id, chat_jid, row)?;
            }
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
                        .on_conflict((
                            r::device_id,
                            r::chat_jid,
                            r::msg_id,
                            r::sender_jid,
                            r::target_author,
                        ))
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
    // Backfill inserts rows without a live bump, so a channel populated
    // entirely this way would keep the preference row's zero activity
    // timestamp: preview visible, sort position and displayed time wrong.
    if super::chat_rows::advance_chat_activity_to_newest(conn, device_id, chat_jid)? {
        changed_any = true;
    }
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
        // Backfill-only activity still sorts and displays: the head post's
        // timestamp is the chat's activity time, not the preference row's 0.
        assert_eq!(
            owned_chat.last_message_at.map(|at| at.timestamp_millis()),
            Some(1_700_000_003_000)
        );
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

    #[tokio::test]
    async fn fetched_server_id_without_views_notifies_timeline() {
        use std::sync::Arc;
        use wacore::types::events::{BatchOrigin, Event, InboundMessage, MessageBatch};
        use wacore::types::message::MessageSource;

        let sqlite = SqliteStore::open(&format!(
            "file:channels_server_id_test_{}?mode=memory&cache=shared",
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
        let ch = "120363000000000011@newsletter";
        let jid: wacore_binary::jid::Jid = ch.parse().unwrap();

        // Live-received post: body stored, no channel_post_meta row.
        let info = wacore::types::message::MessageInfo {
            id: "LIVE1".into(),
            timestamp: wacore::Timestamp::from_millis(1_700_000_004_000).unwrap(),
            source: MessageSource {
                chat: jid.clone(),
                sender: jid.clone(),
                is_from_me: false,
                ..Default::default()
            },
            ..Default::default()
        };
        let msg = {
            let mut msg = wa::Message::default();
            msg.conversation = Some("live post".into());
            msg
        };
        let batch = MessageBatch::builder()
            .messages(Arc::from(vec![
                InboundMessage::builder()
                    .info(Arc::new(info))
                    .message(Arc::new(msg))
                    .build(),
            ]))
            .origin(BatchOrigin::Live)
            .build();
        store
            .handler()
            .handle_event(Arc::new(Event::Messages(batch)));
        store.flush().await.unwrap();
        let before = store.messages(&jid, None, 10).await.unwrap();
        assert_eq!(before.len(), 1);
        assert_eq!(before[0].channel_server_id, None);

        // The fetch returns the same body plus a server id and no view
        // count: the id alone must invalidate the timeline.
        let mut changes = store.subscribe();
        store
            .store_channel_messages(
                ch.into(),
                vec![StoredChannelPost {
                    message_id: "LIVE1".into(),
                    server_id: 555,
                    timestamp_ms: 1_700_000_004_000,
                    is_from_me: false,
                    kind: "text".into(),
                    text: Some("live post".into()),
                    proto: None,
                    views_count: None,
                    revoked: false,
                    edited_at_ms: None,
                    reactions: vec![],
                }],
            )
            .unwrap();
        store.flush().await.unwrap();

        let mut notified = false;
        while let Ok(change) = changes.try_recv() {
            if matches!(change, crate::types::StoreChange::Messages { chat } if chat == jid) {
                notified = true;
            }
        }
        assert!(notified, "server-id-only update must notify the timeline");
        let after = store.messages(&jid, None, 10).await.unwrap();
        assert_eq!(after[0].channel_server_id, Some(555));
        assert_eq!(after[0].views_count, None);
    }

    #[tokio::test]
    async fn stale_metadata_response_cannot_undo_follow_decisions() {
        let sqlite = SqliteStore::open(&format!(
            "file:channels_follow_revision_test_{}?mode=memory&cache=shared",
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
        let a = "120363000000000021@newsletter";
        let b = "120363000000000022@newsletter";
        let c = "120363000000000023@newsletter";
        let info = |following: bool, subscriber_count: u64| ChannelInfo {
            role: ChannelRole::Subscriber,
            verified: false,
            subscriber_count,
            description: None,
            invite_code: None,
            picture_url: None,
            following,
            category: None,
        };

        store
            .upsert_channel_metadata(vec![
                (a.into(), "A".into(), None, info(true, 10)),
                (b.into(), "B".into(), None, info(true, 20)),
            ])
            .unwrap();
        store.flush().await.unwrap();

        // Snapshot taken before the (simulated) list_subscribed() request;
        // while it is in flight the user follows C and unfollows B.
        let snapshot = store.channel_follow_snapshot().await.unwrap();
        store.set_channel_following(c.into(), true).unwrap();
        store.set_channel_following(b.into(), false).unwrap();
        store.flush().await.unwrap();

        // The older response arrives: it lists A and B, not C, and carries
        // B as followed. Neither decision may be undone, but B's
        // descriptive metadata still refreshes.
        store
            .apply_subscribed_channels(vec![a.into(), b.into()], snapshot.clone())
            .unwrap();
        store
            .apply_channel_metadata(
                vec![
                    (b.into(), "B".into(), None, info(true, 999)),
                    (c.into(), "C".into(), None, info(false, 30)),
                ],
                snapshot,
            )
            .unwrap();
        store.flush().await.unwrap();

        async fn following(store: &ChatStore, jid: &str) -> ChannelInfo {
            store
                .chat(&jid.parse().unwrap())
                .await
                .unwrap()
                .unwrap()
                .channel_info
                .unwrap()
        }
        assert!(following(&store, a).await.following);
        let b_info = following(&store, b).await;
        assert!(!b_info.following, "stale response resurrected the unfollow");
        assert_eq!(b_info.subscriber_count, 999);
        assert!(
            following(&store, c).await.following,
            "stale reconciliation undid the new follow"
        );
    }
}
