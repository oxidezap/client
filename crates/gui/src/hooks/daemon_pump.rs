//! Continuous daemon frame pumps dispatching events into pure state stores.

use std::sync::Arc;

use gpui::App;
use oxidezap_core::{AppState, CachedQrCode, Fault, Issued, Recovery, UiEvent};
use oxidezap_ipc::AccountIdentity;

use super::{HooksRuntime, daemon_sync};
use crate::session::{Events, FromDaemon};
use crate::stores::{self, generate_qr_png};

/// Spawn the continuous pump for the daemon control channel.
pub fn start_control_pump(mut events: Events, cx: &mut App) {
    let task = cx.spawn(async move |cx| {
        while let Some(msg) = events.recv().await {
            cx.update(|cx| handle_control_frame(msg, cx));
        }
    });
    cx.global_mut::<HooksRuntime>().control_pump = Some(task);
}

fn abandon_pages(cx: &mut App) {
    stores::chats(cx).update(cx, |s, _| s.abandon_group_requests());
    stores::timeline(cx).update(cx, |t, cx| t.abandon_pages(cx));
    stores::status(cx).update(cx, |st, cx| st.lose_status_page(cx));
}

/// Spawn the continuous pump for the active account event stream.
pub fn start_account_pump(mut events: Events, cx: &mut App) {
    abandon_pages(cx);
    let task = cx.spawn(async move |cx| {
        while let Some(msg) = events.recv().await {
            cx.update(|cx| handle_account_frame(msg, cx));
        }
    });
    cx.global_mut::<HooksRuntime>().account_pump = Some(task);
}

fn handle_control_frame(msg: FromDaemon, cx: &mut App) {
    match msg {
        FromDaemon::ShowWindow => super::attention::bring_forward(cx),
        FromDaemon::OpenChat { phone, text } => {
            super::attention::queue_link(oxidezap_core::SendIntent { phone, text }, cx)
        }
        FromDaemon::AccountRetired { account, successor } => {
            let switched =
                stores::session(cx).update(cx, |store, _| store.retire_account(account, successor));
            if switched {
                daemon_sync::switch_account(successor, cx);
            }
        }
        FromDaemon::Ended(_) => {
            stores::session(cx).update(cx, |store, _| store.set_control(None));
            cx.global_mut::<HooksRuntime>().control_pump = None;
        }
        _ => {}
    }
}

fn resume_roster_refresh(jid: &str, cx: &mut App) {
    if stores::chats(cx).update(cx, |s, _| s.take_roster_refresh(jid))
        && stores::chats(cx).read(cx).selected_jid() == Some(jid)
    {
        daemon_sync::refresh_group_roster(jid, cx);
    }
}

fn handle_account_frame(msg: FromDaemon, cx: &mut App) {
    match msg {
        FromDaemon::OpenChat { phone, text } => {
            super::attention::queue_link(oxidezap_core::SendIntent { phone, text }, cx)
        }
        FromDaemon::ShowWindow => super::attention::bring_forward(cx),
        FromDaemon::Calls(calls) => {
            let client = stores::session(cx).read(cx).client_arc();
            stores::calls(cx).update(cx, |store, cx| {
                daemon_sync::reconcile_dial(&store.calls, &calls, cx);
                store.adopt(*calls);
                if let Some(client) = client {
                    store.drain(client.call_frames());
                }
                cx.notify();
            });
            super::attention::read_visible(cx);
        }
        FromDaemon::CallFrames => {
            if let Some(client) = stores::session(cx).read(cx).client_arc() {
                stores::calls(cx).update(cx, |store, cx| {
                    if store.drain(client.call_frames()) {
                        cx.notify();
                    }
                });
            }
        }
        FromDaemon::Session(event) => dispatch_ui_event(*event, cx),
        FromDaemon::Account(account) => {
            stores::session(cx).update(cx, |store, cx| store.set_account(account, cx));
            daemon_sync::sync_account_avatar_if_needed(cx);
            daemon_sync::sync_unresolved_lids(cx);
            daemon_sync::sync_visible_chat_avatars(cx);
        }
        FromDaemon::Avatar { jid, key } => {
            stores::session(cx).update(cx, |store, cx| {
                if store.matches_account_jid(&jid) {
                    store.set_account_avatar_key((!key.is_empty()).then_some(key.clone()), cx);
                }
            });
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_avatar_ready(&jid, &key, cx);
            });
        }
        FromDaemon::AvatarFailed { jid, retryable } => {
            if retryable {
                stores::chats(cx).update(cx, |c, _| c.clear_avatar_request(&jid));
            }
        }
        FromDaemon::AvatarLoaded => {
            stores::session(cx).update(cx, |_, cx| cx.notify());
            stores::chats(cx).update(cx, |_, cx| cx.notify());
        }
        FromDaemon::ChatUpdated(summary) => {
            stores::chats(cx).update(cx, |c, cx| c.apply_chat_summary_updated(&summary, cx));
        }
        FromDaemon::PinnedMessages { chat_jid, pins } => {
            stores::chats(cx).update(cx, |c, cx| c.apply_pinned_messages(&chat_jid, pins, cx));
        }
        FromDaemon::PhonesResolved { mappings } => {
            stores::chats(cx).update(cx, |c, cx| c.apply_phones_resolved(mappings, cx));
            daemon_sync::sync_visible_chat_avatars(cx);
        }
        FromDaemon::Chats {
            chats,
            next,
            archived,
        } => {
            if archived {
                let has_chats = !chats.is_empty();
                let has_next = next.is_some();
                let archived_in_page = chats.iter().filter(|c| c.archived).count();
                log::info!(
                    "[archived] received page: items={} archived_flag={} has_next={has_next}",
                    chats.len(),
                    archived_in_page
                );
                for chat in chats.iter().filter(|c| c.archived) {
                    log::info!(
                        "[archived] row jid={} name={:?} standard={} has_msgs={} unread={} last_msg_time={:?}",
                        chat.jid,
                        chat.name,
                        stores::chats::is_standard_chat(chat),
                        stores::chats::has_messages(chat),
                        chat.unread_count,
                        chat.last_message_time
                    );
                }
                stores::chats(cx).update(cx, |c, cx| c.apply_archived_chats_page(chats, next, cx));
                let (visible_archived, archived_unread) = {
                    let c = stores::chats(cx);
                    let store = c.read(cx);
                    (
                        store.archived_chats().len(),
                        store.archived_unread_chats_count(),
                    )
                };
                log::info!(
                    "[archived] store now has archived_visible={visible_archived} archived_unread_chats={archived_unread}"
                );
                daemon_sync::sync_unresolved_lids(cx);
                daemon_sync::sync_visible_chat_avatars(cx);
                if has_chats && has_next {
                    daemon_sync::load_archived_chats(false, cx);
                }
                return;
            }
            let has_chats = !chats.is_empty();
            let should_page = has_chats && next.is_some();
            seed_status_from_chats(&chats, cx);
            stores::chats(cx).update(cx, |c, cx| c.apply_chats_page(chats, next, cx));
            super::attention::retry_link(cx);
            let total = stores::chats(cx).read(cx).total_count();
            stores::session(cx).update(cx, |store, cx| store.note_chat_count(total, has_chats, cx));
            daemon_sync::sync_unresolved_lids(cx);
            daemon_sync::sync_visible_chat_avatars(cx);
            daemon_sync::refresh_status_data(cx);
            if should_page {
                daemon_sync::load_more_chats(cx);
            } else {
                daemon_sync::load_archived_chats(false, cx);
                daemon_sync::load_synced_stickers(true, cx);
                super::message_sync::start_background_prefetch(cx);
            }
        }
        FromDaemon::Messages {
            jid,
            messages,
            next,
            generation,
        } => {
            if !stores::timeline(cx).update(cx, |t, _| t.accept_page(&jid, generation)) {
                return;
            }
            let is_status = jid == oxidezap_core::STATUS_BROADCAST_JID;
            let status_has_rows = !messages.is_empty();
            let oldest_ts = messages.iter().map(|m| m.timestamp).min();
            let senders: Vec<String> = messages
                .iter()
                .filter(|m| !m.is_from_me)
                .map(|m| m.sender.clone())
                .collect();
            let next_status_cursor = if is_status { next.clone() } else { None };
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_messages_page(jid, messages, next, cx);
            });
            if is_status {
                daemon_sync::sync_unresolved_lids(cx);
                let loaded_count = stores::timeline(cx)
                    .read(cx)
                    .messages_for(oxidezap_core::STATUS_BROADCAST_JID)
                    .len();
                let within_24h = oldest_ts.is_some_and(|t| {
                    (oxidezap_core::time::now_utc() - t) <= chrono::Duration::hours(24)
                });
                if status_has_rows
                    && within_24h
                    && loaded_count < 250
                    && let Some(cursor) = next_status_cursor
                    && let Some(client) = stores::session(cx).read(cx).client_arc()
                {
                    stores::status(cx).update(cx, |st, cx| st.mark_status_loaded(cx));
                    daemon_sync::request_messages(
                        &client,
                        oxidezap_core::STATUS_BROADCAST_JID.into(),
                        Some(cursor),
                        cx,
                    );
                } else if stores::status(cx).update(cx, |s, cx| s.finish_status_page(cx)) {
                    daemon_sync::reload_status_messages(cx);
                }
                crate::components::status_page::resume_chat_status(cx);
            }
            daemon_sync::sync_sender_avatars(senders, cx);
        }
        FromDaemon::StatusViewLost(ids) => {
            stores::status(cx).update(cx, |st, cx| st.revert_watched(&ids, cx));
        }
        FromDaemon::Members(roster) => {
            let jid = roster.jid.clone();
            stores::chats(cx).update(cx, |c, cx| c.apply_group_roster(roster, cx));
            resume_roster_refresh(&jid, cx);
        }
        FromDaemon::MembersLost { jid } => {
            stores::chats(cx).update(cx, |c, _| c.clear_roster_request(&jid));
            resume_roster_refresh(&jid, cx);
        }
        FromDaemon::PageLost {
            jid,
            archived,
            generation,
        } => match jid {
            Some(jid) => {
                let current = stores::timeline(cx).update(cx, |t, cx| {
                    if !t.accept_page(&jid, generation) {
                        return false;
                    }
                    t.finish_page_lost(&jid, cx);
                    true
                });
                if current
                    && jid == oxidezap_core::STATUS_BROADCAST_JID
                    && stores::status(cx).update(cx, |s, cx| s.lose_status_page(cx))
                {
                    daemon_sync::reload_status_messages(cx);
                }
            }
            None if archived => {
                log::warn!("[archived] page lost from daemon");
                stores::chats(cx).update(cx, |c, cx| c.finish_archived_load_lost(cx));
            }
            None => {
                stores::chats(cx).update(cx, |c, cx| c.finish_load_more_lost(cx));
            }
        },
        FromDaemon::AccountRetired { account, successor } => {
            let switched =
                stores::session(cx).update(cx, |store, _| store.retire_account(account, successor));
            if switched {
                daemon_sync::switch_account(successor, cx);
            }
        }
        FromDaemon::AccountUnavailable { available, .. } => {
            let reconciled =
                stores::session(cx).update(cx, |store, _| store.reconcile_accounts(&available));
            if let Some(successor) = reconciled {
                daemon_sync::switch_account(successor, cx);
            } else {
                cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
                stores::session(cx).update(cx, |store, cx| {
                    store.set_client(None);
                    store.set_app_state(
                        AppState::Refused {
                            reason: "account unavailable".into(),
                        },
                        cx,
                    );
                });
            }
        }
        FromDaemon::Ended(fault) => {
            daemon_sync::reset_phone_request(cx);
            cx.global_mut::<HooksRuntime>().link_lookup = None;
            stores::calls(cx).update(cx, |s, cx| {
                s.adopt(Default::default());
                cx.notify();
            });
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            abandon_pages(cx);
            let should_retry = fault.recovery != Recovery::Nothing;
            stores::session(cx).update(cx, |store, cx| {
                store.set_client(None);
                store.set_app_state(AppState::Error(fault), cx);
            });
            if should_retry {
                daemon_sync::schedule_retry(cx);
            }
        }
        _ => {}
    }
}

/// Dispatch a [`UiEvent`] into the appropriate pure store slice(s).
pub fn dispatch_ui_event(event: UiEvent, cx: &mut App) {
    let locked_out = matches!(
        stores::session(cx).read(cx).app_state(),
        AppState::LoggedOut { .. } | AppState::OfflineLoggedOut { .. }
    );
    if locked_out
        && matches!(
            event,
            UiEvent::InitComplete
                | UiEvent::Connected
                | UiEvent::PairSuccess
                | UiEvent::QrCode { .. }
                | UiEvent::PairCode { .. }
                | UiEvent::Disconnected(_)
        )
    {
        return;
    }

    match event {
        UiEvent::InitComplete
        | UiEvent::QrCode { .. }
        | UiEvent::PairCode { .. }
        | UiEvent::PairSuccess
        | UiEvent::Connected
        | UiEvent::LoggedOut(_)
        | UiEvent::Disconnected(_) => handle_lifecycle_event(event, cx),

        UiEvent::HistoryLoaded { .. }
        | UiEvent::MessageReceived { .. }
        | UiEvent::MessageIdAssigned { .. }
        | UiEvent::SendFailed { .. }
        | UiEvent::ReceiptReceived { .. }
        | UiEvent::ReactionReceived { .. }
        | UiEvent::ChatPinnedMessages { .. }
        | UiEvent::MessageStarred { .. }
        | UiEvent::MessageEdited { .. }
        | UiEvent::SystemNotice { .. }
        | UiEvent::ChatPresence { .. }
        | UiEvent::PresenceUpdated { .. }
        | UiEvent::MessageRevoked { .. }
        | UiEvent::EventResponsesUpdated { .. }
        | UiEvent::PollVotesUpdated { .. }
        | UiEvent::FavoritesUpdated { .. }
        | UiEvent::LabelsUpdated { .. }
        | UiEvent::ChatLabelsChanged { .. } => handle_messaging_event(event, cx),

        UiEvent::GroupMetadataChanged { chat_jid } => {
            daemon_sync::refresh_open_group(&chat_jid, cx)
        }
        UiEvent::OutgoingCallStarted { placeholder_id, .. } => {
            daemon_sync::complete_dial(&placeholder_id, Ok(()), cx)
        }
        UiEvent::OutgoingCallFailed {
            placeholder_id,
            recipient_jid,
            error,
        } => daemon_sync::dial_failed(placeholder_id.as_deref(), &recipient_jid, &error, cx),
        UiEvent::CallUnrecorded(id) | UiEvent::CallEnded(id) => {
            daemon_sync::complete_dial(&id, Err(crate::tr!(CallUnavailableNow)), cx)
        }
        UiEvent::AccountUpdated { name, jid, lid } => handle_account_event(name, jid, lid, cx),
        _ => {}
    }
}

fn handle_lifecycle_event(event: UiEvent, cx: &mut App) {
    match event {
        UiEvent::InitComplete => {
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            stores::session(cx).update(cx, |s, cx| s.set_app_state(AppState::Connecting, cx));
        }
        UiEvent::QrCode { code, timeout_secs } => {
            let cached = generate_qr_png(&code).map(|png| CachedQrCode {
                data: code,
                png_bytes: Arc::new(png),
            });
            stores::session(cx).update(cx, |s, cx| {
                let existing_pair = match s.app_state() {
                    AppState::WaitingForPairing { pair_code, .. } => pair_code.clone(),
                    _ => None,
                };
                s.set_app_state(
                    AppState::WaitingForPairing {
                        qr_code: cached.map(|val| {
                            Issued::new(val, timeout_secs, oxidezap_core::time::now_utc())
                        }),
                        pair_code: existing_pair,
                    },
                    cx,
                );
            });
            daemon_sync::ensure_pairing_tick(cx);
        }
        UiEvent::PairCode { code, timeout_secs } => {
            stores::session(cx).update(cx, |s, cx| {
                s.set_pair_code_requesting(false, cx);
                s.set_pair_code_error(None, cx);
                let existing_qr = match s.app_state() {
                    AppState::WaitingForPairing { qr_code, .. } => qr_code.clone(),
                    _ => None,
                };
                s.set_app_state(
                    AppState::WaitingForPairing {
                        qr_code: existing_qr,
                        pair_code: Some(Issued::new(
                            code,
                            timeout_secs,
                            oxidezap_core::time::now_utc(),
                        )),
                    },
                    cx,
                );
            });
            daemon_sync::ensure_pairing_tick(cx);
        }
        UiEvent::PairSuccess => {
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            stores::session(cx).update(cx, |s, cx| s.set_app_state(AppState::Syncing, cx));
        }
        UiEvent::Connected => {
            stores::timeline(cx).update(cx, |tl, cx| tl.retry_deferred_downloads(cx));
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            cx.global_mut::<HooksRuntime>().retry_task = None;
            stores::session(cx).update(cx, |s, cx| {
                s.set_retry_in(None, cx);
                s.set_app_state(AppState::Connected, cx);
            });
            if !cx.global::<HooksRuntime>().failed_links.is_empty() {
                super::attention::resume_links(cx);
            } else {
                super::attention::retry_link(cx);
            }
            daemon_sync::sync_account_avatar_if_needed(cx);
            daemon_sync::sync_unresolved_lids(cx);
            daemon_sync::sync_visible_chat_avatars(cx);
            daemon_sync::sync_status_data(cx);
            if let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned) {
                daemon_sync::refresh_open_group(&jid, cx);
            }
        }
        UiEvent::LoggedOut(message) => {
            daemon_sync::reset_phone_request(cx);
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            cx.global_mut::<HooksRuntime>().retry_task = None;
            stores::session(cx).update(cx, |s, cx| {
                s.set_retry_in(None, cx);
                s.set_app_state(AppState::LoggedOut { message }, cx);
            });
        }
        UiEvent::Disconnected(reason) => {
            daemon_sync::reset_phone_request(cx);
            cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
            stores::session(cx).update(cx, |s, cx| {
                s.set_app_state(AppState::Error(Fault::unreachable(reason)), cx);
            });
        }
        _ => {}
    }
}

fn seed_status_from_chats(chats: &[oxidezap_core::Chat], cx: &mut App) {
    if let Some(status_chat) = chats
        .iter()
        .find(|c| c.jid == oxidezap_core::STATUS_BROADCAST_JID && !c.messages.is_empty())
    {
        let senders: Vec<String> = status_chat
            .messages
            .iter()
            .filter(|m| !m.is_from_me)
            .map(|m| m.sender.clone())
            .collect();
        stores::timeline(cx).update(cx, |t, cx| {
            t.apply_messages_page(
                oxidezap_core::STATUS_BROADCAST_JID.into(),
                status_chat.messages.clone(),
                None,
                cx,
            );
        });
        stores::status(cx).update(cx, |st, cx| st.mark_status_loaded(cx));
        daemon_sync::sync_sender_avatars(senders, cx);
    }
}

fn handle_messaging_event(event: UiEvent, cx: &mut App) {
    match event {
        UiEvent::HistoryLoaded {
            chats,
            complete,
            next,
        } => {
            let has_chats = !chats.is_empty();
            let should_page = !complete && has_chats && next.is_some();
            seed_status_from_chats(&chats, cx);
            // Rows already on screen take the reload's state too: a
            // scheduled post that failed in the store must stop reading
            // "Scheduled for" in the open conversation.
            stores::timeline(cx).update(cx, |t, cx| t.apply_history_refresh(&chats, cx));
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_history_loaded(chats, complete, next, cx);
            });
            super::attention::retry_link(cx);
            let total = stores::chats(cx).read(cx).total_count();
            stores::session(cx).update(cx, |s, cx| s.note_chat_count(total, has_chats, cx));
            daemon_sync::sync_unresolved_lids(cx);
            daemon_sync::sync_visible_chat_avatars(cx);
            daemon_sync::refresh_status_data(cx);
            if should_page {
                daemon_sync::load_more_chats(cx);
            } else {
                daemon_sync::load_archived_chats(false, cx);
                daemon_sync::load_synced_stickers(true, cx);
                super::message_sync::start_background_prefetch(cx);
            }
        }
        UiEvent::MessageReceived {
            chat_jid,
            message,
            chat_name,
            notification_allowed,
            notification_title,
            notification_archived,
            chat_muted_until_ms,
            sender_name,
        } => {
            if chat_jid == oxidezap_core::STATUS_BROADCAST_JID {
                let sender = message.sender.clone();
                let is_from_me = message.is_from_me;
                stores::timeline(cx).update(cx, |t, cx| {
                    t.apply_message_received(chat_jid.clone(), *message, cx);
                });
                stores::status(cx).update(cx, |st, cx| st.mark_status_loaded(cx));
                if !is_from_me {
                    daemon_sync::sync_sender_avatars(vec![sender], cx);
                }
                daemon_sync::sync_unresolved_lids(cx);
                return;
            }
            let mut message = message;
            if sender_name.is_some() {
                message.sender_name = sender_name;
            }
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_message_received(&chat_jid, &message, chat_name.as_deref(), false, cx);
                if let Some(archived) = notification_archived {
                    c.apply_alert_policy(&chat_jid, archived, chat_muted_until_ms);
                }
            });
            super::attention::notify(
                &chat_jid,
                &message,
                notification_allowed,
                notification_title,
                cx,
            );
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_message_received(chat_jid.clone(), *message, cx);
            });
        }
        UiEvent::MessageIdAssigned {
            chat_jid,
            local_id,
            message_id,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.rename_message_id(&chat_jid, &local_id, &message_id, cx);
            });
        }
        UiEvent::SendFailed {
            chat_jid,
            message_id,
            ..
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.mark_send_failed(&chat_jid, &message_id, cx);
            });
        }
        UiEvent::ReceiptReceived {
            chat_jid,
            message_ids,
            receipt_type,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_receipt(&chat_jid, &message_ids, &receipt_type, cx);
            });
        }
        UiEvent::ReactionReceived {
            chat_jid,
            message_id,
            sender,
            emoji,
            target_author,
            target_author_alt,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_reaction_received(
                    &chat_jid,
                    &message_id,
                    (target_author.as_deref(), target_author_alt.as_deref()),
                    &sender,
                    &emoji,
                    cx,
                );
            });
        }
        UiEvent::ChatPinnedMessages { chat_jid, pins } => {
            stores::chats(cx).update(cx, |c, cx| c.apply_pinned_messages(&chat_jid, pins, cx));
        }
        UiEvent::MessageStarred {
            chat_jid,
            message_id,
            starred,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_message_starred(&chat_jid, &message_id, starred, cx);
            });
        }
        UiEvent::MessageEdited {
            chat_jid,
            message_id,
            new_content,
            ..
        } => {
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_message_edited(&chat_jid, &message_id, &new_content, cx);
            });
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_message_edited(&chat_jid, &message_id, new_content, cx);
            });
        }
        UiEvent::SystemNotice {
            chat_jid,
            notice_id,
            at,
            notice,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_system_notice(&chat_jid, &notice_id, at, notice, cx);
            });
        }
        UiEvent::ChatPresence {
            chat_jid,
            composing,
            ..
        } => {
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_presence(chat_jid, composing, cx);
            });
        }
        UiEvent::PresenceUpdated { jid, availability } => {
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_availability(jid, availability, cx);
            });
        }
        UiEvent::MessageRevoked {
            author,
            chat_jid,
            message_id,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_message_revoked(&chat_jid, &message_id, Some(&author), cx)
            });
            stores::chats(cx).update(cx, |t, cx| {
                t.apply_message_revoked(&chat_jid, &message_id, &author, cx)
            });
        }
        UiEvent::EventResponsesUpdated {
            chat_jid,
            event_id,
            rsvps,
            my_rsvp,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_event_responses(&chat_jid, &event_id, rsvps, my_rsvp, cx)
            });
        }
        UiEvent::PollVotesUpdated {
            chat_jid,
            poll_id,
            option_votes,
            my_votes,
            my_voted,
        } => {
            stores::timeline(cx).update(cx, |t, cx| {
                t.apply_poll_votes_updated(
                    &chat_jid,
                    &poll_id,
                    option_votes,
                    my_votes,
                    my_voted,
                    cx,
                );
            });
        }
        UiEvent::FavoritesUpdated { jids } => {
            stores::chats(cx).update(cx, |c, cx| c.apply_favorites_updated(jids, cx));
        }
        UiEvent::LabelsUpdated { labels } => {
            stores::chats(cx).update(cx, |c, cx| c.apply_labels_updated(labels, cx));
        }
        UiEvent::ChatLabelsChanged {
            chat_jid,
            label_ids,
        } => {
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_chat_labels_changed(&chat_jid, label_ids, cx);
            });
        }
        UiEvent::AvatarReady { jid, key } => {
            stores::session(cx).update(cx, |store, cx| {
                if store.matches_account_jid(&jid) {
                    store.set_account_avatar_key((!key.is_empty()).then_some(key.clone()), cx);
                }
            });
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_avatar_ready(&jid, &key, cx);
            });
        }
        _ => {}
    }
}

fn handle_account_event(
    name: Option<String>,
    jid: Option<String>,
    lid: Option<String>,
    cx: &mut App,
) {
    stores::session(cx).update(cx, |s, cx| {
        s.set_account(Some(AccountIdentity { name, jid, lid }), cx);
    });
    daemon_sync::sync_account_avatar_if_needed(cx);
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::fixtures;

    #[cfg(unix)]
    #[gpui::test]
    fn snapshots_during_status_paging_request_one_fresh_head(cx: &mut gpui::TestAppContext) {
        use oxidezap_ipc::{ClientRequest, PageCursor, Request};
        use std::io::{BufRead as _, BufReader};
        let path = std::env::temp_dir().join(format!("oxi-feed-{}.sock", std::process::id()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let endpoint = oxidezap_ipc::Endpoint::connect_at(&path).unwrap();
        let (peer, _) = listener.accept().unwrap();
        std::fs::remove_file(path).unwrap();
        peer.set_nonblocking(true).unwrap();
        let (_, writer) = endpoint.split().unwrap();
        let client = crate::session::Session::with_test_writer(writer);
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            stores::session(cx).update(cx, |s, _| s.set_client(Some(client.into())));
            let jid = oxidezap_core::STATUS_BROADCAST_JID;
            let status = stores::status(cx);
            let tl = stores::timeline(cx);
            let generation = tl.update(cx, |t, _| t.request_page(jid));
            status.update(cx, |s, cx| {
                s.mark_status_requested(Some(PageCursor::new("older")), cx)
            });
            daemon_sync::refresh_status_data(cx);
            daemon_sync::refresh_status_data(cx);
            let mut older = fixtures::message("older", fixtures::PEER, "older");
            older.timestamp = oxidezap_core::time::now_utc();
            handle_account_frame(
                FromDaemon::Messages {
                    jid: jid.into(),
                    generation,
                    messages: vec![older],
                    next: None,
                },
                cx,
            );
            assert_eq!(tl.read(cx).messages_for(jid).len(), 1);
            assert!(status.read(cx).loading_page());
            let mut reader = BufReader::new(peer);
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let req: Request = serde_json::from_str(&line).unwrap();
            let ClientRequest::LoadMessages(page) = req.request else {
                panic!("expected a status refresh");
            };
            assert_eq!(page.jid, jid);
            assert_eq!(page.before, None);
            assert_eq!(
                reader.read_line(&mut line).unwrap_err().kind(),
                std::io::ErrorKind::WouldBlock
            );
        });
    }

    #[gpui::test]
    fn only_the_current_status_page_loss_enables_retry(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let jid = oxidezap_core::STATUS_BROADCAST_JID;
            let tl = stores::timeline(cx);
            let status = stores::status(cx);
            let lost = |generation| FromDaemon::PageLost {
                jid: Some(jid.into()),
                archived: false,
                generation,
            };
            let stale = tl.update(cx, |t, _| t.request_page(jid));
            let current = tl.update(cx, |t, _| t.request_page(jid));
            status.update(cx, |s, cx| s.mark_status_requested(None, cx));
            handle_account_frame(lost(stale), cx);
            assert!(status.read(cx).status_requested());
            handle_account_frame(lost(current), cx);
            assert!(!status.read(cx).status_requested());
            assert_eq!(status.read(cx).failed_page(), Some(None));
            let retry = tl.update(cx, |t, _| t.request_page(jid));
            status.update(cx, |s, cx| s.mark_status_requested(None, cx));
            handle_account_frame(lost(current), cx);
            assert!(status.read(cx).loading_page());
            handle_account_frame(
                FromDaemon::Messages {
                    jid: jid.into(),
                    generation: retry,
                    messages: vec![],
                    next: None,
                },
                cx,
            );
            assert!(status.read(cx).status_loaded());
            assert!(status.read(cx).failed_page().is_none());
            let before = oxidezap_ipc::PageCursor::new("status-before");
            status.update(cx, |s, cx| {
                s.mark_status_requested(Some(before.clone()), cx)
            });
            abandon_pages(cx);
            assert_eq!(status.read(cx).failed_page(), Some(Some(&before)));
        });
    }

    #[gpui::test]
    fn a_replaced_connection_releases_pending_pages_and_rejects_the_old_reply(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let tl = stores::timeline(cx);
            let jid = fixtures::PEER;
            tl.update(cx, |t, cx| {
                t.open_chat(jid.into(), cx);
                let old = t.request_page(jid);
                t.abandon_pages(cx);
                assert!(!t.is_loading(jid));
                assert!(!t.accept_page(jid, old));
            });
        });
    }

    #[gpui::test]
    fn offline_history_retry_does_not_consume_the_cursor(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let tl = stores::timeline(cx);
            let jid = fixtures::PEER;
            let cursor = oxidezap_ipc::PageCursor::new("older");
            tl.update(cx, |s, cx| {
                s.apply_messages_page(
                    jid.into(),
                    vec![fixtures::message("one", jid, "one")],
                    Some(cursor.clone()),
                    cx,
                )
            });
            daemon_sync::load_older_messages(jid.into(), cx);
            assert!(!tl.read(cx).is_loading(jid));
            let generation = tl.update(cx, |s, cx| {
                assert_eq!(s.begin_load_older(jid, cx), Some(cursor.clone()));
                s.request_page(jid)
            });
            handle_account_frame(
                FromDaemon::PageLost {
                    jid: Some(jid.into()),
                    archived: false,
                    generation,
                },
                cx,
            );
            assert_eq!(
                tl.update(cx, |s, cx| s.begin_load_older(jid, cx)),
                Some(cursor)
            );
        });
    }

    #[gpui::test]
    fn stale_pages_and_failures_cannot_replace_a_reopened_chat(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let tl = stores::timeline(cx);
            let jid = fixtures::PEER;
            let old = tl.update(cx, |t, _| t.request_page(jid));
            let new = tl.update(cx, |t, cx| {
                let token = t.begin_removal(jid).unwrap();
                t.finish_removal(
                    jid,
                    token,
                    Some(stores::timeline::HistoryRemoval::Delete),
                    cx,
                );
                t.open_chat(jid.into(), cx);
                t.request_page(jid)
            });
            handle_account_frame(
                FromDaemon::PageLost {
                    jid: Some(jid.into()),
                    archived: false,
                    generation: old,
                },
                cx,
            );
            assert!(tl.read(cx).is_loading(jid));
            for (generation, id) in [(old, "stale"), (new, "new")] {
                handle_account_frame(
                    FromDaemon::Messages {
                        jid: jid.into(),
                        generation,
                        next: None,
                        messages: vec![fixtures::message(id, jid, "text")],
                    },
                    cx,
                );
            }
            let rows = tl.read(cx).messages_for(jid);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].id, "new");
            assert!(!tl.read(cx).is_loading(jid));
        });
    }

    #[gpui::test]
    fn group_revoke_preserves_the_other_authors_with_the_same_id(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let jid = fixtures::GROUP;
            let rows = vec![
                fixtures::outgoing("same", "mine"),
                fixtures::message("same", "234@lid", "first"),
                fixtures::message("same", "567:4@s.whatsapp.net", "target"),
            ];
            let timeline = stores::timeline(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat_with(jid, 2, rows.clone())], cx);
                c.apply_message_received(
                    jid,
                    &fixtures::message("same", "345@lid", "new tail"),
                    None,
                    false,
                    cx,
                );
            });
            timeline.update(cx, |s, cx| s.set_test_messages(jid, rows, cx));
            dispatch_ui_event(
                UiEvent::MessageRevoked {
                    chat_jid: jid.into(),
                    message_id: "same".into(),
                    author: oxidezap_core::RevokeAuthor::Participant {
                        jid: "678@lid".into(),
                        alternate: Some("567@s.whatsapp.net".into()),
                    },
                },
                cx,
            );
            let rows = timeline.read(cx).messages_for(jid);
            assert!(!rows[0].revoked && !rows[1].revoked && rows[2].revoked);
            let chat = chats.read(cx).chat_by_jid(jid).unwrap();
            assert_eq!(chat.last_message.as_deref(), Some("new tail"));
            assert!(
                !chat.messages[0].revoked && !chat.messages[1].revoked && chat.messages[2].revoked
            );
        });
    }

    #[gpui::test]
    fn rsvp_hooks_preserve_the_event_and_stop_at_revoke(cx: &mut gpui::TestAppContext) {
        use oxidezap_core::{EventContent, EventRsvpEntry, EventRsvpStatus as Answer};
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let timeline = stores::timeline(cx);
            let mut row = fixtures::message("ev", fixtures::PEER, "Dinner");
            row.event = Some(EventContent {
                name: "Dinner".into(),
                location_name: Some("Park".into()),
                rsvps: vec![],
                my_rsvp: None,
                start_time: None,
                end_time: None,
                join_link: None,
                description: None,
                is_canceled: false,
                extra_guests_allowed: false,
            });
            timeline.update(cx, |s, cx| {
                s.apply_message_received(fixtures::PEER.into(), row.clone(), cx)
            });
            let response = UiEvent::EventResponsesUpdated {
                chat_jid: fixtures::PEER.into(),
                event_id: "ev".into(),
                my_rsvp: Some(Answer::Going),
                rsvps: vec![EventRsvpEntry {
                    responder_jid: "1@lid".into(),
                    status: Answer::Going,
                    extra_guests: 0,
                    timestamp_ms: 12345,
                }],
            };
            dispatch_ui_event(response.clone(), cx);
            timeline.update(cx, |s, cx| {
                s.apply_message_received(fixtures::PEER.into(), row, cx)
            });
            let rows = timeline.read(cx).messages_for(fixtures::PEER);
            let event = rows[0].event.as_ref().unwrap();
            assert_eq!(event.location_name.as_deref(), Some("Park"));
            assert_eq!(event.rsvps.len(), 1);
            assert_eq!(event.my_rsvp, Some(Answer::Going));
            dispatch_ui_event(
                UiEvent::MessageRevoked {
                    chat_jid: fixtures::PEER.into(),
                    message_id: "ev".into(),
                    author: oxidezap_core::RevokeAuthor::DirectPeer,
                },
                cx,
            );
            dispatch_ui_event(response, cx);
            let rows = timeline.read(cx).messages_for(fixtures::PEER);
            assert!(rows[0].revoked && rows[0].event.is_none());
        });
    }

    #[gpui::test]
    fn dispatch_ui_event_routes_lifecycle_and_messaging_events(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
        });

        cx.update(|cx| {
            dispatch_ui_event(UiEvent::InitComplete, cx);
            assert_eq!(
                *stores::session(cx).read(cx).app_state(),
                AppState::Connecting
            );

            dispatch_ui_event(
                UiEvent::QrCode {
                    code: "2@qr-hook".into(),
                    timeout_secs: 60,
                },
                cx,
            );
            dispatch_ui_event(
                UiEvent::PairCode {
                    code: "ABCD1234".into(),
                    timeout_secs: 120,
                },
                cx,
            );
            assert!(matches!(
                stores::session(cx).read(cx).app_state(),
                AppState::WaitingForPairing {
                    qr_code: Some(_),
                    pair_code: Some(_),
                }
            ));

            dispatch_ui_event(UiEvent::PairSuccess, cx);
            dispatch_ui_event(UiEvent::Connected, cx);
            assert_eq!(
                *stores::session(cx).read(cx).app_state(),
                AppState::Connected
            );

            let mut chat = fixtures::chat(fixtures::PEER, 1);
            chat.name = "Alice".into();
            chat.last_message = Some("hello".into());
            dispatch_ui_event(
                UiEvent::HistoryLoaded {
                    chats: vec![chat],
                    complete: true,
                    next: None,
                },
                cx,
            );
            assert_eq!(stores::chats(cx).read(cx).total_count(), 1);
            assert_eq!(stores::session(cx).read(cx).chat_count(), 1);

            dispatch_ui_event(
                UiEvent::MessageReceived {
                    chat_jid: fixtures::PEER.into(),
                    message: Box::new(fixtures::message("M1", fixtures::PEER, "hello")),
                    sender_name: None,
                    chat_name: Some("Alice".into()),
                    notification_allowed: false,
                    notification_title: None,
                    notification_archived: None,
                    chat_muted_until_ms: None,
                },
                cx,
            );
            assert_eq!(
                stores::timeline(cx)
                    .read(cx)
                    .messages_for(fixtures::PEER)
                    .len(),
                1
            );

            dispatch_ui_event(UiEvent::LoggedOut("bye".into()), cx);
            assert!(matches!(
                stores::session(cx).read(cx).app_state(),
                AppState::LoggedOut { .. }
            ));
        });
    }

    #[gpui::test]
    fn history_loaded_seeds_status_broadcast_into_timeline_and_feed(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
        });

        cx.update(|cx| {
            let mut status_chat =
                oxidezap_core::Chat::new(oxidezap_core::STATUS_BROADCAST_JID.into());
            status_chat.is_status = true;
            let mut msg = fixtures::message("ST1", oxidezap_core::STATUS_BROADCAST_JID, "hello");
            msg.sender = fixtures::PEER.into();
            msg.timestamp = oxidezap_core::time::now_utc();
            status_chat.messages.push(msg);

            dispatch_ui_event(
                UiEvent::HistoryLoaded {
                    chats: vec![status_chat],
                    complete: true,
                    next: None,
                },
                cx,
            );

            let msgs = stores::timeline(cx)
                .read(cx)
                .messages_for(oxidezap_core::STATUS_BROADCAST_JID);
            assert_eq!(msgs.len(), 1);
            assert!(stores::status(cx).read(cx).status_loaded());
            let feed = stores::status(cx).read(cx).build_feed(
                &msgs,
                stores::chats(cx).read(cx),
                None,
                None,
                oxidezap_core::time::now_utc(),
            );
            assert_eq!(feed.authors().len(), 1);
        });
    }
}

#[cfg(test)]
mod avatar_status_tests {
    use super::*;
    use crate::components::status_page::open_chat_status;
    use oxidezap_core::{STATUS_BROADCAST_JID as FEED, fixtures};

    #[gpui::test]
    fn pending_avatar_is_scoped_to_the_current_page_and_account(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            stores::status(cx).update(cx, |s, cx| s.mark_status_requested(None, cx));
            open_chat_status(fixtures::PEER, cx);
            assert!(stores::status(cx).read(cx).pending_avatar.is_some());
            stores::nav(cx).update(cx, |n, cx| n.open_page(stores::NavPage::Calls, cx));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(stores::status(cx).read(cx).pending_avatar.is_none());
            stores::nav(cx).update(cx, |n, cx| n.open_page(stores::NavPage::Chats, cx));
        });
        cx.run_until_parked();
        cx.update(|cx| {
            open_chat_status(fixtures::PEER, cx);
            let status = stores::status(cx);
            assert!(status.read(cx).pending_avatar.is_some());
            status.update(cx, |s, cx| s.clear(cx));
            assert!(status.read(cx).pending_avatar.is_none());
        });
    }

    #[gpui::test]
    fn a_count_only_avatar_opens_after_the_matching_page_and_does_not_steal_later_navigation(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let mut row = fixtures::chat(fixtures::PEER_LID, 0);
            row.status_count = 1;
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![row], cx);
                c.apply_phones_resolved(
                    vec![(fixtures::PEER_LID.into(), fixtures::PEER.into())],
                    cx,
                );
            });
            let status = stores::status(cx);
            let timeline = stores::timeline(cx);
            let generation = timeline.update(cx, |t, _| t.request_page(FEED));
            status.update(cx, |s, cx| s.mark_status_requested(None, cx));
            open_chat_status(fixtures::PEER_LID, cx);
            assert!(status.read(cx).viewer().is_none());
            let mut slide = fixtures::message("slide", fixtures::PEER, "hello");
            slide.timestamp = oxidezap_core::time::now_utc();
            handle_account_frame(
                FromDaemon::Messages {
                    jid: FEED.into(),
                    messages: vec![slide],
                    next: None,
                    generation,
                },
                cx,
            );
            let viewer = status.read(cx).viewer().unwrap();
            assert_eq!(viewer.message_id, "slide");
            assert_eq!(viewer.author_jid, fixtures::PEER);
            assert!(status.read(cx).is_watched("slide"));
            status.update(cx, |s, cx| s.close_viewer(cx));
            stores::nav(cx).update(cx, |n, cx| n.set_viewer_open(true, cx));
            open_chat_status(fixtures::PEER_LID, cx);
            assert!(status.read(cx).viewer().is_none());
            stores::nav(cx).update(cx, |n, cx| n.set_viewer_open(false, cx));
            open_chat_status(fixtures::PEER_LID, cx);
            assert_eq!(status.read(cx).viewer().unwrap().message_id, "slide");
        });
    }
}
