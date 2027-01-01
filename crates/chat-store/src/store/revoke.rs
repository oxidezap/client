//! Sender revokes. A revoked message is a fact, not a sentence: the row stays
//! as a tombstone, and nothing arriving later resurrects its content.

use diesel::prelude::*;

use crate::schema;
use crate::store::chat_rows::{ChatBump, bump_chat_row, recompute_chat_preview};
use crate::store::message_identity::{resolve_target, stored_sender};
use crate::store::message_rows::RowSource;
use crate::store::writer::ChangeSet;

/// Tombstone the target row. A revoke arriving before its content (offline
/// drain reordering) inserts the tombstone up front, so the content's later
/// arrival can't resurrect it. Returns whether the preview changed.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_revoke(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    target_from_me: bool,
    ts_ms: i64,
    locally_sent: bool,
    source: RowSource,
    changes: &mut ChangeSet,
) -> QueryResult<bool> {
    use schema::messages::dsl;
    if let Some(target) = resolve_target(
        conn,
        device_id,
        chat,
        target_id,
        target_from_me,
        sender,
        changes,
    )? {
        let history_revoke = match source {
            RowSource::SeededHistory { frontier_ms } => Some((ts_ms, frontier_ms)),
            _ => None,
        };
        let removed = super::read_state::remove_badge_before_revoke(
            conn,
            device_id,
            chat,
            target.id,
            history_revoke,
        )?;
        changes.chats |= removed.is_some();
        // A deletion after the snapshot can spend a slot provisionally.
        // A previously assigned same-second target was already accounted for.
        let provisional =
            matches!(removed, Some(super::read_state::RemovedBadge::Seeded(seed)) if ts_ms > seed);
        let seed_revoke = diesel::dsl::case_when::<
            _,
            _,
            diesel::sql_types::Nullable<diesel::sql_types::BigInt>,
        >(dsl::unread_backfill, Some(ts_ms))
        .otherwise(provisional.then_some(ts_ms));
        let updated = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(target.id))
                .filter(dsl::revoked.eq(false)),
        )
        .set((
            dsl::revoked.eq(true),
            dsl::seed_revoke_ms.eq(seed_revoke),
            dsl::text_content.eq(None::<String>),
            dsl::proto.eq(None::<Vec<u8>>),
            // No bytes left to decode; reset the representation so a `NULL`
            // tombstone never claims a codec.
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::scheduled_at_ms.eq(None::<i64>),
        ))
        .execute(conn)?;
        if updated == 0 {
            return Ok(false);
        }
        // An older target may own the sidebar through a newer reaction.
        recompute_chat_preview(conn, device_id, chat)?;
        return Ok(true);
    }

    let sender = stored_sender(sender, target_from_me);
    let inserted = diesel::insert_into(dsl::messages)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(chat),
            dsl::msg_id.eq(target_id),
            dsl::sender_jid.eq(&sender),
            dsl::from_me.eq(target_from_me),
            dsl::timestamp_ms.eq(ts_ms),
            dsl::kind.eq("unknown"),
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::revoked.eq(true),
            dsl::local_revoke_placeholder.eq(locally_sent),
            dsl::received_as_shared_history.eq(source == RowSource::SharedHistory),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?
        > 0;
    // Keep the original timeline position without adding unread attention.
    if !inserted || chat == super::status_posts::POSTS {
        return Ok(false);
    }
    let row_id: i64 = dsl::messages
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(chat))
                .and(dsl::msg_id.eq(target_id))
                .and(dsl::sender_jid.eq(&sender))
                .and(dsl::from_me.eq(target_from_me)),
        )
        .select(dsl::id)
        .first(conn)?;
    bump_chat_row(
        conn,
        device_id,
        chat,
        ChatBump {
            msg_id: target_id,
            ts_ms,
            preview: None,
            kind: None,
            unread_delta: 0,
        },
        row_id,
    )?;
    Ok(true)
}
