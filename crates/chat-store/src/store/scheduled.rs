//! Scheduled messages: a sealed envelope waits on its row until the server
//! releases the reveal key, and a sender cancellation retires that envelope.
//! The envelope proto stays on the pending row, so the reveal opens it in
//! place — same row, same stanza id, inner content — instead of inserting a
//! second message the timeline would have to reconcile.

use diesel::prelude::*;
use log::warn;
use wacore::scheduled::{ScheduledMessage, ScheduledRevealKey};
use wacore::types::events::{ScheduledMessagePosted, ScheduledMessageRevealed};
use wacore_binary::JidExt as _;
use waproto::whatsapp as wa;

use crate::materialize::{KIND_SCHEDULED_MESSAGE, MessageOp, classify};
use crate::schema;
use crate::store::chat_rows::{ChatBump, bump_chat, recompute_chat_preview};
use crate::store::message_identity::{resolve_target, stored_sender};
use crate::store::writer::ChangeSet;

/// What an own pending envelope will post, opened with the inline key only
/// own-device metadata carries. The envelope stays the stored proto and the
/// row stays pending until the reveal; this is only the sender's display
/// projection of it (inner text and reveal time), so a queued schedule can
/// be shown and cancelled without pretending it already posted.
pub struct ScheduledProjection {
    pub inner: wa::Message,
    pub scheduled_at_ms: Option<i64>,
}

/// The projection for a live own-device envelope, if its inline key opens it.
pub fn scheduled_projection_inbound(
    inbound: &wacore::types::events::InboundMessage,
) -> Option<ScheduledProjection> {
    let metadata = inbound.scheduled_metadata()?;
    scheduled_projection(&inbound.message, metadata)
}

/// Open `message` when it is the scheduled envelope `metadata` names.
pub(super) fn scheduled_projection(
    message: &wa::Message,
    metadata: &wacore::scheduled::ScheduledMessageMetadata,
) -> Option<ScheduledProjection> {
    let key: &ScheduledRevealKey = metadata.reveal_key.as_ref()?;
    let envelope = ScheduledMessage::from_message(message)?;
    if envelope.reveal_key_id() != metadata.reveal_key_id.as_str() {
        return None;
    }
    Some(ScheduledProjection {
        inner: envelope.open(key).ok()?,
        scheduled_at_ms: (metadata.scheduled_at > 0)
            .then(|| crate::types::wire_secs_to_ms(metadata.scheduled_at)),
    })
}

type PostedRow = (i64, String, String, Option<Vec<u8>>, i32);

type PendingRow = (
    i64,
    String,
    String,
    bool,
    i64,
    Option<Vec<u8>>,
    i32,
    bool,
    bool,
);

/// Open every pending envelope in scope whose reveal key id matches the
/// released key. Scope is the notification's chat (resolved through its
/// aliases) when it names one, and every pending row when it does not. Rows
/// already opened, revoked or cancelled no longer carry the pending kind
/// (or no proto), so a duplicate reveal finds nothing and changes nothing.
pub(super) fn apply_reveal(
    conn: &mut SqliteConnection,
    device_id: i32,
    revealed: &ScheduledMessageRevealed,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::messages::dsl;
    let scope: Option<Vec<String>> = match &revealed.chat {
        Some(chat) => {
            let routed = crate::lid::route_chat_key(conn, device_id, &chat.to_string(), cs)?;
            let mut keys = crate::lid::chat_key_candidates(conn, device_id, &routed)?;
            if chat.is_status_broadcast()
                && !keys.iter().any(|key| key == super::status_posts::POSTS)
            {
                keys.push(super::status_posts::POSTS.to_owned());
            }
            Some(keys)
        }
        None => None,
    };
    let mut query = dsl::messages
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::kind.eq(KIND_SCHEDULED_MESSAGE))
                .and(dsl::revoked.eq(false))
                .and(dsl::proto.is_not_null()),
        )
        .into_boxed();
    if let Some(keys) = &scope {
        query = query.filter(dsl::chat_jid.eq_any(keys.clone()));
    }
    // Pending rows are the only candidates, and a chat holds handfuls of
    // scheduled messages at most; matching by decoding the stored envelope
    // keeps the proto the single source of the reveal key id.
    let rows: Vec<PendingRow> = query
        .order(dsl::id.asc())
        .select((
            dsl::id,
            dsl::chat_jid,
            dsl::msg_id,
            dsl::from_me,
            dsl::timestamp_ms,
            dsl::proto,
            dsl::proto_codec,
            dsl::local_revoke_placeholder,
            dsl::received_as_shared_history,
        ))
        .load(conn)?;

    for (row_id, chat, msg_id, from_me, old_ts, proto, codec, local_tombstone, shared) in rows {
        let Some(proto) = proto else {
            continue;
        };
        let Ok(decoded) = crate::storage_proto::decode_storage_proto(&proto, codec) else {
            continue;
        };
        let Some(envelope) = ScheduledMessage::from_message(&decoded) else {
            continue;
        };
        if envelope.reveal_key_id() != revealed.reveal_key_id.as_str() {
            continue;
        }
        let inner = match envelope.open(&revealed.reveal_key) {
            Ok(inner) => inner,
            Err(_) => {
                warn!("chat-store: scheduled reveal did not open envelope {msg_id} in {chat}");
                continue;
            }
        };
        let (kind, text) = match classify(&inner) {
            MessageOp::Store { kind, text } => (kind, text),
            _ => continue,
        };
        let ts_ms = revealed
            .scheduled_at
            .filter(|&at| at > 0)
            .map(crate::types::wire_secs_to_ms)
            .unwrap_or(old_ts);
        let stored = crate::storage_proto::storage_bytes_for(conn, device_id, &chat, &inner)?;
        let rendition_parent_id =
            crate::rendition_parent_key(&inner).and_then(|key| key.id.as_deref());
        let updated = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(row_id))
                .filter(dsl::revoked.eq(false))
                .filter(dsl::kind.eq(KIND_SCHEDULED_MESSAGE)),
        )
        .set((
            dsl::kind.eq(kind),
            dsl::text_content.eq(text.as_deref()),
            dsl::proto.eq(Some(stored.bytes)),
            dsl::proto_codec.eq(stored.codec),
            dsl::timestamp_ms.eq(ts_ms),
            dsl::unread_backfill.eq(false),
            dsl::unread_live.eq(!from_me && !shared),
            dsl::rendition_parent_id.eq(rendition_parent_id),
            dsl::scheduled_at_ms.eq(None::<i64>),
        ))
        .execute(conn)?;
        if updated == 0 {
            continue;
        }
        // The reveal is authoritative posted content: it outranks a
        // failed-post verdict that left the row `Error`.
        diesel::update(
            dsl::messages
                .filter(dsl::id.eq(row_id))
                .filter(dsl::status.eq(crate::types::MessageStatus::Error as i32)),
        )
        .set(dsl::status.eq(crate::types::MessageStatus::ServerAck as i32))
        .execute(conn)?;
        // The message becomes visible now, at its scheduled time: bump the
        // chat like its first arrival would have, badging a peer's message
        // the read state has not covered. The pending weeks it spent sealed
        // never badged, because every recount excludes the pending kind.
        if chat == super::status_posts::POSTS {
            super::status_posts::touch_feed(conn, device_id, ts_ms, cs)?;
        } else if rendition_parent_id.is_none() {
            bump_chat(
                conn,
                device_id,
                &chat,
                ChatBump {
                    msg_id: &msg_id,
                    ts_ms,
                    preview: text.as_deref(),
                    kind: Some(kind),
                    unread_delta: i32::from(
                        !from_me
                            && !local_tombstone
                            && !shared
                            && super::read_state::counts_incoming(kind),
                    ),
                },
            )?;
            cs.chats = true;
        }
        cs.message_rows.insert((chat.clone(), msg_id));
        cs.message_chats.insert(chat);
    }
    Ok(())
}

/// Record the server's verdict on an own scheduled post. A non-SUCCESS
/// outcome means the message will never post: the row leaves the pending
/// state for the failed one every other undelivered own message wears, so
/// it stops offering a cancel for a schedule that no longer exists and
/// says it was not delivered. The kind and envelope stay — the text is
/// the sender's own projection, and a later posted history copy can still
/// replace the row in place. SUCCESS changes nothing here: completing the
/// row is the reveal's (or that history copy's) work, and this event
/// carries no key to open the envelope with.
pub(super) fn apply_posted(
    conn: &mut SqliteConnection,
    device_id: i32,
    posted: &ScheduledMessagePosted,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::messages::dsl;
    if posted.was_posted() {
        return Ok(());
    }
    let rows: Vec<PostedRow> = dsl::messages
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::kind.eq(KIND_SCHEDULED_MESSAGE))
                .and(dsl::from_me.eq(true))
                .and(dsl::revoked.eq(false))
                .and(dsl::proto.is_not_null()),
        )
        .order(dsl::id.asc())
        .select((
            dsl::id,
            dsl::chat_jid,
            dsl::msg_id,
            dsl::proto,
            dsl::proto_codec,
        ))
        .load(conn)?;
    for (row_id, chat, msg_id, proto, codec) in rows {
        let Some(proto) = proto else {
            continue;
        };
        let Ok(decoded) = crate::storage_proto::decode_storage_proto(&proto, codec) else {
            continue;
        };
        let Some(envelope) = ScheduledMessage::from_message(&decoded) else {
            continue;
        };
        if envelope.reveal_key_id() != posted.reveal_key_id.as_str() {
            continue;
        }
        let updated = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(row_id))
                .filter(dsl::revoked.eq(false))
                .filter(dsl::kind.eq(KIND_SCHEDULED_MESSAGE)),
        )
        .set((
            dsl::status.eq(crate::types::MessageStatus::Error as i32),
            dsl::scheduled_at_ms.eq(None::<i64>),
        ))
        .execute(conn)?;
        if updated == 0 {
            continue;
        }
        recompute_chat_preview(conn, device_id, &chat)?;
        cs.chats = true;
        cs.message_rows.insert((chat.clone(), msg_id));
        cs.message_chats.insert(chat);
    }
    Ok(())
}

/// Retire a still-pending envelope a sender cancelled before its reveal.
/// A row already revealed is a posted message by then, and only a revoke
/// takes those down, so a late or replayed cancel leaves it alone. A cancel
/// naming a row not yet stored leaves a tombstone, so neither the envelope
/// nor a later reveal can resurrect what was cancelled. Returns whether a
/// stored pending row was retired.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_unschedule(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    target_from_me: bool,
    ts_ms: i64,
    locally_sent: bool,
    shared: bool,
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
        let (kind, proto_is_null): (String, bool) = dsl::messages
            .filter(dsl::id.eq(target.id))
            .select((dsl::kind, dsl::proto.is_null()))
            .first(conn)?;
        // An undecryptable placeholder with no proto is the same sealed
        // envelope before its first successful decryption: retiring it
        // here is what stops a later redelivery (and reveal) from
        // resurrecting a cancelled message.
        let cancellable = kind == KIND_SCHEDULED_MESSAGE
            || (kind == crate::materialize::KIND_UNDECRYPTABLE && proto_is_null);
        if !cancellable {
            return Ok(false);
        }
        if kind == crate::materialize::KIND_UNDECRYPTABLE {
            super::read_state::remove_row_badge(conn, device_id, chat, target.id)?;
        }
        let updated = diesel::update(
            dsl::messages
                .filter(dsl::id.eq(target.id))
                .filter(dsl::revoked.eq(false))
                .filter(
                    dsl::kind
                        .eq(KIND_SCHEDULED_MESSAGE)
                        .or(dsl::kind.eq(crate::materialize::KIND_UNDECRYPTABLE)),
                ),
        )
        .set((
            dsl::revoked.eq(true),
            dsl::kind.eq(KIND_SCHEDULED_MESSAGE),
            dsl::text_content.eq(None::<String>),
            dsl::proto.eq(None::<Vec<u8>>),
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::scheduled_at_ms.eq(None::<i64>),
        ))
        .execute(conn)?;
        if updated == 0 {
            return Ok(false);
        }
        // The envelope never badged and may have been the preview head:
        // re-derive the preview from whatever row precedes it now.
        recompute_chat_preview(conn, device_id, chat)?;
        changes
            .message_rows
            .insert((chat.to_owned(), target_id.to_owned()));
        return Ok(true);
    }

    let sender = stored_sender(sender, target_from_me);
    diesel::insert_into(dsl::messages)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(chat),
            dsl::msg_id.eq(target_id),
            dsl::sender_jid.eq(&sender),
            dsl::from_me.eq(target_from_me),
            dsl::timestamp_ms.eq(ts_ms),
            // The sealed kind, not the revoke placeholder's `unknown`, so
            // every unread recount keeps excluding a message that never
            // posted — before and after its envelope is redelivered.
            dsl::kind.eq(KIND_SCHEDULED_MESSAGE),
            dsl::proto_codec.eq(crate::storage_proto::CODEC_RAW),
            dsl::revoked.eq(true),
            dsl::local_revoke_placeholder.eq(locally_sent),
            dsl::received_as_shared_history.eq(shared),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(false)
}
