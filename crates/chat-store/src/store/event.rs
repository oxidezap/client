//! The client's event stream, applied. One `match` over the events this store
//! subscribes to; each arm either writes the chat row the event is about or
//! hands it to the module that materializes its kind.

use diesel::prelude::*;
use wacore::stanza::groups::GroupNotificationAction;
use wacore::types::events::Event;
use wacore_binary::{Jid, JidExt};
use waproto::whatsapp as wa;

use crate::materialize::{KIND_UNDECRYPTABLE, unavailable_kind};
use crate::schema;
use crate::store::ack::{AckApplied, DeferredAcks, apply_server_ack_with_operations};
use crate::store::chat_rows::{
    ChatBump, bump_chat, chat_row, delete_chat_rows, ensure_chat, recompute_chat_preview,
    remaining_messages,
};
use crate::store::contacts::{
    clear_contact_names, clear_contact_removal_tombstones, update_address_book_chat_names,
    upsert_contact_names,
};
use crate::store::history_sync::apply_history_sync;
use crate::store::inbound::apply_inbound;
use crate::store::message_identity::resolve_target;
use crate::store::message_rows::{NewMessage, StoredRow, insert_message, message_row};
use crate::store::read_state::{
    UNREAD_MARKER, advance_read_state, clear_unread_marker, count_uncovered_incoming, count_unread,
    range_bound, reconcile_unread_counts, set_unread_count,
};
use crate::store::receipt::apply_receipt;
use crate::store::writer::{ChangeSet, route_chat};

pub(super) fn apply_event(
    conn: &mut SqliteConnection,
    device_id: i32,
    event: &Event,
    cs: &mut ChangeSet,
    deferred: &mut DeferredAcks,
) -> QueryResult<()> {
    match event {
        Event::OfflineSyncCompleted(_) => {
            // The drain is over: every receipt and read verdict that
            // survived it is in the writer FIFO ahead of this event.
            // Apply retained tick evidence whose owners materialized
            // under keys no batch named, then recount badges against the
            // read evidence on hand — the reconciliation a lost or
            // out-of-order read event otherwise never gets.
            super::offline_receipts::apply_all(conn, device_id, cs)?;
            reconcile_unread_counts(conn, device_id, cs)
        }
        Event::Messages(batch) => {
            for inbound in batch.iter() {
                apply_inbound(conn, device_id, inbound, cs)?;
            }
            Ok(())
        }
        Event::Receipt(receipt) => apply_receipt(conn, device_id, receipt, cs),
        Event::ServerAck(ack) => {
            if let AckApplied::Deferrable(chat) =
                apply_server_ack_with_operations(conn, device_id, ack, cs, deferred)?
            {
                deferred.defer(ack, chat, wacore::time::now_millis());
            }
            Ok(())
        }
        Event::UndecryptableMessage(undec) => {
            // A failed status decryption has no content to display. Recovery
            // will file the decrypted update in the feed.
            if undec.info.is_status_stanza && !undec.info.source.chat.is_status_broadcast() {
                return Ok(());
            }
            let kind = unavailable_kind(undec.unavailable_type).unwrap_or(KIND_UNDECRYPTABLE);
            let chat = route_chat(conn, device_id, undec.info.source.chat.to_string(), cs)?;
            let sender = undec.info.source.sender.to_string();
            let inserted = insert_message(
                conn,
                device_id,
                NewMessage {
                    rendition_parent_id: None,
                    chat_jid: &chat,
                    msg_id: &undec.info.id,
                    sender_jid: &sender,
                    from_me: undec.info.source.is_from_me,
                    timestamp_ms: undec.info.timestamp.as_millis(),
                    kind,
                    text: None,
                    proto: None,
                    // No bytes, no representation.
                    proto_codec: crate::storage_proto::CODEC_RAW,
                    status: wa::web_message_info::Status::DELIVERY_ACK as i32,
                    history_status: None,
                    starred: false,
                    overwrite: false,
                    scheduled_at_ms: None,
                },
                cs,
            )?;
            // A duplicate placeholder (or one for an id that was already
            // recovered/revoked) must neither recount nor blank the preview.
            if inserted == StoredRow::Inserted {
                bump_chat(
                    conn,
                    device_id,
                    &chat,
                    ChatBump {
                        msg_id: &undec.info.id,
                        ts_ms: undec.info.timestamp.as_millis(),
                        preview: None,
                        kind: Some(kind),
                        unread_delta: i32::from(!undec.info.source.is_from_me),
                    },
                )?;
                cs.chats = true;
            }
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::HistorySync(lazy) => apply_history_sync(conn, device_id, lazy, cs),
        Event::ScheduledMessageRevealed(revealed) => {
            super::scheduled::apply_reveal(conn, device_id, revealed, cs)
        }
        Event::ScheduledMessagePosted(posted) => {
            super::scheduled::apply_posted(conn, device_id, posted, cs)
        }
        Event::ContactUpdate(update) => {
            clear_contact_removal_tombstones(conn, device_id, &update.jid.to_string())?;
            upsert_contact_names(
                conn,
                device_id,
                &update.jid.to_string(),
                update.action.full_name.as_deref(),
                update.action.first_name.as_deref(),
            )?;
            cs.chats |= update_address_book_chat_names(
                conn,
                device_id,
                &update.jid.to_string(),
                update.action.full_name.as_deref(),
                update.action.first_name.as_deref(),
            )?;
            cs.contacts = true;
            Ok(())
        }
        Event::ContactRemoved(removed) => {
            let (contacts_changed, chats_changed) =
                clear_contact_names(conn, device_id, &removed.jid.to_string())?;
            cs.contacts |= contacts_changed;
            cs.chats |= chats_changed;
            Ok(())
        }
        // A group renamed is a fact about the chat row, not only a sentence
        // in the timeline. Without it the header and the sidebar kept the old
        // name for as long as the store was the thing being asked — which is
        // always, since a front end's list is the store's — while the
        // conversation said underneath that it had changed.
        Event::GroupUpdate(update) => {
            super::group_membership::apply(conn, device_id, update, cs)?;
            let GroupNotificationAction::Subject { subject, .. } = &*update.action else {
                // Every other action is people and permissions; the timeline
                // notice says all there is to say about those.
                return Ok(());
            };
            let chat =
                crate::lid::route_chat_key(conn, device_id, &update.group_jid.to_string(), cs)?;
            ensure_chat(conn, device_id, &chat)?;
            // Only when it is news. The server redelivers notifications, and
            // an invalidation is a claim that something changed: setting the
            // flag for a subject the row already holds buys a whole chat-list
            // reload for nothing.
            let stored: Option<String> = chat_row(device_id, &chat)
                .select(schema::chats::name)
                .first::<Option<String>>(conn)?;
            if stored.as_deref() == Some(subject.as_str()) {
                return Ok(());
            }
            diesel::update(chat_row(device_id, &chat))
                .set((
                    schema::chats::name.eq(subject),
                    schema::chats::name_from_address_book.eq(false),
                    schema::chats::address_book_fallback.eq(None::<String>),
                ))
                .execute(conn)?;
            cs.chats = true;
            Ok(())
        }
        // The pin, mute and archive arms hold one shape — derive the value,
        // read the column, write it only when it is news — over three columns
        // of three types. Sharing it needs a function generic over diesel's
        // `Column` with a load bound to match, or an enum naming the three,
        // and either buys the repetition back as machinery; the half that
        // actually differs (what the wire value means) is the half worth
        // reading anyway. `set_unread_count` is the same shape written out for
        // a fourth column, which is this tree's answer to the question.
        Event::PinUpdate(update) => {
            let pinned_at = update
                .action
                .pinned
                .unwrap_or(false)
                .then(|| update.timestamp.as_millis());
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            crate::store::chat_rows::ensure_preference_chat(conn, device_id, &chat)?;
            // Only when it is news, the same rule the subject change already
            // holds: the server redistributes app-state mutations on every
            // resync, and a pin the row already carries would buy a full
            // chat-list reload — the one load that may prune.
            let stored: Option<i64> = chat_row(device_id, &chat)
                .select(schema::chats::pinned_at)
                .first(conn)?;
            if stored == pinned_at {
                return Ok(());
            }
            diesel::update(chat_row(device_id, &chat))
                .set(schema::chats::pinned_at.eq(pinned_at))
                .execute(conn)?;
            // Named, not whole-list: a pin moves one chat without touching
            // membership, so the debounced reload rebuilds just it — fetched
            // by JID even when unpinning drops it past the first page, where
            // the whole-list reload a `Chats` buys would never reach it.
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::MuteUpdate(update) => {
            let Some(muted) = update.action.muted else {
                // Missing is not an explicit unmute or app-state authority.
                return Ok(());
            };
            let muted_until = match (muted, update.action.mute_end_timestamp) {
                (false, _) => None,
                // WA Web rejects a mute without its timestamp. Zero means
                // unmuted, -1 is indefinite, positive values are unix ms.
                (true, None) => return Ok(()),
                (true, Some(0)) => None,
                (true, Some(until)) if until < 0 => Some(i64::MAX),
                (true, Some(until)) => Some(until),
            };
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            crate::store::chat_rows::ensure_preference_chat(conn, device_id, &chat)?;
            let (stored, seen, revision): (Option<i64>, bool, i64) = chat_row(device_id, &chat)
                .select((
                    schema::chats::muted_until,
                    schema::chats::mute_appstate_seen,
                    schema::chats::mute_revision,
                ))
                .first(conn)?;
            let next_revision = revision.checked_add(1).ok_or_else(|| {
                diesel::result::Error::SerializationError("mute revision exhausted".into())
            })?;
            diesel::update(chat_row(device_id, &chat))
                .set((
                    schema::chats::muted_until.eq(muted_until),
                    schema::chats::mute_appstate_seen.eq(true),
                    schema::chats::mute_revision.eq(next_revision),
                ))
                .execute(conn)?;
            // A muted row may be past the first page. Reload this identity
            // directly so the tray and existing windows receive the change.
            if stored != muted_until || !seen {
                cs.message_chats.insert(chat);
            }
            Ok(())
        }
        Event::ArchiveUpdate(update) => {
            let Some(archived) = update.action.archived else {
                // Missing is not an explicit unarchive.
                return Ok(());
            };
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            crate::store::chat_rows::ensure_preference_chat(conn, device_id, &chat)?;
            let (stored, seen): (bool, bool) = chat_row(device_id, &chat)
                .select((
                    schema::chats::archived,
                    schema::chats::archive_appstate_seen,
                ))
                .first(conn)?;
            if stored == archived && seen {
                return Ok(());
            }
            diesel::update(chat_row(device_id, &chat))
                .set((
                    schema::chats::archived.eq(archived),
                    schema::chats::archive_appstate_seen.eq(true),
                ))
                .execute(conn)?;
            cs.chats = true;
            Ok(())
        }
        Event::MarkChatAsReadUpdate(update) => {
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            ensure_chat(conn, device_id, &chat)?;
            if update.action.read.unwrap_or(false) {
                // A delayed replay only covers messages up to its range;
                // anything we materialized past it is still unread. Reads
                // fold into the monotonic read state (watermark + keyed
                // boundary ids), so later stale actions/receipts can't
                // resurrect the badge — and a stale replay itself changes
                // nothing.
                let advanced = match range_bound(&update.action.message_range) {
                    Some(bound) => {
                        // A keyed boundary second can't be expressed by the
                        // watermark alone: it stops short and the named ids
                        // ride along in the state.
                        let (watermark, ids): (i64, &[String]) = match &bound.keys {
                            Some(keys) => (bound.second_start_ms - 1, keys.as_slice()),
                            None => (bound.second_end_ms, &[]),
                        };
                        advance_read_state(conn, device_id, &chat, watermark, ids)?
                    }
                    None => {
                        use schema::messages::dsl;
                        let newest: Option<Option<i64>> = dsl::messages
                            .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq(&chat)))
                            .filter(dsl::rendition_parent_id.is_null())
                            .select(diesel::dsl::max(dsl::timestamp_ms))
                            .first(conn)
                            .optional()?;
                        // The action's own timestamp is the read moment:
                        // app-state can overtake the offline drain, and
                        // messages materializing after it with earlier
                        // timestamps were already read on the other
                        // device. The newest present row still wins when
                        // it is later, and the clock caps a skewed action
                        // timestamp so it cannot swallow future badges.
                        let read_moment =
                            update.timestamp.as_millis().min(wacore::time::now_millis());
                        let watermark = newest.flatten().unwrap_or(0).max(read_moment);
                        advance_read_state(conn, device_id, &chat, watermark, &[])?
                    }
                };
                match advanced {
                    Some(state) => {
                        let unread = count_unread(conn, device_id, &chat, &state)?;
                        set_unread_count(conn, device_id, &chat, unread, cs)?;
                    }
                    // Cursor didn't move (re-reading an already-read chat),
                    // but a read still clears a manual-unread marker — the
                    // same write, under the same no-write-no-reload rule, that
                    // the `ReadSelf` receipt owes.
                    None => clear_unread_marker(conn, device_id, &chat, cs)?,
                }
            } else {
                set_unread_count(conn, device_id, &chat, UNREAD_MARKER, cs)?;
            }
            Ok(())
        }
        Event::StarUpdate(update) => {
            let chat =
                crate::lid::route_chat_key(conn, device_id, &update.chat_jid.to_string(), cs)?;
            let starred = update.action.starred.unwrap_or(false);
            let stored: Option<bool> = message_row(device_id, &chat, &update.message_id)
                .select(schema::messages::starred)
                .first(conn)
                .optional()?;
            // A row we do not hold, or one already starred this way: nothing
            // to reload for.
            if stored != Some(!starred) {
                return Ok(());
            }
            diesel::update(message_row(device_id, &chat, &update.message_id))
                .set(schema::messages::starred.eq(starred))
                .execute(conn)?;
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::DeleteChatUpdate(update) => {
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            let bound = range_bound(&update.action.message_range);
            let update_ts_ms = update.timestamp.as_millis();
            let stored_pinned: Option<i64> = chat_row(device_id, &chat)
                .select(schema::chats::pinned_at)
                .first(conn)
                .optional()?
                .flatten();
            let pinned_after_delete = stored_pinned.is_some_and(|p| p > update_ts_ms);
            if pinned_after_delete && bound.is_none() {
                return Ok(());
            }
            delete_chat_rows(conn, device_id, &chat, true, bound.as_ref())?;
            // A delayed delete only covers up to its range: when newer
            // messages were already materialized locally, the chat survives
            // with them instead of vanishing.
            let survivors = remaining_messages(conn, device_id, &chat)?;
            match &bound {
                Some(bound) if survivors > 0 || pinned_after_delete => {
                    recompute_chat_preview(conn, device_id, &chat)?;
                    let unread = count_uncovered_incoming(conn, device_id, &chat, bound)?;
                    diesel::update(chat_row(device_id, &chat))
                        .set((
                            schema::chats::unread_count.eq(unread),
                            schema::chats::unread_initialized.eq(true),
                        ))
                        .execute(conn)?;
                }
                _ => {
                    diesel::delete(chat_row(device_id, &chat)).execute(conn)?;
                }
            }
            cs.chats = true;
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::ClearChatUpdate(update) => {
            let chat = crate::lid::route_chat_key(conn, device_id, &update.jid.to_string(), cs)?;
            let bound = range_bound(&update.action.message_range);
            let update_ts_ms = update.timestamp.as_millis();
            let stored_pinned: Option<i64> = chat_row(device_id, &chat)
                .select(schema::chats::pinned_at)
                .first(conn)
                .optional()?
                .flatten();
            if bound.is_none() && stored_pinned.is_some_and(|p| p > update_ts_ms) {
                return Ok(());
            }
            delete_chat_rows(
                conn,
                device_id,
                &chat,
                update.delete_starred,
                bound.as_ref(),
            )?;
            // Starred rows (and messages newer than the range) may survive the
            // clear: the preview/kind must reflect the newest survivor, not go
            // blank (or keep stale kind).
            recompute_chat_preview(conn, device_id, &chat)?;
            // Unread survivors past a ranged clear keep their badge; an
            // unranged clear empties the chat, so zero is exact there.
            let unread = match &bound {
                Some(bound) => count_uncovered_incoming(conn, device_id, &chat, bound)?,
                None => 0,
            };
            diesel::update(chat_row(device_id, &chat))
                .set((
                    schema::chats::unread_count.eq(unread),
                    schema::chats::unread_initialized.eq(true),
                ))
                .execute(conn)?;
            cs.chats = true;
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::DeleteMessageForMeUpdate(update) => {
            let chat =
                crate::lid::route_chat_key(conn, device_id, &update.chat_jid.to_string(), cs)?;
            let sender = update
                .participant_jid
                .as_ref()
                .map(ToString::to_string)
                .unwrap_or_else(|| chat.clone());
            let Some(target) = resolve_target(
                conn,
                device_id,
                &chat,
                &update.message_id,
                update.from_me,
                &sender,
                cs,
            )?
            else {
                return Ok(());
            };
            super::read_state::preserve_deleted_slot(conn, target.id)?;
            super::read_state::remove_row_badge(conn, device_id, &chat, target.id)?;
            let message_count: i64 = message_row(device_id, &chat, &update.message_id)
                .count()
                .get_result(conn)?;
            {
                use schema::messages::dsl;
                diesel::delete(
                    dsl::messages.filter(dsl::device_id.eq(device_id).and(dsl::id.eq(target.id))),
                )
                .execute(conn)?;
            }
            if message_count > 1 {
                use schema::reactions::dsl as r;
                super::reaction::preserve_unscoped_withdrawals(
                    conn,
                    device_id,
                    &chat,
                    &[&update.message_id],
                )?;
                diesel::delete(
                    r::reactions
                        .filter(r::device_id.eq(device_id))
                        .filter(r::chat_jid.eq(&chat))
                        .filter(r::msg_id.eq(&update.message_id))
                        .filter(
                            r::target_author.eq(&target.sender_jid).or(r::target_author
                                .eq(super::reaction::UNSCOPED)
                                .and(r::emoji.ne(""))),
                        ),
                )
                .execute(conn)?;
            }
            if message_count == 1 {
                diesel::delete(
                    schema::reactions::table.filter(
                        schema::reactions::device_id
                            .eq(device_id)
                            .and(schema::reactions::chat_jid.eq(&chat))
                            .and(schema::reactions::msg_id.eq(&update.message_id)),
                    ),
                )
                .execute(conn)?;
                diesel::sql_query("DELETE FROM reaction_withdrawals WHERE device_id=? AND chat_jid=? AND msg_id=?")
                    .bind::<diesel::sql_types::Integer,_>(device_id)
                    .bind::<diesel::sql_types::Text,_>(&chat)
                    .bind::<diesel::sql_types::Text,_>(&update.message_id)
                    .execute(conn)?;
                diesel::delete(
                    schema::message_receipts::table.filter(
                        schema::message_receipts::device_id
                            .eq(device_id)
                            .and(schema::message_receipts::chat_jid.eq(&chat))
                            .and(schema::message_receipts::msg_id.eq(&update.message_id)),
                    ),
                )
                .execute(conn)?;
                diesel::delete(
                    schema::pin_in_chat_message::table.filter(
                        schema::pin_in_chat_message::device_id
                            .eq(device_id)
                            .and(schema::pin_in_chat_message::chat_jid.eq(&chat))
                            .and(schema::pin_in_chat_message::target_msg_id.eq(&update.message_id)),
                    ),
                )
                .execute(conn)?;
            }
            // The deleted row may have been the chat's preview.
            recompute_chat_preview(conn, device_id, &chat)?;
            cs.chats = true;
            cs.message_chats.insert(chat);
            Ok(())
        }
        Event::FavoritesUpdate(update) => {
            use schema::app_favorites::dsl;
            let updated_ms = update.timestamp.as_millis();
            let mut desired: Vec<String> = Vec::with_capacity(update.action.favorites.len());
            for fav in &update.action.favorites {
                let Some(raw_jid) = fav.id.as_deref().map(str::trim).filter(|s| !s.is_empty())
                else {
                    continue;
                };
                let routed = crate::lid::route_chat_key(conn, device_id, raw_jid, cs)?;
                if !desired.contains(&routed) {
                    desired.push(routed);
                }
            }
            let existing: Vec<(String, i32)> = dsl::app_favorites
                .filter(dsl::device_id.eq(device_id))
                .order(dsl::position.asc())
                .select((dsl::chat_jid, dsl::position))
                .load(conn)?;
            let matches_existing = existing.len() == desired.len()
                && existing
                    .iter()
                    .enumerate()
                    .all(|(idx, (jid, pos))| *pos == idx as i32 && jid == &desired[idx]);
            if matches_existing {
                return Ok(());
            }
            diesel::delete(dsl::app_favorites.filter(dsl::device_id.eq(device_id)))
                .execute(conn)?;
            for (idx, chat_jid) in desired.into_iter().enumerate() {
                diesel::insert_into(dsl::app_favorites)
                    .values((
                        dsl::device_id.eq(device_id),
                        dsl::chat_jid.eq(chat_jid),
                        dsl::position.eq(idx as i32),
                        dsl::updated_ms.eq(updated_ms),
                    ))
                    .execute(conn)?;
            }
            cs.chats = true;
            Ok(())
        }
        Event::LabelEditUpdate(update) => {
            use schema::app_labels::dsl;
            let updated_ms = update.timestamp.as_millis();
            let existing: Option<(String, i32, Option<i32>, i32)> = dsl::app_labels
                .filter(
                    dsl::device_id
                        .eq(device_id)
                        .and(dsl::label_id.eq(&update.label_id)),
                )
                .select((dsl::name, dsl::color, dsl::predefined_id, dsl::deleted))
                .first(conn)
                .optional()?;

            let name = update
                .action
                .name
                .clone()
                .or_else(|| existing.as_ref().map(|e| e.0.clone()))
                .unwrap_or_default();
            let color = update
                .action
                .color
                .or_else(|| existing.as_ref().map(|e| e.1))
                .unwrap_or(0);
            let predefined_id = update
                .action
                .predefined_id
                .or_else(|| existing.as_ref().and_then(|e| e.2));
            let deleted = i32::from(
                update
                    .action
                    .deleted
                    .unwrap_or_else(|| existing.as_ref().is_some_and(|e| e.3 != 0)),
            );

            if existing.as_ref().is_some_and(|(n, c, p, d)| {
                n == &name && *c == color && *p == predefined_id && *d == deleted
            }) {
                return Ok(());
            }

            diesel::insert_into(dsl::app_labels)
                .values((
                    dsl::device_id.eq(device_id),
                    dsl::label_id.eq(&update.label_id),
                    dsl::name.eq(&name),
                    dsl::color.eq(color),
                    dsl::predefined_id.eq(predefined_id),
                    dsl::deleted.eq(deleted),
                    dsl::updated_ms.eq(updated_ms),
                ))
                .on_conflict((dsl::device_id, dsl::label_id))
                .do_update()
                .set((
                    dsl::name.eq(&name),
                    dsl::color.eq(color),
                    dsl::predefined_id.eq(predefined_id),
                    dsl::deleted.eq(deleted),
                    dsl::updated_ms.eq(updated_ms),
                ))
                .execute(conn)?;
            cs.chats = true;
            Ok(())
        }
        Event::LabelAssociationUpdate(update) => {
            use schema::chat_label_associations::dsl;
            let Some(labeled) = update.action.labeled else {
                return Ok(());
            };
            let updated_ms = update.timestamp.as_millis();
            let chat =
                crate::lid::route_chat_key(conn, device_id, &update.chat_jid.to_string(), cs)?;
            if labeled {
                let inserted = diesel::insert_into(dsl::chat_label_associations)
                    .values((
                        dsl::device_id.eq(device_id),
                        dsl::label_id.eq(&update.label_id),
                        dsl::chat_jid.eq(&chat),
                        dsl::updated_ms.eq(updated_ms),
                    ))
                    .on_conflict((dsl::device_id, dsl::label_id, dsl::chat_jid))
                    .do_nothing()
                    .execute(conn)?;
                if inserted > 0 {
                    cs.chats = true;
                    cs.message_chats.insert(chat);
                }
            } else {
                let keys = crate::lid::chat_key_candidates(conn, device_id, &chat)?;
                let deleted = diesel::delete(
                    dsl::chat_label_associations.filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::label_id.eq(&update.label_id))
                            .and(dsl::chat_jid.eq_any(keys)),
                    ),
                )
                .execute(conn)?;
                if deleted > 0 {
                    cs.chats = true;
                    cs.message_chats.insert(chat);
                }
            }
            Ok(())
        }
        Event::CallLogSync(sync) => {
            let ts_ms = sync
                .record
                .start_time
                .and_then(|s| u64::try_from(s).ok())
                .map(crate::types::wire_secs_to_ms)
                .unwrap_or_else(|| sync.timestamp.as_millis());
            apply_call_log_record(
                conn,
                device_id,
                &sync.call_id,
                Some(&sync.call_creator_jid),
                Some(sync.from_me),
                ts_ms,
                &sync.record,
                cs,
            )
        }
        Event::CallLogHistory(hist) => {
            let call_id = match hist.record.call_id.as_deref() {
                Some(id) if !id.is_empty() => id,
                _ => return Ok(()),
            };
            let Some(ts_ms) = hist.timestamp.map(|t| t.as_millis()).or_else(|| {
                hist.record
                    .start_time
                    .and_then(|s| u64::try_from(s).ok())
                    .map(crate::types::wire_secs_to_ms)
            }) else {
                return Ok(());
            };
            apply_call_log_record(
                conn,
                device_id,
                call_id,
                hist.call_creator_jid.as_ref(),
                hist.from_me,
                ts_ms,
                &hist.record,
                cs,
            )
        }
        _ => Ok(()),
    }
}

// An unmapped LID and a phone number alone cannot establish different users.
fn call_is_ours(
    conn: &mut SqliteConnection,
    device_id: i32,
    own: &[Jid],
    party: &Jid,
) -> QueryResult<Option<bool>> {
    if own.is_empty() {
        return Ok(None);
    }
    let mut comparable = false;
    for key in crate::lid::chat_key_candidates(conn, device_id, &party.to_non_ad_string())? {
        let Ok(alias) = key.parse::<Jid>() else {
            continue;
        };
        if own.contains(&alias) {
            return Ok(Some(true));
        }
        comparable |= own.iter().any(|id| id.server == alias.server);
    }
    Ok(comparable.then_some(false))
}

#[allow(clippy::too_many_arguments)]
fn apply_call_log_record(
    conn: &mut SqliteConnection,
    device_id: i32,
    call_id: &str,
    creator_jid: Option<&Jid>,
    direction: Option<bool>,
    ts_ms: i64,
    record: &wa::CallLogRecord,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use wa::call_log_record::CallResult;

    let creator = creator_jid
        .cloned()
        .or_else(|| record.call_creator_jid.as_deref()?.trim().parse().ok());
    let Some(creator) = creator.filter(|j| (j.is_pn() || j.is_lid()) && !j.user.is_empty()) else {
        return Ok(());
    };
    let sender = creator.to_non_ad_string();
    let group = record
        .group_jid
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let mut own = if direction != Some(true) || group.is_none() {
        super::message_identity::own_participant_jids(conn, device_id)?
            .into_iter()
            .filter_map(|s| s.parse::<Jid>().ok())
            .collect()
    } else {
        Vec::new()
    };
    // A negative SDK snapshot may only have compared one of the two
    // account identities. A stored alias can still prove this is our call.
    let from_me = if direction == Some(true) {
        true
    } else {
        let Some(ours) = call_is_ours(conn, device_id, &own, &creator)?.or(direction) else {
            return Ok(());
        };
        ours
    };
    let raw_chat = if let Some(group) = group {
        let Some(jid) = group
            .parse::<Jid>()
            .ok()
            .filter(|j| j.is_group() && !j.user.is_empty())
        else {
            return Ok(());
        };
        jid.to_non_ad_string()
    } else if from_me {
        own.push(creator.into_non_ad());
        let mut peer = None;
        for participant in &record.participants {
            let Some(user) = participant
                .user_jid
                .as_deref()
                .and_then(|s| s.trim().parse::<Jid>().ok())
                .filter(|j| (j.is_pn() || j.is_lid()) && !j.user.is_empty())
            else {
                continue;
            };
            if call_is_ours(conn, device_id, &own, &user)? == Some(false) {
                peer = Some(user.to_non_ad_string());
                break;
            }
        }
        let Some(peer) = peer else { return Ok(()) };
        peer
    } else {
        sender.clone()
    };

    let chat = crate::lid::route_chat_key(conn, device_id, &raw_chat, cs)?;
    let is_group = group.is_some();
    let is_video = record.is_video.unwrap_or(false);
    let label = if is_group {
        "Group call"
    } else if is_video {
        "Video call"
    } else {
        "Voice call"
    };
    let preview = match record.call_result {
        Some(CallResult::ONGOING) => format!("{label} · In call"),
        Some(CallResult::MISSED) => format!(
            "Missed {}",
            if is_group {
                "group call"
            } else if is_video {
                "video call"
            } else {
                "voice call"
            }
        ),
        Some(CallResult::REJECTED) => format!(
            "Declined {}",
            if is_video { "video call" } else { "voice call" }
        ),
        Some(CallResult::CANCELLED) => format!(
            "Cancelled {}",
            if is_video { "video call" } else { "voice call" }
        ),
        Some(CallResult::CONNECTED) => {
            let dur = record.duration.unwrap_or(0);
            if dur > 0 {
                format!("{label} ({dur}s)")
            } else {
                label.to_string()
            }
        }
        _ => label.to_string(),
    };
    let msg_id = format!("call:{call_id}");
    super::chat_rows::ensure_preference_chat(conn, device_id, &chat)?;
    // Fold prior identities before applying the current call result. The
    // generic merge deliberately favors older rows when content ties.
    if from_me {
        reconcile_outgoing_call(conn, device_id, &chat, &sender, &msg_id, is_group, cs)?;
    }
    super::message_rows::insert_with_source(
        conn,
        device_id,
        NewMessage {
            chat_jid: &chat,
            msg_id: &msg_id,
            sender_jid: &sender,
            from_me,
            timestamp_ms: ts_ms,
            kind: "call",
            text: Some(&preview),
            proto: None,
            proto_codec: 0,
            rendition_parent_id: None,
            status: wa::web_message_info::Status::READ as i32,
            history_status: None,
            starred: false,
            overwrite: true,
            scheduled_at_ms: None,
        },
        cs,
        super::message_rows::RowSource::ReadHistory,
    )?;
    super::chat_rows::recompute_chat_preview(conn, device_id, &chat)?;
    super::chat_rows::advance_chat_activity_to_newest(conn, device_id, &chat)?;
    cs.chats = true;
    cs.message_chats.insert(chat);
    Ok(())
}

// A previous sync may have seen only the creator's unmapped LID and filed
// this call as incoming. Only synthetic call rows can change direction.
fn reconcile_outgoing_call(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    sender: &str,
    id: &str,
    group: bool,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::messages as m;
    let creators = crate::lid::chat_key_candidates(conn, device, sender)?;
    let old_chats = if group {
        vec![chat.to_owned()]
    } else {
        creators.clone()
    };
    let old = m::table
        .filter(m::device_id.eq(device))
        .filter(m::chat_jid.eq_any(&old_chats))
        .filter(m::msg_id.eq(id))
        .filter(m::kind.eq("call"))
        .filter(m::proto.is_null())
        .filter(m::from_me.eq(false))
        .filter(m::sender_jid.eq_any(creators))
        .select((m::id, m::chat_jid, m::timestamp_ms))
        .load::<(i64, String, i64)>(conn)?;
    if old.is_empty() {
        return Ok(());
    }
    let outgoing = message_row(device, chat, id)
        .filter(m::from_me.eq(true))
        .filter(m::kind.eq("call"))
        .filter(m::proto.is_null())
        .select(m::id)
        .first::<i64>(conn)
        .optional()?;
    let ids: Vec<_> = outgoing
        .into_iter()
        .chain(old.iter().map(|row| row.0))
        .collect();
    super::message_identity::merge_rows(conn, device, id, chat, &ids, true)?;
    for (_, previous, timestamp) in old {
        if previous != chat {
            super::renditions::repair_chat(conn, device, &previous, timestamp, 0)?;
            cs.message_chats.insert(previous);
        }
    }
    Ok(())
}
