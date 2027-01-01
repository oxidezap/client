//! The writer task: the one place this crate writes from.
//!
//! Every write funnels through the queue drained here — one transaction per
//! drained batch — so event order is preserved and a fan-in burst does not pay
//! a commit per event. The per-event work lives in the sibling modules; this
//! one owns the loop, its batching and barrier rules, and the post-commit
//! invalidation fan-out.

use std::collections::{BTreeSet, VecDeque};
use std::str::FromStr;
use std::sync::Arc;

use diesel::prelude::*;
use log::warn;
use tokio::sync::{broadcast, mpsc};
use wacore_binary::{Jid, JidExt as _};
use waproto::whatsapp as wa;
use whatsapp_rust_sqlite_storage::{CommitBarrierError, SharedSqlite};

use crate::error::db_err;
use crate::schema;
use crate::store::ack::{
    AckApplied, DeferredAcks, apply_server_ack_with_operations, lock_deferred_acks,
};
use crate::store::chat_rows::{ChatBump, bump_chat};
use crate::store::edit::apply_edit;
use crate::store::event::apply_event;
use crate::store::message_identity::authors_match;
use crate::store::message_rows::{NewMessage, StoredRow, insert_message, message_row};
use crate::store::reaction::apply_reaction;
use crate::store::revoke::apply_revoke;
use crate::store::{BarrierOutcome, QueuedWrite, WriterHealth, WriterMsg};
use crate::types::StoreChange;

/// Max events applied per transaction. Bounds transaction size during
/// offline-drain bursts; the writer loops immediately for the remainder.
const BATCH_MAX: usize = 128;

/// Chats/contacts touched by a batch, accumulated for post-commit invalidation.
#[derive(Clone, Default)]
pub(crate) struct ChangeSet {
    pub(crate) chats: bool,
    pub(crate) contacts: bool,
    pub(crate) message_chats: BTreeSet<String>,
    pub(crate) message_rows: BTreeSet<(String, String)>,
    pub(crate) retained_offline_receipts: bool,
    pub(crate) pending_receipt_chats: BTreeSet<String>,
    pub(crate) pending_audio_chats: BTreeSet<String>,
}

pub(super) async fn writer_loop(
    db: SharedSqlite,
    device_id: i32,
    mut rx: mpsc::UnboundedReceiver<QueuedWrite>,
    changes: broadcast::Sender<StoreChange>,
    health: Arc<WriterHealth>,
) {
    let deferred = Arc::new(std::sync::Mutex::new(DeferredAcks::default()));
    let mut pending = VecDeque::new();
    let mut paused = false;
    let mut pending_error = None;
    let unreceived = Arc::new(std::sync::Mutex::new(None));
    let mut next = None;
    loop {
        let queued = match next.take() {
            Some(queued) => queued,
            None => match rx.recv().await {
                Some(queued) => queued,
                None => break,
            },
        };
        let stopping = matches!(&queued.message, WriterMsg::Stop(_));
        let write_loss = queued.write_loss;
        match queued.message {
            WriterMsg::Flush(done) | WriterMsg::Stop(done) => {
                // Stop and flush use the same result, but stop also releases
                // every retained payload and the database before answering.
                let result = drain_pending(&db, device_id, &mut pending, &changes, &deferred).await;
                paused = result.is_err();
                health
                    .suspended
                    .store(paused, std::sync::atomic::Ordering::Relaxed);
                if let Err(error) = result {
                    pending_error.get_or_insert(error);
                }
                if !paused && let Err(error) = db.run(|_| Ok(())).await {
                    pending_error
                        .get_or_insert_with(|| format!("backend durability barrier: {error:?}"));
                }
                if write_loss {
                    pending_error.get_or_insert_with(|| {
                        "writer admission overflow: one or more writes were not accepted".into()
                    });
                }
                let ack_loss = lock_deferred_acks(&deferred).take_admission_failure();
                if ack_loss {
                    let loss = "unmatched ACK capacity exceeded: one or more incoming acknowledgements could not be retained";
                    pending_error = Some(match pending_error.take() {
                        Some(error) => format!("{error}; {loss}"),
                        None => loss.to_owned(),
                    });
                }
                let outcome = BarrierOutcome::publish(
                    pending_error.take(),
                    write_loss,
                    ack_loss,
                    &unreceived,
                );
                if stopping {
                    health
                        .stopped
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    rx.close();
                    drop(pending);
                    drop(rx);
                    drop(db);
                    let _ = done.send(outcome);
                    return;
                }
                let _ = done.send(outcome);
            }
            WriterMsg::SaveStickerPack {
                pack,
                archive,
                done,
            } => {
                let _ = done.send(super::saved_packs::save(&db, device_id, pack, archive).await);
            }
            WriterMsg::InboundDurability { event, done } => {
                // The hook is isolated on both sides: a poison inbound cannot
                // roll back earlier local writes, and failure to persist those
                // writes cannot be hidden by a successful inbound callback.
                let result = if paused && !pending.is_empty() {
                    Err(format!(
                        "writer suspended with {} retained writes; flush to retry",
                        pending.len()
                    ))
                } else {
                    drain_pending(&db, device_id, &mut pending, &changes, &deferred).await
                };
                paused = result.is_err();
                health
                    .suspended
                    .store(paused, std::sync::atomic::Ordering::Relaxed);
                let result = match result {
                    Ok(()) => {
                        let batch = Arc::new(vec![QueuedWrite {
                            message: WriterMsg::Event(event),
                            write_loss: false,
                            _permit: queued._permit,
                        }]);
                        attempt_batch(&db, device_id, &batch, &changes, &deferred)
                            .await
                            .map_err(|(error, _committed)| error)
                    }
                    Err(error) => Err(error),
                };
                if let Err(error) = &result {
                    pending_error.get_or_insert_with(|| error.clone());
                }
                let _ = done.send(result);
            }
            message => {
                pending.push_back(QueuedWrite {
                    message,
                    write_loss: false,
                    _permit: queued._permit,
                });
                while pending.len() < BATCH_MAX {
                    match rx.try_recv() {
                        Ok(queued)
                            if !matches!(
                                queued.message,
                                WriterMsg::Flush(_)
                                    | WriterMsg::Stop(_)
                                    | WriterMsg::InboundDurability { .. }
                                    | WriterMsg::SaveStickerPack { .. }
                            ) =>
                        {
                            pending.push_back(queued);
                        }
                        Ok(queued) => {
                            next = Some(queued);
                            break;
                        }
                        Err(_) => break,
                    }
                }
                // Once attempts are exhausted, new traffic does not keep
                // retrying a poison write. Only an explicit barrier retries.
                if !paused
                    && let Err(error) =
                        drain_pending(&db, device_id, &mut pending, &changes, &deferred).await
                {
                    paused = true;
                    health
                        .suspended
                        .store(true, std::sync::atomic::Ordering::Relaxed);
                    pending_error.get_or_insert(error);
                }
            }
        }
    }
    health
        .stopped
        .store(true, std::sync::atomic::Ordering::Relaxed);
    if !pending.is_empty() {
        log::error!(
            "chat-store: writer dropped with {} uncommitted writes",
            pending.len()
        );
    }
}

async fn drain_pending(
    db: &SharedSqlite,
    device_id: i32,
    pending: &mut VecDeque<QueuedWrite>,
    changes: &broadcast::Sender<StoreChange>,
    deferred: &Arc<std::sync::Mutex<DeferredAcks>>,
) -> std::result::Result<(), String> {
    while !pending.is_empty() {
        let batch = Arc::new(
            pending
                .drain(..pending.len().min(BATCH_MAX))
                .collect::<Vec<_>>(),
        );
        if let Err((error, committed)) =
            attempt_batch(db, device_id, &batch, changes, deferred).await
        {
            if !committed {
                // The blocking closure has completed, so this is the sole owner.
                let batch = Arc::try_unwrap(batch)
                    .unwrap_or_else(|_| unreachable!("completed writer batch"));
                for queued in batch.into_iter().rev() {
                    pending.push_front(queued);
                }
            }
            return Err(error);
        }
    }
    Ok(())
}

/// Bounded retries of rolled-back transactions. A post-commit failure never
/// replays the SQL. Queued writes retain their admission permits until commit.
/// App-state events can also wait here because the SDK cannot replay them.
async fn attempt_batch(
    db: &SharedSqlite,
    device_id: i32,
    batch: &Arc<Vec<QueuedWrite>>,
    changes: &broadcast::Sender<StoreChange>,
    deferred: &Arc<std::sync::Mutex<DeferredAcks>>,
) -> std::result::Result<(), (String, bool)> {
    const ATTEMPTS: usize = 3;
    for attempt in 0..ATTEMPTS {
        let pre_batch = {
            let mut acks = lock_deferred_acks(deferred);
            acks.begin_batch();
            acks.clone()
        };
        let shared = Arc::clone(deferred);
        let input = Arc::clone(batch);
        let committed_changes = Arc::new(std::sync::Mutex::new((None, None)));
        let committed_changes_for_db = Arc::clone(&committed_changes);
        let result = db
            .run(move |conn| {
                let mut acks = lock_deferred_acks(&shared);
                let result = conn.transaction(|conn| {
                    let mut cs = ChangeSet::default();
                    for queued in input.iter() {
                        if let Err(error) =
                            apply_writer_msg(conn, device_id, &queued.message, &mut cs, &mut acks)
                        {
                            committed_changes_for_db
                                .lock()
                                .unwrap_or_else(|poisoned| poisoned.into_inner())
                                .1 = Some(write_description(&queued.message));
                            return Err(error);
                        }
                    }
                    if (!cs.pending_receipt_chats.is_empty() || !cs.message_chats.is_empty())
                        && super::offline_receipts::has_pending(conn, device_id)?
                    {
                        let chats: Vec<_> = cs
                            .message_chats
                            .union(&cs.pending_receipt_chats)
                            .cloned()
                            .collect();
                        for chat in chats {
                            super::offline_receipts::apply(conn, device_id, &chat, &mut cs)?;
                        }
                    }
                    if cs.retained_offline_receipts {
                        super::offline_receipts::prune(conn, device_id)?;
                    }
                    if !cs.pending_audio_chats.is_empty()
                        || (!cs.message_chats.is_empty()
                            && super::audio_played::has_pending(conn, device_id)?)
                    {
                        let played_chats: Vec<_> = cs
                            .message_chats
                            .union(&cs.pending_audio_chats)
                            .cloned()
                            .collect();
                        for chat in played_chats {
                            super::audio_played::apply(conn, device_id, &chat, &mut cs)?;
                        }
                    }
                    Ok(cs)
                });
                result
                    .map(|cs| {
                        committed_changes_for_db
                            .lock()
                            .unwrap_or_else(|poisoned| poisoned.into_inner())
                            .0 = Some(cs);
                    })
                    .map_err(db_err)
            })
            .await;
        let (cs, failed_write) = std::mem::take(
            &mut *committed_changes
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner()),
        );
        let committed = cs.is_some();
        if let Some(cs) = cs {
            emit_changes(changes, cs);
        }
        match result {
            Ok(()) => {
                lock_deferred_acks(deferred).committed();
                return Ok(());
            }
            Err(error) if committed || is_commit_barrier_error(&error) => {
                lock_deferred_acks(deferred).committed();
                warn!("chat-store: post-commit durability barrier failed: {error}");
                return Err((error.to_string(), true));
            }
            Err(error) => {
                // All input is retained, including ACK/operation registrations.
                // Restore exactly, then replay input once. Folding additions
                // back as well would duplicate them on every failed attempt.
                *lock_deferred_acks(deferred) = pre_batch;
                if attempt + 1 == ATTEMPTS {
                    let error = format!(
                        "retained {} writes after {ATTEMPTS} attempts; failed {}: {error:?}",
                        batch.len(),
                        failed_write
                            .as_deref()
                            .unwrap_or("transaction or database task")
                    );
                    warn!("chat-store: {error}");
                    return Err((error, false));
                }
                oxidezap_platform::sleep(std::time::Duration::from_millis(25 << attempt)).await;
            }
        }
    }
    unreachable!("bounded attempts return an outcome")
}

fn write_description(message: &WriterMsg) -> String {
    match message {
        WriterMsg::Outgoing { chat, msg_id, .. } => format!("outgoing {msg_id:?} in {chat}"),
        WriterMsg::Edit {
            chat, target_id, ..
        } => format!("edit {target_id:?} in {chat}"),
        WriterMsg::Revoke {
            chat, target_id, ..
        } => format!("revoke {target_id:?} in {chat}"),
        WriterMsg::Reaction {
            chat, target_id, ..
        } => format!("reaction {target_id:?} in {chat}"),
        WriterMsg::SendFailed { chat, msg_id } => format!("send failure {msg_id:?} in {chat}"),
        WriterMsg::Event(event) | WriterMsg::InboundDurability { event, .. } => {
            if let Some(batch) = event.as_messages() {
                format!(
                    "message event {:?}",
                    batch.messages.first().map(|message| &message.info.id)
                )
            } else {
                "non-message event".into()
            }
        }
        _ => "metadata write".into(),
    }
}

fn is_commit_barrier_error(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut source = Some(error);
    while let Some(current) = source {
        if current.downcast_ref::<CommitBarrierError>().is_some() {
            return true;
        }
        source = current.source();
    }
    false
}

fn emit_changes(changes: &broadcast::Sender<StoreChange>, cs: ChangeSet) {
    if cs.chats {
        let _ = changes.send(StoreChange::Chats);
    }
    if cs.contacts {
        let _ = changes.send(StoreChange::Contacts);
    }
    for chat in cs.message_chats {
        if let Ok(jid) = Jid::from_str(&chat) {
            let _ = changes.send(StoreChange::Messages { chat: jid });
        }
    }
    for (chat, id) in cs.message_rows {
        if let Ok(jid) = Jid::from_str(&chat) {
            let _ = changes.send(StoreChange::Message { chat: jid, id });
        }
    }
}

fn apply_writer_msg(
    conn: &mut SqliteConnection,
    device_id: i32,
    msg: &WriterMsg,
    cs: &mut ChangeSet,
    deferred: &mut DeferredAcks,
) -> QueryResult<()> {
    match msg {
        WriterMsg::Event(event) => apply_event(conn, device_id, event, cs, deferred),
        WriterMsg::Operation { chat, operation_id } => deferred.record_operation(
            conn,
            device_id,
            &chat.to_string(),
            operation_id,
            wacore::time::now_millis(),
        ),
        WriterMsg::InboundDurability { event, .. } => {
            apply_event(conn, device_id, event, cs, deferred)
        }
        WriterMsg::Reconcile(chat) => {
            let wire = chat.to_string();
            let aliases = crate::lid::chat_key_candidates(conn, device_id, &wire)?;
            let Some(mut survivor) = aliases.first().cloned() else {
                return Ok(());
            };
            // Reconcile populated keys even when every other alias is empty:
            // merge_split_chat is intentionally a no-op for an empty source,
            // and must not be the only path that cleans one-key legacy rows.
            for alias in &aliases {
                crate::store::message_identity::reconcile_chat(conn, device_id, alias, cs)?;
            }
            for alias in aliases.iter().skip(1) {
                survivor = crate::lid::merge_split_chat(conn, device_id, &survivor, alias, cs)?;
            }
            Ok(())
        }
        WriterMsg::SharedHistoryAttempt(bundle) => {
            super::shared_history::attempted(conn, device_id, bundle)
        }
        WriterMsg::SharedHistory { bundle, history } => {
            super::shared_history::apply(conn, device_id, bundle, history.as_ref(), cs)
        }
        WriterMsg::ReconcileAll => {
            crate::store::message_identity::reconcile_all(conn, device_id, cs)?;
            crate::lid::reconcile_known_chats(conn, device_id, cs)?;
            crate::store::message_identity::mark_mapping_repair_current(conn, device_id)
        }
        WriterMsg::ReconcileMappings(mappings) => {
            crate::store::message_identity::reconcile_mappings(conn, device_id, mappings, cs)?;
            // Learning an alias can make evidence answerable even when there
            // is only one chat and no message row needed identity repair.
            for (lid, pn) in mappings {
                cs.pending_receipt_chats
                    .insert(Jid::new(lid.clone(), wacore_binary::Server::Lid).to_string());
                cs.pending_receipt_chats
                    .insert(Jid::new(pn.clone(), wacore_binary::Server::Pn).to_string());
            }
            Ok(())
        }
        WriterMsg::Outgoing {
            chat,
            msg_id,
            proto,
            kind,
            text,
            timestamp_ms,
            scheduled_at_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            let is_status_post = chat_str == oxidezap_core::STATUS_BROADCAST_JID
                && oxidezap_core::StatusPostKey::from_feed_id(msg_id).is_some();
            let (storage_chat, storage_id) = if is_status_post {
                super::status_posts::storage_key(conn, device_id, &chat_str, msg_id)?
            } else {
                (
                    chat_str.as_str(),
                    std::borrow::Cow::Borrowed(msg_id.as_str()),
                )
            };
            // Same compaction as inbound (a reply sent from here embeds the
            // parent the same way); undecodable input is kept as-is.
            let (proto_bytes, proto_codec, rendition_parent_id) =
                crate::storage_proto::compact_encoded_proto(conn, device_id, storage_chat, proto)?;
            let stored = insert_message(
                conn,
                device_id,
                NewMessage {
                    rendition_parent_id: rendition_parent_id.as_deref(),
                    chat_jid: storage_chat,
                    msg_id: storage_id.as_ref(),
                    sender_jid: "",
                    from_me: true,
                    timestamp_ms: *timestamp_ms,
                    kind,
                    text: text.as_deref(),
                    proto: Some(&proto_bytes),
                    proto_codec,
                    status: wa::web_message_info::Status::PENDING as i32,
                    history_status: None,
                    starred: false,
                    overwrite: true,
                    scheduled_at_ms: *scheduled_at_ms,
                },
                cs,
            )?;
            if stored != StoredRow::Skipped {
                if is_status_post {
                    super::status_posts::touch_feed(conn, device_id, *timestamp_ms, cs)?;
                } else if rendition_parent_id.is_none() {
                    bump_chat(
                        conn,
                        device_id,
                        &chat_str,
                        ChatBump {
                            msg_id,
                            ts_ms: *timestamp_ms,
                            preview: text.as_deref(),
                            kind: Some(kind),
                            unread_delta: 0,
                        },
                    )?;
                }
                // The affected chat is published below, including new chats.
                // A send does not require rehydrating the entire list.
                // The row this send's ack was waiting for now exists. Applying
                // it here also corrects the optimistic timestamp we just wrote
                // to the server's, before anything renders the row.
                while let Some(ack) =
                    deferred.take_matching(msg_id, &chat_str, wacore::time::now_millis())
                {
                    if let AckApplied::Deferrable(_) =
                        apply_server_ack_with_operations(conn, device_id, &ack, cs, deferred)?
                    {
                        // The row exists, so this should not happen; say so rather
                        // than let the ack vanish the way it used to.
                        warn!(
                            target: "ChatStore/Ack",
                            "Held ack for {msg_id} matched no row even after its insert"
                        );
                    }
                }
            }
            cs.message_chats.insert(chat_str);
            Ok(())
        }
        WriterMsg::Edit {
            chat,
            target_id,
            proto,
            kind,
            text,
            timestamp_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            if apply_edit(
                conn,
                device_id,
                &chat_str,
                target_id,
                "",
                true,
                text.as_deref(),
                kind,
                proto,
                *timestamp_ms,
                super::message_rows::RowSource::Live,
                cs,
            )? {
                cs.chats = true;
            }
            cs.message_chats.insert(chat_str);
            Ok(())
        }
        WriterMsg::Revoke {
            chat,
            target_id,
            target_from_me,
            target_participant,
            timestamp_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            if apply_revoke(
                conn,
                device_id,
                &chat_str,
                target_id,
                target_participant,
                *target_from_me,
                *timestamp_ms,
                true,
                super::message_rows::RowSource::Live,
                cs,
            )? {
                cs.chats = true;
            }
            cs.message_chats.insert(chat_str);
            Ok(())
        }
        WriterMsg::Reaction {
            chat,
            target_id,
            target_from_me,
            target_participant,
            sender,
            emoji,
            timestamp_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            let author = if *target_from_me {
                Some("")
            } else {
                target_participant.as_deref()
            };
            let mut matches = local_reaction_target_matches(
                conn,
                device_id,
                &chat_str,
                target_id,
                *target_from_me,
                target_participant.as_deref(),
            )?;
            // A downloaded sticker can finish before the target arrives.
            // Only enrich an existing placeholder for this exact event.
            if !matches
                && emoji.starts_with("webp:")
                && let Some(key) = super::reaction::reaction_key(
                    conn, device_id, &chat_str, target_id, author, sender, false,
                )?
            {
                use schema::reactions::dsl as r;
                matches = r::reactions
                    .filter(r::device_id.eq(device_id))
                    .filter(r::chat_jid.eq(&chat_str))
                    .filter(r::msg_id.eq(target_id))
                    .filter(r::sender_jid.eq(key.sender))
                    .filter(r::target_author.eq(key.target))
                    .filter(r::ts_ms.eq(*timestamp_ms))
                    .filter(r::emoji.eq("[sticker]").or(r::emoji.like("webp:%")))
                    .select(r::ts_ms)
                    .first::<i64>(conn)
                    .optional()?
                    .is_some();
            }
            if matches
                && apply_reaction(
                    conn,
                    device_id,
                    &chat_str,
                    super::reaction::ReactionWrite {
                        target_id,
                        target_author: author,
                        sender,
                        emoji,
                        time: super::reaction::ReactionTime::Exact(*timestamp_ms),
                        sticker: None,
                    },
                )?
            {
                cs.message_chats.insert(chat_str);
            }
            Ok(())
        }
        WriterMsg::Unschedule {
            chat,
            target_id,
            timestamp_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            if crate::store::scheduled::apply_unschedule(
                conn,
                device_id,
                &chat_str,
                target_id,
                "",
                true,
                *timestamp_ms,
                true,
                false,
                cs,
            )? {
                cs.chats = true;
            }
            cs.message_chats.insert(chat_str);
            Ok(())
        }
        WriterMsg::Avatar {
            jid,
            picture_id,
            cache_key,
            seq,
        } => crate::store::avatar::upsert(conn, device_id, jid, picture_id, cache_key, *seq),
        WriterMsg::AvatarCleared { jid, seq } => {
            crate::store::avatar::delete(conn, device_id, jid, *seq)
        }
        WriterMsg::ChannelMutes { writes, expected } => {
            use diesel::prelude::*;
            use schema::chats::dsl;
            for (jid, muted) in writes {
                if !jid.ends_with("@newsletter") {
                    continue;
                }
                let current: Option<(Option<i64>, bool, i64)> = dsl::chats
                    .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq(jid)))
                    .select((
                        dsl::muted_until,
                        dsl::mute_appstate_seen,
                        dsl::mute_revision,
                    ))
                    .first(conn)
                    .optional()?;
                let (stored, seen, revision) = current.unwrap_or((None, false, 0));
                if let Some(expected) = expected {
                    let before = expected.get(jid).copied();
                    // A row known at lookup time and deleted since then is
                    // different from a genuinely unseen subscribed channel.
                    if before.is_some() && current.is_none() {
                        continue;
                    }
                    if revision != before.unwrap_or(0) {
                        continue;
                    }
                }
                let next_revision = revision.checked_add(1).ok_or_else(|| {
                    diesel::result::Error::SerializationError("mute revision exhausted".into())
                })?;
                // A preference exists independently of message history. Persist
                // it now so the first inbound message observes the same policy.
                crate::store::chat_rows::ensure_preference_chat(conn, device_id, jid)?;
                let until = muted.then_some(i64::MAX);
                diesel::update(
                    dsl::chats.filter(dsl::device_id.eq(device_id).and(dsl::jid.eq(jid))),
                )
                .set((
                    dsl::muted_until.eq(until),
                    dsl::mute_appstate_seen.eq(true),
                    dsl::mute_revision.eq(next_revision),
                ))
                .execute(conn)?;
                if current.is_none() || stored != until || !seen {
                    cs.message_chats.insert(jid.clone());
                }
            }
            Ok(())
        }
        WriterMsg::ChatNames(names) => {
            crate::store::chat_names::apply_chat_names(conn, device_id, names, cs)
        }
        WriterMsg::ChannelMetadata { channels, expected } => {
            crate::store::channels::upsert_channel_metadata(
                conn,
                device_id,
                channels,
                expected.as_ref(),
                cs,
            )
        }
        WriterMsg::ChannelFollowing { jid, following } => {
            crate::store::channels::set_channel_following(conn, device_id, jid, *following, cs)
        }
        WriterMsg::ReconcileSubscribedChannels {
            subscribed_jids,
            expected,
        } => crate::store::channels::reconcile_subscribed_channels(
            conn,
            device_id,
            subscribed_jids,
            expected.as_ref(),
            cs,
        ),
        WriterMsg::ChannelMessages { chat_jid, posts } => {
            crate::store::channels::store_channel_messages(conn, device_id, chat_jid, posts, cs)
        }
        WriterMsg::PinInChat {
            chat,
            target_msg_id,
            pin_msg_id,
            sender,
            pinned,
            duration_secs,
            timestamp_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            let op = crate::materialize::PinInChatOp {
                target_msg_id: target_msg_id.clone(),
                pin_type: if *pinned {
                    crate::materialize::PinOpKind::Pin
                } else {
                    crate::materialize::PinOpKind::Unpin
                },
                sender_ts_ms: Some(*timestamp_ms),
                duration_secs: *duration_secs,
            };
            crate::store::pins::apply_pin_in_chat(
                conn,
                device_id,
                crate::store::pins::PinInChatRowWrite {
                    chat_jid: &chat_str,
                    pin_msg_id,
                    sender_jid: sender,
                    fallback_ts_ms: *timestamp_ms,
                    op: &op,
                },
                cs,
            )?;
            Ok(())
        }
        WriterMsg::PollVote {
            chat,
            poll_msg_id,
            voter,
            enc_payload,
            enc_iv,
            sender_ts_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            let voter_str = voter.to_non_ad_string();
            crate::store::pins::apply_poll_vote(
                conn,
                device_id,
                crate::store::pins::PollVoteRowWrite {
                    chat_jid: &chat_str,
                    poll_msg_id,
                    voter_jid: &voter_str,
                    enc_payload,
                    enc_iv,
                    sender_ts_ms: *sender_ts_ms,
                },
                cs,
            )?;
            Ok(())
        }
        WriterMsg::EventResponse {
            chat,
            event_id,
            responder,
            enc_payload,
            enc_iv,
            sender_ts_ms,
        } => {
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            let responder_str = responder.to_non_ad_string();
            crate::store::pins::apply_event_response(
                conn,
                device_id,
                crate::store::pins::EventResponseRowWrite {
                    chat_jid: &chat_str,
                    event_id,
                    responder_jid: &responder_str,
                    enc_payload,
                    enc_iv,
                    sender_ts_ms: *sender_ts_ms,
                },
                cs,
            )?;
            Ok(())
        }
        WriterMsg::GroupHierarchies(writes) => {
            crate::store::group_hierarchy::apply_group_hierarchies(conn, device_id, writes, cs)
        }
        WriterMsg::AudioPlayed {
            chat,
            message_id,
            sender,
            receipt_sent,
        } => {
            use schema::messages::dsl;
            let chat = route_chat(conn, device_id, chat.clone(), cs)?;
            let rows = super::message_identity::matching_rows(
                conn, device_id, &chat, message_id, false, sender,
            )?;
            for row in rows {
                let changed =
                    diesel::update(dsl::messages.filter(dsl::id.eq(row.id).and(dsl::status.lt(5))))
                        .set(dsl::status.eq(5))
                        .execute(conn)?;
                if *receipt_sent {
                    diesel::sql_query("INSERT OR IGNORE INTO audio_played_receipts (device_id, message_row_id) VALUES (?, ?)")
                        .bind::<diesel::sql_types::Integer,_>(device_id)
                        .bind::<diesel::sql_types::BigInt,_>(row.id).execute(conn)?;
                }
                if changed > 0 {
                    cs.message_chats.insert(chat.clone());
                }
            }
            Ok(())
        }
        WriterMsg::StatusWatched { chat, msg_ids } => {
            // Routed like every other write that targets a row. The broadcast
            // this is called with today routes to itself, but the method is
            // public and its doc names no restriction: a user chat given here
            // unrouted would write under the key half the reads do not look
            // at.
            let chat_str = route_chat(conn, device_id, chat.to_string(), cs)?;
            // Ours carry the peer's read tick in this column, so a local view
            // must not set it; and `< READ` is what keeps a second viewing —
            // or a played voice status — from moving anything backwards.
            let mut partitions = std::collections::BTreeMap::<&str, Vec<_>>::new();
            for id in msg_ids {
                let (partition, id) =
                    super::status_posts::storage_key(conn, device_id, &chat_str, id)?;
                partitions.entry(partition).or_default().push(id);
            }
            let mut updated = 0;
            for (partition, ids) in partitions {
                for chunk in ids.chunks(crate::queries::BIND_CHUNK) {
                    use schema::messages::dsl;
                    updated += diesel::update(
                        dsl::messages
                            .filter(dsl::device_id.eq(device_id))
                            .filter(dsl::chat_jid.eq(partition))
                            .filter(dsl::msg_id.eq_any(chunk))
                            .filter(dsl::from_me.eq(false))
                            .filter(dsl::status.lt(wa::web_message_info::Status::READ as i32)),
                    )
                    .set(dsl::status.eq(wa::web_message_info::Status::READ as i32))
                    .execute(conn)?;
                }
            }
            // Same rule as every other write here: an invalidation is a claim
            // that something changed, and re-watching an update changes
            // nothing.
            if updated > 0 {
                cs.message_chats.insert(chat_str);
            }
            Ok(())
        }
        WriterMsg::SendFailed { chat, msg_id } => {
            // The routing every other write that targets a row goes through.
            // The caller names the chat the send named, so a row written
            // under a peer's LID was looked for under their phone number:
            // nothing matched, nothing was invalidated, and the message sat
            // PENDING for the rest of the session — a spinner with no error
            // state and no retry.
            //
            // Routed by hand rather than through `route_chat`, which claims
            // the wire key up front: here the claim is owed only if a row
            // actually moved, and the common case is a failure that lost the
            // race to a positive ack and writes nothing at all.
            let wire = chat.to_string();
            let chat_str = crate::lid::route_chat_key(conn, device_id, &wire, cs)?;
            // Same guard as the nack path: a row past PENDING already got its
            // positive answer, so a late local failure must not regress it.
            let updated = diesel::update(
                message_row(device_id, &chat_str, msg_id).filter(
                    schema::messages::from_me
                        .eq(true)
                        .and(
                            schema::messages::status
                                .eq(wa::web_message_info::Status::PENDING as i32),
                        )
                        .and(schema::messages::kind.ne(crate::materialize::KIND_SCHEDULED_MESSAGE)),
                ),
            )
            .set(schema::messages::status.eq(wa::web_message_info::Status::ERROR as i32))
            .execute(conn)?;
            // A no-op update (row already acked, or unknown id) must not
            // broadcast an invalidation and re-hydrate the UI for nothing.
            if updated > 0 {
                if chat_str != wire {
                    cs.message_chats.insert(wire);
                }
                cs.message_chats.insert(chat_str);
            }
            Ok(())
        }
        // These commands receive a reply outside the batched transaction.
        WriterMsg::Flush(_) | WriterMsg::Stop(_) | WriterMsg::SaveStickerPack { .. } => Ok(()),
    }
}

/// Route a wire chat key to the key the thread's rows actually live under, and
/// claim the wire key as well when the two differ.
///
/// The claim is the half that is easy to forget: a window watching the peer
/// under the identity that addressed the traffic answers a `Messages`
/// invalidation for THAT key, so writing under the routed key and naming only
/// it leaves that window showing the thread as it was.
///
/// The claim is unconditional, which is the right trade for a path that
/// materializes a row — it has something to say by the time it gets here. A
/// path whose common case writes nothing wants the claim held back until it
/// does, and routes by hand instead; `SendFailed` is that case and says so.
pub(super) fn route_chat(
    conn: &mut SqliteConnection,
    device_id: i32,
    wire: String,
    cs: &mut ChangeSet,
) -> QueryResult<String> {
    let routed = crate::lid::route_chat_key(conn, device_id, &wire, cs)?;
    if routed != wire {
        cs.message_chats.insert(wire);
    }
    Ok(routed)
}

/// Match the full target identity, not just its sender-chosen id. Device
/// suffixes and known PN/LID aliases normalize before participant comparison.
fn local_reaction_target_matches(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    target_from_me: bool,
    target_participant: Option<&str>,
) -> QueryResult<bool> {
    let target: Option<(bool, String)> = message_row(device_id, chat, target_id)
        .filter(schema::messages::revoked.eq(false))
        .order(schema::messages::id.asc())
        .select((schema::messages::from_me, schema::messages::sender_jid))
        .first(conn)
        .optional()?;
    let Some((stored_from_me, stored_sender)) = target else {
        return Ok(false);
    };
    let Some(participant) = target_participant else {
        if target_from_me {
            return Ok(stored_from_me);
        }
        let needs_participant = Jid::from_str(chat).is_ok_and(|jid| {
            jid.is_group() || jid.is_status_broadcast() || jid.is_broadcast_list()
        });
        return Ok(stored_from_me == target_from_me && !needs_participant);
    };
    authors_match(
        conn,
        device_id,
        stored_from_me,
        &stored_sender,
        target_from_me,
        participant,
    )
}
