//! Message edits, from every direction they arrive by: the inbound
//! `MESSAGE_EDIT`, this client's own edit, and the stale copy a history chunk
//! carries.

use diesel::prelude::*;
use waproto::whatsapp as wa;

use crate::schema;
use crate::store::chat_rows::{ChatBump, bump_chat, refresh_preview_if_latest};
use crate::store::message_identity::{resolve_target, stored_sender};
use crate::store::message_rows::RowSource;
use crate::store::writer::ChangeSet;

/// Apply an edit to its target row. Monotonic on `edited_at_ms` so a replayed
/// or stale (e.g. history-sync) edit can't roll back a newer one. An edit
/// arriving before its target (offline drain reordering) materializes the
/// edited content up front — `insert_message` skips edited rows, so the
/// original's later arrival can't show pre-edit text. Returns whether the
/// chat-list preview changed.
/// The source affects only a newly inserted placeholder. An
/// existing live target keeps its original unread eligibility.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_edit(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    from_me: bool,
    new_text: Option<&str>,
    new_kind: &str,
    new_proto: &[u8],
    ts_ms: i64,
    source: RowSource,
    changes: &mut ChangeSet,
) -> QueryResult<bool> {
    use schema::messages::dsl;
    if let Some(target) =
        resolve_target(conn, device_id, chat, target_id, from_me, sender, changes)?
    {
        let updated = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(target.id))
                // A tombstone absorbs edits too: revoked content must not resurface.
                .filter(dsl::revoked.eq(false))
                .filter(dsl::kind.ne("view_once"))
                // An edit must not replace a pending envelope (and its
                // reveal) with posted content before its time.
                .filter(dsl::kind.ne(crate::materialize::KIND_SCHEDULED_MESSAGE))
                .filter(dsl::edited_at_ms.is_null().or(dsl::edited_at_ms.le(ts_ms))),
        )
        .set((
            dsl::text_content.eq(new_text),
            dsl::kind.eq(new_kind),
            dsl::proto.eq(Some(new_proto)),
            // Edit protos are stored raw (see the module docs in
            // `storage_proto`): a row compressed earlier must come back to raw
            // here, or the reader would decompress plain protobuf.
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::edited_at_ms.eq(Some(ts_ms)),
        ))
        .execute(conn)?;
        if updated == 0 {
            // An edit may be the only evidence of the original position.
            // An early revoke still owns the content and deletion time.
            if source.starts_as_backfill() && !from_me {
                let repaired = diesel::update(
                    dsl::messages
                        .filter(dsl::id.eq(target.id))
                        .filter(dsl::revoked.eq(true))
                        .filter(dsl::kind.eq("unknown"))
                        .filter(dsl::seed_revoke_ms.is_null())
                        .filter(dsl::proto.is_null()),
                )
                .set((
                    dsl::seed_revoke_ms.eq(dsl::timestamp_ms.nullable()),
                    dsl::timestamp_ms.eq(ts_ms),
                    dsl::edited_at_ms.eq(Some(ts_ms)),
                    dsl::kind.eq(new_kind),
                    dsl::unread_backfill.eq(true),
                ))
                .execute(conn)?;
                if repaired > 0 {
                    let old_ts = dsl::messages
                        .filter(dsl::id.eq(target.id))
                        .select(dsl::seed_revoke_ms)
                        .first::<Option<i64>>(conn)?;
                    if let Some(old_ts) = old_ts {
                        super::chat_rows::reconcile_chat_head_after_timestamp_change(
                            conn, device_id, chat, old_ts, ts_ms,
                        )?;
                    }
                    return Ok(true);
                }
            }
            return Ok(false);
        }
        return refresh_preview_if_latest(
            conn,
            device_id,
            chat,
            target_id,
            new_text,
            Some(new_kind),
        );
    }

    let sender = stored_sender(sender, from_me);
    let inserted = diesel::insert_into(dsl::messages)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(chat),
            dsl::msg_id.eq(target_id),
            dsl::sender_jid.eq(&sender),
            dsl::from_me.eq(from_me),
            dsl::timestamp_ms.eq(ts_ms),
            dsl::kind.eq(new_kind),
            dsl::text_content.eq(new_text),
            dsl::proto.eq(Some(new_proto)),
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::status.eq(if from_me {
                wa::web_message_info::Status::SERVER_ACK as i32
            } else {
                wa::web_message_info::Status::DELIVERY_ACK as i32
            }),
            dsl::edited_at_ms.eq(Some(ts_ms)),
            dsl::received_as_shared_history.eq(source == RowSource::SharedHistory),
            dsl::unread_live.eq(source == RowSource::Live && !from_me),
            dsl::unread_backfill.eq(source.starts_as_backfill() && !from_me),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?
        > 0;
    if !inserted || chat == super::status_posts::POSTS {
        return Ok(false);
    }
    // The message DID happen — the chat must exist, order by it and badge it
    // exactly as if the (never-seen) original had landed.
    bump_chat(
        conn,
        device_id,
        chat,
        ChatBump {
            msg_id: target_id,
            ts_ms,
            preview: new_text,
            kind: Some(new_kind),
            unread_delta: i32::from(
                !from_me
                    && source == RowSource::Live
                    && super::read_state::counts_incoming(new_kind),
            ),
        },
    )?;
    Ok(true)
}
