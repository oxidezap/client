//! History sync: the server's copy of the past, streamed a conversation at a
//! time. History is the stale copy throughout — it fills gaps and never
//! clobbers what live traffic already materialized.

use diesel::prelude::*;
use log::warn;
use waproto::whatsapp as wa;

use crate::materialize::{MessageOp, classify};
use crate::schema;
use crate::storage_proto::{PendingQuote, strip_pending_quotes};
use crate::store::chat_rows::{chat_row, recompute_chat_preview};
use crate::store::contacts::{apply_removal_tombstone_to_history, upsert_contact_push_name};
use crate::store::edit::apply_edit;
use crate::store::message_rows::{NewMessage, RowSource, StoredRow, insert_with_source};
use crate::store::reaction::{ReactionWrite, apply_reaction};
use crate::store::read_state::UNREAD_MARKER;
use crate::store::revoke::apply_revoke;
use crate::store::writer::ChangeSet;

struct PendingRevoke {
    target: String,
    author: String,
    from_me: bool,
    at: i64,
}

#[derive(Default)]
pub(super) struct HistoryBatch {
    quotes: Vec<PendingQuote>,
    revokes: Vec<PendingRevoke>,
    deleted: std::collections::HashMap<String, Vec<String>>,
}

impl HistoryBatch {
    pub(super) fn load_deleted(
        &mut self,
        conn: &mut SqliteConnection,
        device: i32,
        chat: &str,
    ) -> QueryResult<()> {
        use diesel::sql_types::{Integer, Text};
        #[derive(QueryableByName)]
        struct Deleted {
            #[diesel(sql_type = Text)]
            msg_id: String,
            #[diesel(sql_type = Text)]
            sender_jid: String,
        }
        let rows = diesel::sql_query(
            "SELECT msg_id,sender_jid FROM deleted_seed_slots WHERE device_id=? AND chat_jid=?",
        )
        .bind::<Integer, _>(device)
        .bind::<Text, _>(chat)
        .load::<Deleted>(conn)?;
        for row in rows {
            self.deleted
                .entry(row.msg_id)
                .or_default()
                .push(row.sender_jid);
        }
        Ok(())
    }

    fn was_deleted(
        &self,
        conn: &mut SqliteConnection,
        device: i32,
        id: &str,
        author: &str,
        from_me: bool,
    ) -> QueryResult<bool> {
        if !from_me && let Some(senders) = self.deleted.get(id) {
            for held in senders {
                if super::message_identity::authors_match(conn, device, false, held, false, author)?
                {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(super) fn finish(
        self,
        conn: &mut SqliteConnection,
        device: i32,
        chat: &str,
        source: RowSource,
        cs: &mut ChangeSet,
    ) -> QueryResult<()> {
        // Only row deletion waits for originals. Contact and reaction updates
        // follow the order in which the phone supplied them.
        for revoke in self.revokes {
            cs.chats |= apply_revoke(
                conn,
                device,
                chat,
                &revoke.target,
                &revoke.author,
                revoke.from_me,
                revoke.at,
                false,
                source,
                cs,
            )?;
        }
        strip_pending_quotes(conn, device, chat, &self.quotes)
    }
}

pub(super) fn sync_debug_log(msg: &str) {
    log::info!(target: "oxidezap_sync_diag", "{msg}");
    #[cfg(not(target_family = "wasm"))]
    {
        use std::io::Write as _;
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let path = std::path::Path::new(&local)
                .join("oxidezap")
                .join("sync-debug.log");
            if let Ok(mut file) = std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
            {
                let ts = wacore::time::now_millis();
                let _ = writeln!(file, "[{ts}] {msg}");
            }
        }
    }
}

pub(super) fn apply_history_sync(
    conn: &mut SqliteConnection,
    device_id: i32,
    lazy: &wacore::types::events::LazyHistorySync,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    let mut stream = lazy.stream();
    let mut conv_count = 0usize;
    loop {
        let conv = match stream.next_conversation() {
            Ok(Some(conv)) => conv,
            Ok(None) => break,
            Err(e) => {
                // Framing/zlib failure: the stream position is gone, the rest
                // of this chunk is unreadable (per-conversation decode errors
                // are skipped inside the stream, not surfaced here).
                warn!("chat-store: history sync chunk framing broken, aborting chunk: {e}");
                sync_debug_log(&format!(
                    "HISTORY_SYNC device={device_id} framing_error={e} convs_before_err={conv_count}"
                ));
                return Ok(());
            }
        };
        conv_count += 1;
        apply_history_conversation(conn, device_id, &conv, cs)?;
    }
    let skipped = stream.skipped_conversations();
    if skipped > 0 {
        warn!("chat-store: history sync skipped {skipped} undecodable conversation(s)");
    }
    match stream.remainder() {
        Ok(rest) => {
            sync_debug_log(&format!(
                "HISTORY_SYNC device={device_id} sync_type={:?} progress={:?} chunk_order={:?} convs={conv_count} skipped={skipped} pushnames={} status_v3_messages={}",
                rest.sync_type,
                rest.progress,
                rest.chunk_order,
                rest.pushnames.len(),
                rest.status_v3_messages.len()
            ));
            for pushname in &rest.pushnames {
                if let (Some(jid), Some(name)) = (&pushname.id, &pushname.pushname) {
                    cs.contacts |= upsert_contact_push_name(conn, device_id, jid, name)?;
                }
            }
            if !rest.status_v3_messages.is_empty() {
                log::info!(
                    "chat-store: materializing {} status_v3_messages into status@broadcast",
                    rest.status_v3_messages.len()
                );
                crate::store::chat_rows::ensure_chat(conn, device_id, "status@broadcast")?;
                let mut batch = HistoryBatch::default();
                for wmi in &rest.status_v3_messages {
                    apply_history_message(
                        conn,
                        device_id,
                        "status@broadcast",
                        wmi,
                        cs,
                        &mut batch,
                        RowSource::UncountedHistory,
                    )?;
                }
                batch.finish(
                    conn,
                    device_id,
                    "status@broadcast",
                    RowSource::UncountedHistory,
                    cs,
                )?;
                recompute_chat_preview(conn, device_id, "status@broadcast")?;
                cs.chats = true;
                cs.message_chats.insert("status@broadcast".to_string());
                sync_debug_log(&format!(
                    "STATUS_V3_MATERIALIZED device={device_id} count={}",
                    rest.status_v3_messages.len()
                ));
            }
        }
        Err(e) => {
            warn!("chat-store: history sync remainder unreadable: {e}");
            sync_debug_log(&format!(
                "HISTORY_SYNC device={device_id} remainder_error={e} convs={conv_count}"
            ));
        }
    }
    Ok(())
}

fn apply_history_conversation(
    conn: &mut SqliteConnection,
    device_id: i32,
    conv: &wa::Conversation,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    let chat = &crate::lid::route_chat_key(conn, device_id, conv.id.as_str(), cs)?;
    let removed = apply_removal_tombstone_to_history(conn, device_id, conv.id.as_str())?;
    let last_ts_ms = conv
        .conversation_timestamp
        .map(crate::types::wire_secs_to_ms)
        .unwrap_or(0);
    // A snapshot may omit its conversation timestamp while carrying
    // timestamped messages; its frontier is the newest evidence either
    // way, and with neither it is the moment the snapshot arrived —
    // never zero, which would read as "no seed" and let an older
    // snapshot erase a positive count it never covered.
    let snapshot_frontier_ms = conv
        .messages
        .iter()
        .filter_map(|hist_msg| {
            hist_msg
                .message
                .as_option()?
                .message_timestamp
                .map(crate::types::wire_secs_to_ms)
        })
        .max()
        .map_or(last_ts_ms, |msgs| last_ts_ms.max(msgs));
    let seed_frontier_ms = if snapshot_frontier_ms > 0 {
        snapshot_frontier_ms
    } else {
        wacore::time::now_millis()
    };
    let unread_count = match conv.unread_count {
        _ if conv.marked_as_unread == Some(true) => UNREAD_MARKER,
        Some(count) if count > 0 => i32::try_from(count).unwrap_or(i32::MAX),
        _ => 0,
    };
    let history_unread_known = conv.unread_count.is_some() || conv.marked_as_unread == Some(true);
    // The conflict update below keeps a live-owned count, so read the row
    // first: the seed must agree with the count the sync leaves behind.
    let stored_row: Option<(i32, bool, i64, i64)> = chat_row(device_id, chat)
        .select((
            schema::chats::unread_count,
            schema::chats::unread_initialized,
            schema::chats::last_message_ts,
            schema::chats::unread_seed_ms,
        ))
        .first(conn)
        .optional()?;
    let stored_unread: Option<i32> =
        stored_row.and_then(|(count, initialized, _, _)| initialized.then_some(count));
    let stored_last_ts_ms = stored_row.map_or(0, |(_, _, last, _)| last);
    let stored_seed_ms = stored_row.map_or(0, |(_, _, _, seed)| seed);

    let bot_snapshot = oxidezap_core::META_AI_ALIASES.contains(&conv.id.as_str());
    {
        use schema::chats::dsl;
        let independent_name = conv
            .display_name
            .as_deref()
            .or(conv.username.as_deref())
            .filter(|name| !name.trim().is_empty());
        let address_book_name = (!removed)
            .then_some(conv.name.as_deref())
            .flatten()
            .filter(|name| !name.trim().is_empty());
        let name = address_book_name.or(independent_name);
        // History is the stale copy: a nameless chunk must not erase a name
        // live traffic (or an earlier metadata pass) already stored. An
        // incoming `Some` still updates; an incoming `None` leaves the row
        // it would otherwise clobber alone.
        let persist_name = name.filter(|n| !n.trim().is_empty());
        let name_from_address_book = persist_name.is_some() && address_book_name.is_some();
        let address_book_fallback = address_book_name.and(independent_name);
        diesel::insert_into(dsl::chats)
            .values((
                dsl::device_id.eq(device_id),
                dsl::jid.eq(chat),
                dsl::name.eq(persist_name),
                dsl::name_from_address_book.eq(name_from_address_book),
                dsl::address_book_fallback.eq(address_book_fallback),
                dsl::last_message_ts.eq(last_ts_ms),
                dsl::unread_count.eq(unread_count),
                dsl::unread_initialized.eq(history_unread_known),
                // Frontier of a positive seed: the recount at the end of
                // an offline drain may only replace this count once read
                // evidence reaches it, because the seeded rows may never
                // materialize locally.
                dsl::unread_seed_ms.eq(if unread_count > 0 { seed_frontier_ms } else { 0 }),
                // Wire values are unix SECONDS; the columns (and the live
                // app-state paths) are milliseconds.
                dsl::pinned_at.eq(conv
                    .pinned
                    .map(|p| crate::types::secs_to_ms(i64::from(p)))
                    .filter(|&p| p > 0)),
                dsl::muted_until.eq(conv
                    .mute_end_time
                    .map(crate::types::wire_secs_to_ms)
                    .filter(|&m| m > 0)),
                dsl::archived.eq(conv.archived.unwrap_or(false)),
                dsl::ephemeral_expiration.eq(conv.ephemeral_expiration.map(|e| e as i32)),
            ))
            .on_conflict((dsl::device_id, dsl::jid))
            .do_update()
            // A live message can create the row before the phone's history
            // snapshot has supplied its mute/archive preferences. History
            // keeps refreshing those until an explicit app-state update has
            // spoken for each one; then even false/NULL is newer authority
            // than a delayed snapshot. Unread/pin remain owned by live state.
            // A nameless chunk preserves an existing name rather than
            // clobbering it with NULL; a named one still updates.
            .set((
                // A preference-only row has no live-owned unread state yet.
                dsl::unread_count.eq(diesel::dsl::sql::<diesel::sql_types::Integer>(
                    "CASE WHEN unread_initialized OR NOT excluded.unread_initialized THEN unread_count ELSE excluded.unread_count END",
                )),
                dsl::unread_initialized.eq(diesel::dsl::sql::<diesel::sql_types::Bool>(
                    "unread_initialized OR excluded.unread_initialized",
                )),
                dsl::unread_seed_ms.eq(diesel::dsl::sql::<diesel::sql_types::BigInt>(
                    "CASE WHEN unread_initialized OR NOT excluded.unread_initialized THEN unread_seed_ms ELSE excluded.unread_seed_ms END",
                )),
                dsl::name.eq(diesel::dsl::sql::<
                    diesel::sql_types::Nullable<diesel::sql_types::Text>,
                >("COALESCE(excluded.name, name)")),
                dsl::name_from_address_book.eq(diesel::dsl::sql::<diesel::sql_types::Bool>(
                    "CASE WHEN excluded.name IS NOT NULL THEN excluded.name_from_address_book ELSE name_from_address_book END",
                )),
                dsl::address_book_fallback.eq(diesel::dsl::sql::<
                    diesel::sql_types::Nullable<diesel::sql_types::Text>,
                >(
                    "CASE WHEN excluded.name IS NOT NULL THEN excluded.address_book_fallback ELSE address_book_fallback END",
                )),
                dsl::last_message_ts.eq(diesel::dsl::sql::<diesel::sql_types::BigInt>(
                    "MAX(last_message_ts, excluded.last_message_ts)",
                )),
                dsl::muted_until.eq(diesel::dsl::sql::<
                    diesel::sql_types::Nullable<diesel::sql_types::BigInt>,
                >(
                    if bot_snapshot && conv.mute_end_time.is_none() {
                        "muted_until"
                    } else {
                        "CASE WHEN mute_appstate_seen THEN muted_until ELSE excluded.muted_until END"
                    },
                )),
                dsl::archived.eq(diesel::dsl::sql::<diesel::sql_types::Bool>(
                    if conv.archived.is_some() {
                        "CASE WHEN archive_appstate_seen THEN archived ELSE excluded.archived END"
                    } else {
                        "archived"
                    },
                )),
            ))
            .execute(conn)?;
    }

    // Replies whose parent lands later in this same conversation keep their
    // inline snapshot at insert time (the parent is not visible yet); the
    // post-pass strips them once everything is in.
    let mut batch = HistoryBatch::default();
    let frontier_ms = if stored_unread.is_none() && unread_count > 0 {
        seed_frontier_ms
    } else {
        stored_seed_ms
    };
    let source = if frontier_ms > 0 {
        RowSource::SeededHistory { frontier_ms }
    } else if conv.unread_count == Some(0) && unread_count == 0 {
        // An explicit zero supplies read evidence, including keyed coverage
        // for future-dated rows above the clock-capped watermark.
        RowSource::ReadHistory
    } else {
        RowSource::UncountedHistory
    };
    if frontier_ms > 0 && !conv.messages.is_empty() {
        batch.load_deleted(conn, device_id, chat)?;
    }
    for wmi in conv
        .messages
        .iter()
        .filter_map(|row| row.message.as_option())
    {
        apply_history_message(conn, device_id, chat, wmi, cs, &mut batch, source)?;
    }
    batch.finish(conn, device_id, chat, source, cs)?;
    if frontier_ms > 0 && (!conv.messages.is_empty() || stored_unread.is_none()) {
        super::read_state::assign_history_unread(conn, device_id, chat, frontier_ms)?;
    }
    // Backfill the denormalized preview from the newest materialized row, so a
    // freshly-paired client's chat list isn't blank until live traffic.
    recompute_chat_preview(conn, device_id, chat)?;
    // The phone explicitly reports this chat read (`unreadCount: 0`): seed
    // the read watermark so a later recount does not resurrect every
    // incoming row as unread. An omitted count is not a read report — a
    // metadata-only snapshot must not create durable read state — and
    // neither is a manual-unread marker, which the computed count (but not
    // the wire field) already excludes. Live-first is not a veto either:
    // when the chunk is at least as new as everything the drain already
    // materialized, its zero is the newer verdict and reconciles a live
    // badge the read evidence for which was lost in the drain. A chunk
    // older than the stored head still folds its frontier in as evidence,
    // but leaves the count to the post-sync reconciliation rather than
    // erasing a seeded badge for rows it never saw. The advance itself is
    // monotonic, so a newer live read is never moved backwards.
    if unread_count == 0 && conv.unread_count == Some(0) && stored_unread != Some(UNREAD_MARKER) {
        // Wire timestamps can be corrupt (u64::MAX clamps to a far-future
        // cursor, and `bump_chat` consults this watermark before badging),
        // so the frontier never outruns the local clock: a past cursor may
        // overcount until the next read, but a future one would silently
        // swallow every later badge. Incoming rows timestamped ahead of the
        // capped frontier ride along as explicitly covered ids, however
        // many there are, so a later recount still sees the phone's read
        // state for them.
        let now_ms = wacore::time::now_millis();
        let frontier_ms = snapshot_frontier_ms.min(now_ms);
        if frontier_ms > 0 {
            // Above-frontier ids are evidence only for rows this snapshot
            // actually covers: its own future-dated messages, plus — when
            // nothing live-owned badges — every present row, which the
            // stored zero already says was read. A newer live message
            // above an older snapshot's frontier is not covered by it,
            // and retaining its id would let the post-sync recount clear
            // a badge the snapshot never saw.
            let future_ids = if stored_unread.is_none_or(|stored| stored == 0) {
                crate::store::read_state::coverable_future_ids(conn, device_id, chat, frontier_ms)?
            } else {
                conv.messages
                    .iter()
                    .filter_map(|hist_msg| hist_msg.message.as_option())
                    .filter(|wmi| {
                        wmi.message_timestamp
                            .map(crate::types::wire_secs_to_ms)
                            .is_some_and(|ts| ts > frontier_ms)
                    })
                    .flat_map(|wmi| {
                        // An edit/revoke envelope materializes its target
                        // row, not itself: retain both ids.
                        let mut ids: Vec<String> = wmi
                            .key
                            .as_option()
                            .and_then(|key| key.id.clone())
                            .into_iter()
                            .collect();
                        if let Some(message) = wmi.message.as_option() {
                            match classify(message) {
                                MessageOp::Edit { target_id, .. }
                                | MessageOp::Revoke { target_id, .. }
                                | MessageOp::Unschedule { target_id, .. } => ids.push(target_id),
                                _ => {}
                            }
                        }
                        ids
                    })
                    .collect()
            };
            crate::store::read_state::advance_read_state(
                conn,
                device_id,
                chat,
                frontier_ms,
                &future_ids,
            )?;
            if stored_unread.is_none_or(|stored| stored == 0)
                || (frontier_ms >= stored_last_ts_ms && frontier_ms >= stored_seed_ms)
            {
                // Rows materialized above may have merged (and recounted
                // against the old boundary) on their way in; settle the
                // badge against the frontier just written so cursor and
                // count agree.
                let state = crate::store::read_state::read_state(conn, device_id, chat)?;
                let unread = crate::store::read_state::count_unread(conn, device_id, chat, &state)?;
                crate::store::read_state::set_unread_count(conn, device_id, chat, unread, cs)?;
                if stored_seed_ms > 0 && frontier_ms >= stored_seed_ms {
                    diesel::update(chat_row(device_id, chat))
                        .set(schema::chats::unread_seed_ms.eq(0))
                        .execute(conn)?;
                }
            }
        }
    }
    cs.chats = true;
    cs.message_chats.insert(chat.to_string());
    Ok(())
}

pub(super) fn apply_history_message(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    wmi: &wa::WebMessageInfo,
    cs: &mut ChangeSet,
    batch: &mut HistoryBatch,
    source: RowSource,
) -> QueryResult<()> {
    let shared = source == RowSource::SharedHistory;
    let Some(key) = wmi.key.as_option() else {
        return Ok(());
    };
    let Some(msg_id) = key.id.as_deref() else {
        return Ok(());
    };
    let from_me = key.from_me.unwrap_or(false);
    let sender = wmi
        .participant
        .as_deref()
        .or(key.participant.as_deref())
        .unwrap_or(if from_me { "" } else { chat });
    let ts_ms = wmi
        .message_timestamp
        .map(crate::types::wire_secs_to_ms)
        .unwrap_or(0);

    if let Some(name) = wmi.push_name.as_deref()
        && !name.is_empty()
        && !from_me
        && !sender.is_empty()
    {
        cs.contacts |= upsert_contact_push_name(conn, device_id, sender, name)?;
    }

    if batch.was_deleted(conn, device_id, msg_id, sender, from_me)? {
        return Ok(());
    }
    if let Some(message) = wmi.message.as_option() {
        // Own-device history carries the reveal key inline for a scheduled
        // message, so its envelope opens here instead of sitting pending
        // for a recipient notification this device will never receive.
        let opened =
            wacore::scheduled::ScheduledMessageMetadata::from_history(wmi).and_then(|metadata| {
                metadata.reveal_key.as_ref().and_then(|key| {
                    super::scheduled::opened_inner(message, metadata.reveal_key_id.as_str(), key)
                })
            });
        let message = opened.as_ref().unwrap_or(message);
        match classify(message) {
            MessageOp::Store { kind, text } => {
                if kind == "history_notice"
                    && !super::shared_history::notice_visible(conn, device_id, message, from_me)?
                {
                    return Ok(());
                }
                // Same compaction as the live path. A parent later in this
                // same conversation is not visible yet, so the post-pass
                // below re-checks the replies that kept their snapshot.
                let stored =
                    crate::storage_proto::storage_bytes_for(conn, device_id, chat, message)?;
                let crate::storage_proto::StorageBytes {
                    bytes: proto_bytes,
                    codec: proto_codec,
                    kept_quote,
                } = stored;
                let stored_row = insert_with_source(
                    conn,
                    device_id,
                    NewMessage {
                        rendition_parent_id: crate::rendition_parent_key(message)
                            .and_then(|key| key.id.as_deref()),
                        chat_jid: chat,
                        msg_id,
                        sender_jid: sender,
                        from_me,
                        timestamp_ms: ts_ms,
                        kind,
                        text: text.as_deref(),
                        proto: Some(&proto_bytes),
                        proto_codec,
                        status: wmi
                            .status
                            .map(|s| s as i32)
                            .unwrap_or(wa::web_message_info::Status::PENDING as i32),
                        history_status: wmi.status.map(|status| status as i32),
                        starred: wmi.starred.unwrap_or(false),
                        // History is the stale copy: live rows win.
                        overwrite: false,
                    },
                    cs,
                    source,
                )?;
                // A reply whose parent lands LATER in this conversation kept
                // its inline snapshot above (the parent was not visible yet).
                // Record it for the post-pass rather than re-reading every
                // row of the conversation afterwards.
                if stored_row == StoredRow::Inserted
                    && let Some(target) = kept_quote
                {
                    batch.quotes.push(PendingQuote {
                        msg_id: msg_id.to_string(),
                        sender: crate::store::message_identity::stored_sender(sender, from_me),
                        target,
                    });
                }
            }
            MessageOp::Reaction { target_id, emoji } => {
                apply_reaction(
                    conn,
                    device_id,
                    chat,
                    ReactionWrite::incoming(
                        message, &target_id, sender, from_me, &emoji, ts_ms, msg_id,
                    ),
                )?;
            }
            MessageOp::PinInChat(pin_op) => {
                let pin_sender = if from_me { "" } else { sender };
                super::pins::apply_pin_in_chat(
                    conn,
                    device_id,
                    super::pins::PinInChatRowWrite {
                        chat_jid: chat,
                        pin_msg_id: msg_id,
                        sender_jid: pin_sender,
                        fallback_ts_ms: ts_ms,
                        op: &pin_op,
                    },
                    cs,
                )?;
            }
            MessageOp::PollVote {
                poll_msg_id,
                enc_payload,
                enc_iv,
                sender_ts_ms,
            } => {
                let vote_ts = if sender_ts_ms > 0 {
                    sender_ts_ms
                } else {
                    ts_ms
                };
                super::pins::apply_poll_vote(
                    conn,
                    device_id,
                    super::pins::PollVoteRowWrite {
                        chat_jid: chat,
                        poll_msg_id: &poll_msg_id,
                        voter_jid: sender,
                        enc_payload: &enc_payload,
                        enc_iv: &enc_iv,
                        sender_ts_ms: vote_ts,
                    },
                    cs,
                )?;
            }
            MessageOp::Edit {
                target_id,
                new_text,
                new_kind,
                new_proto,
                sender_timestamp_ms,
            } => {
                if batch.was_deleted(conn, device_id, &target_id, sender, from_me)? {
                    return Ok(());
                }
                if apply_edit(
                    conn,
                    device_id,
                    chat,
                    &target_id,
                    sender,
                    from_me,
                    new_text.as_deref(),
                    new_kind,
                    &new_proto,
                    sender_timestamp_ms.unwrap_or(ts_ms),
                    source,
                    cs,
                )? {
                    cs.chats = true;
                }
            }
            MessageOp::Revoke {
                target_id,
                target_from_me,
                target_participant,
            } => {
                let author = target_participant.unwrap_or_else(|| sender.to_owned());
                if !batch.was_deleted(conn, device_id, &target_id, &author, target_from_me)? {
                    batch.revokes.push(PendingRevoke {
                        target: target_id,
                        author,
                        from_me: target_from_me,
                        at: ts_ms,
                    });
                }
            }
            MessageOp::Unschedule {
                target_id,
                target_from_me,
                target_participant,
            } => {
                if super::scheduled::apply_unschedule(
                    conn,
                    device_id,
                    chat,
                    &target_id,
                    target_participant.as_deref().unwrap_or(sender),
                    target_from_me,
                    ts_ms,
                    false,
                    shared,
                    cs,
                )? {
                    cs.chats = true;
                }
            }
            MessageOp::HistoryBundle | MessageOp::Ignore => {}
        }
    } else if let Some((stub_kind, stub_text)) = format_stub_message(
        wmi,
        &super::message_identity::own_participant_jids(conn, device_id).unwrap_or_default(),
    ) {
        insert_with_source(
            conn,
            device_id,
            NewMessage {
                rendition_parent_id: None,
                chat_jid: chat,
                msg_id,
                sender_jid: sender,
                from_me,
                timestamp_ms: ts_ms,
                kind: stub_kind,
                text: Some(&stub_text),
                proto: None,
                proto_codec: 0,
                status: wmi
                    .status
                    .map(|s| s as i32)
                    .unwrap_or(wa::web_message_info::Status::SERVER_ACK as i32),
                history_status: wmi.status.map(|status| status as i32),
                starred: wmi.starred.unwrap_or(false),
                overwrite: false,
            },
            cs,
            source,
        )?;
    }

    // Reactions the server aggregated onto the target message.
    for reaction in &wmi.reactions {
        let Some(text) = reaction.text.as_deref() else {
            continue;
        };
        let reactor = reaction
            .key
            .as_option()
            .and_then(|k| {
                if k.from_me.unwrap_or(false) {
                    Some("")
                } else {
                    k.participant.as_deref().or(k.remote_jid.as_deref())
                }
            })
            .unwrap_or("");
        let reaction_ts = super::reaction::ReactionTime::incoming(
            reaction.sender_timestamp_ms,
            ts_ms,
            text.is_empty(),
            reaction
                .key
                .as_option()
                .and_then(|key| key.id.as_deref())
                .unwrap_or(""),
        );
        apply_reaction(
            conn,
            device_id,
            chat,
            ReactionWrite {
                target_id: msg_id,
                target_author: Some(if from_me { "" } else { sender }),
                sender: reactor,
                emoji: text,
                time: reaction_ts,
                sticker_fallback: false,
            },
        )?;
    }
    Ok(())
}

/// Convert a `WebMessageInfo::message_stub_type` (system / call / group event
/// carrying no `message` payload) into `(kind, human-readable preview text)`.
fn format_stub_message(
    wmi: &wa::WebMessageInfo,
    own_jids: &[String],
) -> Option<(&'static str, String)> {
    use wa::web_message_info::StubType;
    let stub = wmi.message_stub_type?;
    let param0 = wmi.message_stub_parameters.first().map(String::as_str);
    // Participant stubs name the affected members in their parameters; they
    // describe whoever changed, not necessarily the person reading. Only a
    // parameter matching this account earns second-person wording — with no
    // parameter there is no proof it was us, so the neutral form wins.
    let affects_me = wmi.message_stub_parameters.iter().any(|param| {
        let normalized = super::message_identity::stored_sender(param, false);
        own_jids.iter().any(|own| {
            normalized == *own
                || (!param.contains('@') && own.split('@').next() == Some(param.trim()))
        })
    });
    let member = |you: &str, other: &str| {
        if affects_me {
            you.to_string()
        } else {
            other.to_string()
        }
    };
    let (kind, text) = match stub {
        StubType::REVOKE => ("system", "This message was deleted".to_string()),
        StubType::GROUP_CREATE => (
            "system",
            match param0 {
                Some(subject) if !subject.is_empty() => format!("Created group \"{subject}\""),
                _ => "Created this group".to_string(),
            },
        ),
        StubType::GROUP_CHANGE_SUBJECT => (
            "system",
            match param0 {
                Some(subject) if !subject.is_empty() => {
                    format!("Changed the subject to \"{subject}\"")
                }
                _ => "Changed the group subject".to_string(),
            },
        ),
        StubType::GROUP_CHANGE_ICON => ("system", "Changed this group's icon".to_string()),
        StubType::GROUP_CHANGE_DESCRIPTION => {
            ("system", "Changed the group description".to_string())
        }
        StubType::GROUP_CHANGE_INVITE_LINK => {
            ("system", "Reset this group's invite link".to_string())
        }
        StubType::GROUP_PARTICIPANT_ADD
        | StubType::GROUP_PARTICIPANT_INVITE
        | StubType::GROUP_PARTICIPANT_ADD_REQUEST_JOIN => {
            ("system", member("You were added", "A member was added"))
        }
        StubType::GROUP_PARTICIPANT_REMOVE => {
            ("system", member("You were removed", "A member was removed"))
        }
        StubType::GROUP_PARTICIPANT_LEAVE => (
            "system",
            member("You left the group", "A member left the group"),
        ),
        StubType::GROUP_PARTICIPANT_PROMOTE => (
            "system",
            member("You're now an admin", "A member is now an admin"),
        ),
        StubType::GROUP_PARTICIPANT_DEMOTE => (
            "system",
            member(
                "You're no longer an admin",
                "A member is no longer an admin",
            ),
        ),
        StubType::CALL_MISSED_VOICE | StubType::CALL_MISSED_GROUP_VOICE => {
            ("missed_call", "Missed voice call".to_string())
        }
        StubType::CALL_MISSED_VIDEO | StubType::CALL_MISSED_GROUP_VIDEO => {
            ("missed_call", "Missed video call".to_string())
        }
        StubType::LINKED_GROUP_CALL_START => ("call", "Group call started".to_string()),
        StubType::SCHEDULED_CALL_START_MESSAGE => ("call", "Scheduled call started".to_string()),
        StubType::SCHEDULED_CALL_CANCEL => ("call", "Scheduled call cancelled".to_string()),
        StubType::CHANGE_EPHEMERAL_SETTING => {
            ("system", "Updated disappearing messages".to_string())
        }
        StubType::VIEWED_ONCE => ("system", "Opened view-once message".to_string()),
        _ => return None,
    };
    Some((kind, text))
}
