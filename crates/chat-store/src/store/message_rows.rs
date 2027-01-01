//! The `messages` row itself: the filter every write that targets one goes
//! through, and the insert-or-refresh that decides what a second copy of an id
//! may do to the first.

use diesel::prelude::*;

use crate::schema;
use crate::store::message_identity::{resolve_target, stored_sender};
use crate::store::writer::ChangeSet;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum RowSource {
    Live,
    SeededHistory { frontier_ms: i64 },
    ReadHistory,
    UncountedHistory,
    SharedHistory,
}

impl RowSource {
    pub(super) fn starts_as_backfill(self) -> bool {
        matches!(self, Self::UncountedHistory | Self::SeededHistory { .. })
    }
}

pub(super) struct NewMessage<'a> {
    pub(super) chat_jid: &'a str,
    pub(super) msg_id: &'a str,
    pub(super) sender_jid: &'a str,
    pub(super) from_me: bool,
    pub(super) timestamp_ms: i64,
    pub(super) kind: &'a str,
    pub(super) text: Option<&'a str>,
    pub(super) proto: Option<&'a [u8]>,
    /// [`crate::storage_proto`] representation of `proto` (raw vs zlib).
    pub(super) proto_codec: i32,
    pub(super) rendition_parent_id: Option<&'a str>,
    pub(super) status: i32,
    /// Explicit WebMessageInfo status, never a placeholder insertion default.
    pub(super) history_status: Option<i32>,
    pub(super) starred: bool,
    /// Reveal time of a pending scheduled envelope; `None` for every
    /// other kind, and for a peer envelope whose time is unknown here.
    pub(super) scheduled_at_ms: Option<i64>,
    /// Live redeliveries refresh content in place (PDO recovery replaces an
    /// `undecryptable` placeholder); history-sync copies never clobber live rows.
    pub(super) overwrite: bool,
}

/// What actually happened to the row, so callers can gate side effects
/// (unread counting, chat-preview bumps) on it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum StoredRow {
    /// A new row was inserted.
    Inserted,
    /// The id existed; its content was refreshed in place (`overwrite`).
    Refreshed,
    /// The id existed and was left untouched (history duplicate, or a revoked
    /// tombstone that a redelivery must not resurrect or re-surface).
    Skipped,
}

/// A refresh never touches `revoked` (a tombstone outranks any stale
/// redelivery) and never crosses senders: message ids are SENDER-chosen, so a
/// same-id row from a different sender must not rewrite the original's content
/// (adversarial id reuse would otherwise alter someone else's message in the
/// local history). Both cases report [`StoredRow::Skipped`].
pub(super) fn insert_message(
    conn: &mut SqliteConnection,
    device_id: i32,
    new: NewMessage<'_>,
    changes: &mut ChangeSet,
) -> QueryResult<StoredRow> {
    insert_with_source(conn, device_id, new, changes, RowSource::Live)
}

pub(super) fn insert_with_source(
    conn: &mut SqliteConnection,
    device_id: i32,
    new: NewMessage<'_>,
    changes: &mut ChangeSet,
    source: RowSource,
) -> QueryResult<StoredRow> {
    use schema::messages::dsl;
    let sender = stored_sender(new.sender_jid, new.from_me);
    if let Some(existing) = resolve_target(
        conn,
        device_id,
        new.chat_jid,
        new.msg_id,
        new.from_me,
        &sender,
        changes,
    )? {
        // History content may be stale while its delivery evidence is newer.
        // Resolve sender/account identity first and keep terminal failures intact.
        if new.from_me
            && let Some(status) = new.history_status
            && (waproto::whatsapp::web_message_info::Status::SERVER_ACK as i32
                ..=waproto::whatsapp::web_message_info::Status::PLAYED as i32)
                .contains(&status)
        {
            let advanced = diesel::update(
                dsl::messages
                    .filter(dsl::id.eq(existing.id))
                    .filter(dsl::from_me.eq(true))
                    .filter(dsl::revoked.eq(false))
                    .filter(
                        dsl::status.ne(waproto::whatsapp::web_message_info::Status::ERROR as i32),
                    )
                    .filter(dsl::status.lt(status)),
            )
            .set(dsl::status.eq(status))
            .execute(conn)?;
            if advanced > 0 {
                changes.message_chats.insert(new.chat_jid.to_owned());
            }
        }
        // A revoke that arrived first had no original position. Recover only
        // its kind/time, never the content, after sender-scoped resolution.
        #[derive(Queryable)]
        struct Position {
            old_ts: i64,
            old_parent: Option<String>,
            old_kind: String,
            revoked: bool,
            revoke_time: Option<i64>,
            edited_at: Option<i64>,
            live: bool,
            backfill: bool,
        }
        let Position {
            old_ts,
            old_parent,
            old_kind,
            revoked,
            revoke_time,
            edited_at,
            live,
            backfill,
        } = dsl::messages
            .filter(dsl::id.eq(existing.id))
            .select((
                dsl::timestamp_ms,
                dsl::rendition_parent_id,
                dsl::kind,
                dsl::revoked,
                dsl::seed_revoke_ms,
                dsl::edited_at_ms,
                dsl::unread_live,
                dsl::unread_backfill,
            ))
            .first(conn)?;
        if old_parent.is_some() && old_parent.as_deref() != new.rendition_parent_id {
            return Ok(StoredRow::Skipped);
        }
        // An edit can supply a provisional position. A later original
        // corrects the time without restoring edited or revoked content.
        let repaired = if edited_at == Some(old_ts) && new.timestamp_ms < old_ts {
            let state = super::read_state::read_state(conn, device_id, new.chat_jid)?;
            let crossed = !new.from_me
                && !backfill
                && !state.covers(old_ts, new.msg_id)
                && state.covers(new.timestamp_ms, new.msg_id);
            if crossed && live {
                changes.chats |= super::read_state::remove_row_badge(
                    conn,
                    device_id,
                    new.chat_jid,
                    existing.id,
                )?;
            } else if crossed
                && revoked
                && let Some(at) = revoke_time
            {
                // This provisional deletion had used a phone slot. Once
                // the original is below the read cursor, return it before
                // history ranks the remaining candidates.
                use schema::chats as c;
                changes.chats |= diesel::update(
                    super::chat_rows::chat_row(device_id, new.chat_jid)
                        .filter(c::unread_seed_ms.gt(state.watermark_ms))
                        .filter(c::unread_seed_ms.le(at))
                        .filter(c::unread_count.between(0, i32::MAX - 1)),
                )
                .set(c::unread_count.eq(c::unread_count + 1))
                .execute(conn)?
                    > 0;
            }
            diesel::update(dsl::messages.filter(dsl::id.eq(existing.id)))
                .set((
                    dsl::timestamp_ms.eq(new.timestamp_ms),
                    crossed.then(|| dsl::unread_backfill.eq(true)),
                ))
                .execute(conn)?
        } else if revoked && revoke_time.is_none() && old_kind == "unknown" {
            diesel::update(
                dsl::messages
                    .filter(dsl::id.eq(existing.id))
                    .filter(dsl::proto.is_null()),
            )
            .set((
                dsl::timestamp_ms.eq(new.timestamp_ms),
                dsl::seed_revoke_ms.eq(source.starts_as_backfill().then_some(old_ts)),
                dsl::unread_backfill.eq(source.starts_as_backfill()),
                dsl::kind.eq(new.kind),
                dsl::rendition_parent_id.eq(new.rendition_parent_id),
            ))
            .execute(conn)?
        } else {
            0
        };
        if repaired > 0 {
            // Re-derive the activity head too when this placeholder was newest.
            if new.rendition_parent_id.is_some() {
                super::renditions::repair_chat(conn, device_id, new.chat_jid, old_ts, 0)?;
            } else {
                super::chat_rows::reconcile_chat_head_after_timestamp_change(
                    conn,
                    device_id,
                    new.chat_jid,
                    old_ts,
                    new.timestamp_ms,
                )?;
            }
            changes.chats = true;
            changes.message_chats.insert(new.chat_jid.to_owned());
            return Ok(StoredRow::Skipped);
        }
        let recovers_view_once = old_kind == "view_once"
            && new.kind == "view_once"
            && new.proto.is_some()
            && !new.overwrite;
        if !new.overwrite
            && !recovers_view_once
            && !(old_kind == crate::materialize::KIND_UNDECRYPTABLE
                && new.rendition_parent_id.is_some())
            // Two copies may refresh a pending row in place; the revoked
            // and edited guards under this still refuse a tombstone or a
            // newer edit. A keyed history copy carries the projection
            // (inner text, reveal time) and stays sealed. A posted copy —
            // an ordinary kind with a proto — is the reveal this device
            // missed while offline, and history is the only repair left.
            // A keyless copy knows no more than the sealed row, and a
            // failed redelivery is an undecryptable placeholder with no
            // proto; letting either through would clear what the reveal
            // still needs.
            && !(old_kind == crate::materialize::KIND_SCHEDULED_MESSAGE
                && new.proto.is_some()
                && ((new.kind == crate::materialize::KIND_SCHEDULED_MESSAGE
                    && (new.text.is_some() || new.scheduled_at_ms.is_some()))
                    || (new.kind != crate::materialize::KIND_SCHEDULED_MESSAGE
                        && new.kind != crate::materialize::KIND_UNDECRYPTABLE)))
        {
            // History is a stale copy: live rows and placeholders win.
            return Ok(StoredRow::Skipped);
        }
        type ExistingMessage = (
            bool,
            Option<String>,
            Option<Vec<u8>>,
            i32,
            Option<i64>,
            Option<i64>,
        );
        let existing_content: ExistingMessage = dsl::messages
            .filter(dsl::id.eq(existing.id))
            .select((
                dsl::revoked,
                dsl::text_content,
                dsl::proto,
                dsl::proto_codec,
                dsl::edited_at_ms,
                dsl::scheduled_at_ms,
            ))
            .first(conn)?;
        let (revoked, text, proto, codec, edited_at_ms, scheduled_at_ms) = existing_content;
        // A pending projection only ever gains facts: a keyless redelivery
        // of the same envelope must not erase the inner text or reveal time
        // a keyed copy (or the local schedule) already recorded. Any other
        // kind carries no reveal time, so leaving pending clears it.
        let pending = new.kind == crate::materialize::KIND_SCHEDULED_MESSAGE;
        let effective_text = if pending && old_kind == crate::materialize::KIND_SCHEDULED_MESSAGE {
            new.text.or(text.as_deref())
        } else {
            new.text
        };
        let effective_scheduled_at_ms = if pending {
            new.scheduled_at_ms.or(scheduled_at_ms)
        } else {
            None
        };
        if revoked
            || (old_kind == "view_once" && (new.kind != "view_once" || new.proto.is_none()))
            || (recovers_view_once && proto.is_some())
            || edited_at_ms.is_some()
            || (text.as_deref() == effective_text
                && proto.as_deref() == new.proto
                && codec == new.proto_codec
                && scheduled_at_ms == effective_scheduled_at_ms)
        {
            return Ok(StoredRow::Skipped);
        }
        // A redelivered envelope must not re-seal a row its reveal already
        // opened. An undecryptable placeholder holds no proto, so the live
        // envelope still replaces it through the refresh below.
        if new.kind == crate::materialize::KIND_SCHEDULED_MESSAGE
            && let Some(bytes) = proto.as_deref()
            && let Ok(existing) = crate::storage_proto::decode_storage_proto(bytes, codec)
            && wacore::scheduled::ScheduledMessage::from_message(&existing).is_none()
        {
            return Ok(StoredRow::Skipped);
        }
        let hidden_rendition = old_parent.is_none() && new.rendition_parent_id.is_some();
        if hidden_rendition || !super::read_state::counts_incoming(new.kind) {
            changes.chats |=
                super::read_state::remove_row_badge(conn, device_id, new.chat_jid, existing.id)?;
        }
        // Authoritative posted content completing a scheduled row also
        // reconciles its delivery status: a failed-post verdict left the
        // row `Error`, and the copy that proves it posted outranks that.
        // Unrelated rows keep the terminal-error guard above.
        let completes_scheduled = old_kind == crate::materialize::KIND_SCHEDULED_MESSAGE
            && new.kind != crate::materialize::KIND_SCHEDULED_MESSAGE;
        let refreshed = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(existing.id))
                .filter(dsl::revoked.eq(false))
                // A redelivery carries the PRE-edit original; edited rows
                // must keep their newer content.
                .filter(dsl::edited_at_ms.is_null()),
        )
        .set((
            dsl::kind.eq(new.kind),
            dsl::text_content.eq(effective_text),
            dsl::proto.eq(new.proto),
            dsl::proto_codec.eq(new.proto_codec),
            dsl::rendition_parent_id.eq(new.rendition_parent_id),
            dsl::scheduled_at_ms.eq(effective_scheduled_at_ms),
        ))
        .execute(conn)?;
        if refreshed > 0 && completes_scheduled {
            let status = new
                .history_status
                .filter(|status| {
                    (waproto::whatsapp::web_message_info::Status::SERVER_ACK as i32
                        ..=waproto::whatsapp::web_message_info::Status::PLAYED as i32)
                        .contains(status)
                })
                .unwrap_or(waproto::whatsapp::web_message_info::Status::SERVER_ACK as i32);
            diesel::update(
                dsl::messages.filter(dsl::id.eq(existing.id)).filter(
                    dsl::status.eq(waproto::whatsapp::web_message_info::Status::ERROR as i32),
                ),
            )
            .set(dsl::status.eq(status))
            .execute(conn)?;
        }
        if refreshed > 0 && hidden_rendition {
            super::renditions::repair_chat(conn, device_id, new.chat_jid, old_ts, 0)?;
            changes.chats = true;
        }
        return Ok(if refreshed > 0 {
            StoredRow::Refreshed
        } else {
            StoredRow::Skipped
        });
    }

    let inserted = diesel::insert_into(dsl::messages)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(new.chat_jid),
            dsl::msg_id.eq(new.msg_id),
            dsl::sender_jid.eq(&sender),
            dsl::from_me.eq(new.from_me),
            dsl::timestamp_ms.eq(new.timestamp_ms),
            dsl::kind.eq(new.kind),
            dsl::text_content.eq(new.text),
            dsl::proto.eq(new.proto),
            dsl::proto_codec.eq(new.proto_codec),
            dsl::rendition_parent_id.eq(new.rendition_parent_id),
            dsl::status.eq(new.status),
            dsl::starred.eq(new.starred),
            dsl::received_as_shared_history.eq(source == RowSource::SharedHistory),
            dsl::unread_live.eq(source == RowSource::Live && !new.from_me),
            dsl::unread_backfill.eq(source.starts_as_backfill() && !new.from_me),
            dsl::scheduled_at_ms.eq(new.scheduled_at_ms),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?
        > 0;
    Ok(if inserted {
        super::reaction::bind_pending(conn, device_id, new.chat_jid, new.msg_id)?;
        StoredRow::Inserted
    } else {
        StoredRow::Skipped
    })
}

pub(crate) type MessageRowFilter<'a> = diesel::dsl::Filter<
    schema::messages::table,
    diesel::dsl::And<
        diesel::dsl::And<
            diesel::dsl::Eq<schema::messages::device_id, i32>,
            diesel::dsl::Eq<schema::messages::chat_jid, &'a str>,
        >,
        diesel::dsl::Eq<schema::messages::msg_id, &'a str>,
    >,
>;

pub(crate) fn message_row<'a>(
    device_id: i32,
    chat: &'a str,
    msg_id: &'a str,
) -> MessageRowFilter<'a> {
    schema::messages::table.filter(
        schema::messages::device_id
            .eq(device_id)
            .and(schema::messages::chat_jid.eq(chat))
            .and(schema::messages::msg_id.eq(msg_id)),
    )
}
