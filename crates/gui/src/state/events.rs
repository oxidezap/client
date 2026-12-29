//! Translation of `UiEvent`s from the session into view state.

use super::*;

/// The QR code as PNG bytes, built once each time the code rotates.
pub fn generate_qr_png(data: &str) -> Option<Vec<u8>> {
    use image::ImageEncoder;
    use qrcode::QrCode;

    let code = match QrCode::new(data.as_bytes()) {
        Ok(code) => code,
        Err(e) => {
            log::warn!("the server's pairing payload would not fit in a QR code: {e}");
            return None;
        }
    };
    let image = code.render::<image::Luma<u8>>().build();

    let mut png_bytes = Vec::new();
    let encoder = image::codecs::png::PngEncoder::new(&mut png_bytes);
    if let Err(e) = encoder.write_image(
        image.as_raw(),
        image.width(),
        image.height(),
        image::ExtendedColorType::L8,
    ) {
        log::warn!("could not encode the QR code: {e}");
        return None;
    }

    Some(png_bytes)
}

impl WhatsAppApp {
    /// Handle a single UI event.
    pub(super) fn handle_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        if matches!(
            self.app_state,
            AppState::LoggedOut { .. } | AppState::OfflineLoggedOut { .. }
        ) && matches!(
            event,
            UiEvent::InitComplete
                | UiEvent::Connected
                | UiEvent::PairSuccess
                | UiEvent::QrCode { .. }
                | UiEvent::PairCode { .. }
                | UiEvent::Disconnected(_)
                | UiEvent::IncomingCall(_)
                | UiEvent::OutgoingCallStarted { .. }
                | UiEvent::CallAccepted(_)
                | UiEvent::CallAnswered { .. }
        ) {
            return;
        }
        match event {
            UiEvent::InitComplete => {
                self.app_state = AppState::Connecting;
                self.ensure_heartbeat(cx);
                cx.notify();
            }
            UiEvent::HistoryLoaded {
                chats,
                complete,
                next,
            } => {
                debug!(
                    "Loaded {} chats from durable history (complete: {complete})",
                    chats.len()
                );
                self.chat_list_hydrated = true;
                let reloaded: Vec<String> = chats.iter().map(|c| c.jid.clone()).collect();
                self.expire_shared_pages(&reloaded, cx);
                self.reopen_finished_pages(&reloaded, cx);
                self.note_chat_list_end(complete, next, cx);
                if complete {
                    let loaded: std::collections::HashSet<&str> =
                        chats.iter().map(|c| c.jid.as_str()).collect();
                    let visible = self.visible_chat.clone();
                    let mut departed = std::collections::HashSet::new();
                    let mut dropped: Vec<String> = Vec::new();
                    let mut cache = self.message_list_cache.borrow_mut();
                    self.chats.retain(|c| {
                        match survives_complete_load(c, &loaded, visible.as_deref()) {
                            Survival::Keep => true,
                            Survival::Defer => {
                                departed.insert(c.jid.clone());
                                true
                            }
                            Survival::Drop => {
                                cache.remove(&c.jid);
                                dropped.push(c.jid.clone());
                                false
                            }
                        }
                    });
                    drop(cache);
                    self.expire_shared_pages(&dropped, cx);
                    self.forget_chat_paging(&dropped, cx);
                    departed.extend(
                        self.departed_chats
                            .iter()
                            .filter(|jid| {
                                self.chats
                                    .iter()
                                    .any(|chat| chat.jid.as_str() == jid.as_str() && chat.archived)
                            })
                            .cloned(),
                    );
                    self.departed_chats = departed;
                }
                let agreed: std::collections::HashSet<String> = chats
                    .iter()
                    .filter(|chat| chat.is_status)
                    .flat_map(|chat| chat.messages.iter())
                    .filter(|message| message.is_read)
                    .map(|message| message.id.clone())
                    .collect();
                self.install_chats(chats, &agreed, cx);
                self.demand_self_avatar();
                if self.chats.iter().any(|chat| chat.is_status) {
                    self.ensure_timeline_page(oxidezap_core::STATUS_BROADCAST_JID, cx);
                }
                cx.notify();
            }
            UiEvent::AvatarsResolved { resolutions } => {
                for resolution in resolutions {
                    if let oxidezap_core::AvatarOutcome::Found { picture_id, .. } =
                        resolution.outcome
                        && let Some(chat) = self.find_chat_mut(&resolution.jid)
                    {
                        chat.resolve_avatar(Some(picture_id));
                    }
                }
            }
            UiEvent::AvatarReady { jid, key } => {
                let is_own = self.is_own_number(&jid);
                self.avatar_manager.on_avatar_ready(&jid, &key);
                let mut changed = false;
                if key.is_empty() {
                    changed |= self.sender_avatars.remove(&jid).is_some();
                } else if self.sender_avatars.get(&jid).map(String::as_str) != Some(key.as_str()) {
                    self.sender_avatars.insert(jid.clone(), key.clone());
                    changed = true;
                }
                if is_own && self.self_avatar_key.as_deref() != Some(key.as_str()) {
                    self.self_avatar_key = (!key.is_empty()).then(|| key.clone());
                    changed = true;
                }
                if is_own {
                    let own_indices: Vec<usize> = self
                        .chats
                        .iter()
                        .enumerate()
                        .filter(|(_, c)| self.is_own_number(&c.jid))
                        .map(|(i, _)| i)
                        .collect();
                    for i in own_indices {
                        std::sync::Arc::make_mut(&mut self.chats[i]).ready_avatar(key.clone());
                        changed = true;
                    }
                } else if let Some(chat) = self.find_chat_mut(&jid) {
                    chat.ready_avatar(key);
                    changed = true;
                }
                if changed {
                    self.invalidate_chat_cache();
                    cx.notify();
                }
            }
            UiEvent::AvatarFailed { jid, retryable } => {
                let until = self.avatar_manager.on_avatar_failed(&jid, retryable);
                self.last_avatar_window_fingerprint = None;
                if retryable {
                    let duration = until.saturating_duration_since(wacore::time::Instant::now());
                    let entity = cx.entity().downgrade();
                    cx.spawn(async move |_, cx| {
                        crate::platform::sleep(duration).await;
                        let _ = entity.update(cx, |app, cx| {
                            app.avatar_manager.bump_demand_epoch();
                            app.last_avatar_window_fingerprint = None;
                            cx.notify();
                        });
                    })
                    .detach();
                }
            }
            UiEvent::QrCode { code, timeout_secs } => {
                let pair_code = match &self.app_state {
                    AppState::WaitingForPairing { pair_code, .. } => pair_code.clone(),
                    _ => None,
                };
                let previous = match &self.app_state {
                    AppState::WaitingForPairing { qr_code, .. } => qr_code.clone(),
                    _ => None,
                };
                let cached_qr = generate_qr_png(&code)
                    .map(|png_bytes| CachedQrCode {
                        data: code,
                        png_bytes: Arc::new(png_bytes),
                    })
                    .map(|qr| Issued::new(qr, timeout_secs, oxidezap_core::time::now_utc()))
                    .or(previous);
                self.app_state = AppState::WaitingForPairing {
                    qr_code: cached_qr,
                    pair_code,
                };
                self.ensure_heartbeat(cx);
                cx.notify();
            }
            UiEvent::PairCode { code, timeout_secs } => {
                let qr_code = match &self.app_state {
                    AppState::WaitingForPairing { qr_code, .. } => qr_code.clone(),
                    _ => None,
                };
                self.app_state = AppState::WaitingForPairing {
                    qr_code,
                    pair_code: Some(Issued::new(
                        code,
                        timeout_secs,
                        oxidezap_core::time::now_utc(),
                    )),
                };
                self.ensure_heartbeat(cx);
                cx.notify();
            }
            UiEvent::PairSuccess => {
                self.app_state = AppState::Syncing;
                cx.notify();
            }
            UiEvent::Connected => {
                self.recovery.update(cx, |recovering, _| recovering.stop());
                self.app_state = AppState::Connected;
                self.forget_sender_phone_requests();
                self.retry_failed_channel_pages(cx);
                self.avatar_manager.reset_connection();
                self.last_avatar_window_fingerprint = None;
                self.demand_self_avatar();
                cx.notify();
            }
            UiEvent::LoggedOut(message) => {
                if matches!(&self.app_state, AppState::OfflineLoggedOut { .. }) {
                    return;
                }
                self.recovery.update(cx, |recovering, _| recovering.stop());
                self.leave_connected_view(None, cx);
                self.invalidate_document_downloads();
                self.app_state = AppState::LoggedOut { message };
                cx.notify();
            }
            UiEvent::Disconnected(reason) => {
                warn!("WhatsApp disconnected: {reason}");
                self.leave_connected_view(None, cx);
                self.recovery.update(cx, |recovering, _| recovering.stop());
                self.app_state = AppState::Offline;
                self.forget_sender_phone_requests();
                let mut calls = self.calls.read(cx).state().clone();
                calls.end_all();
                self.adopt_calls(calls, cx);
                cx.notify();
            }
            UiEvent::Error(msg) | UiEvent::SessionResyncRequired(msg) => {
                self.connection_ended(oxidezap_core::Fault::unreachable(msg), cx);
            }
            UiEvent::MessageReceived {
                chat_jid,
                message,
                sender_name,
                chat_name,
                notification_allowed,
                notification_title,
                notification_archived,
                chat_muted_until_ms,
            } => {
                self.handle_message_received(
                    chat_jid,
                    *message,
                    sender_name,
                    IncomingMessageMetadata::new(
                        notification_allowed,
                        notification_title,
                        notification_archived,
                        chat_name,
                    )
                    .with_mute(chat_muted_until_ms),
                    cx,
                );
                self.ensure_status_tick(cx);
                cx.notify();
            }
            UiEvent::MessageIdAssigned {
                chat_jid,
                local_id,
                message_id,
            } => {
                if let Some(chat) = self.find_chat_mut(&chat_jid) {
                    chat.rename_message(&local_id, &message_id);
                }
                self.invalidate_message_cache(&chat_jid, cx);
                self.invalidate_chat_cache();
                cx.notify();
            }
            UiEvent::SendFailed {
                chat_jid,
                message_id,
                reason,
            } => {
                warn!(
                    "Send failed for {} in {}: {}",
                    message_id,
                    observe_str(&chat_jid),
                    reason
                );
                if let Some(chat) = self.find_chat_mut(&chat_jid)
                    && chat.mark_send_failed(&message_id)
                {
                    self.invalidate_message_cache(&chat_jid, cx);
                    self.invalidate_chat_cache();
                    cx.notify();
                }
                self.notify_user(reason, notices::Tone::Problem, cx);
            }
            UiEvent::ChatPresence {
                chat_jid,
                sender_jid,
                sender_name,
                composing,
            } => {
                self.handle_chat_presence(chat_jid, sender_jid, sender_name, composing, cx);
            }
            UiEvent::AccountUpdated { name, jid, lid } => {
                if (self.account_jid != jid || self.account_lid != lid)
                    && let Some(window) = self.modal_window
                {
                    let _ = window.update(cx, |_, window, cx| {
                        super::clear_window_message_selection(window, cx);
                    });
                }
                if self.account_name != name || self.account_jid != jid || self.account_lid != lid {
                    if self.account_jid != jid || self.account_lid != lid {
                        self.self_avatar_key = None;
                    }
                    self.account_name = name;
                    self.account_jid = jid;
                    self.account_lid = lid;
                    self.demand_self_avatar();
                    self.invalidate_chat_cache();
                    cx.notify();
                }
            }
            UiEvent::SystemNotice {
                chat_jid,
                notice_id,
                at,
                notice,
            } => {
                self.handle_system_notice(chat_jid, notice_id, at, notice, cx);
            }
            UiEvent::PresenceUpdated { jid, availability } => {
                self.presence.set_availability(jid, availability);
                cx.notify();
            }
            UiEvent::ReceiptReceived {
                chat_jid,
                message_ids,
                receipt_type,
            } => {
                self.handle_receipt_received(chat_jid, message_ids, receipt_type, cx);
                cx.notify();
            }
            UiEvent::ReactionReceived {
                target_author,
                target_author_alt,
                chat_jid,
                message_id,
                sender,
                emoji,
            } => {
                self.handle_reaction_received(
                    chat_jid,
                    message_id,
                    (target_author.as_deref(), target_author_alt.as_deref()),
                    sender,
                    emoji,
                    cx,
                );
                cx.notify();
            }
            UiEvent::IncomingCall(call) => {
                info!(
                    "Incoming {} call from {}",
                    if call.is_video { "video" } else { "audio" },
                    observe_str(&call.caller_jid)
                );
            }
            UiEvent::CallAccepted(call_id) => {
                info!("Call {call_id} accepted by peer");
            }
            UiEvent::CallAnswered { call_id, is_video } => {
                info!(
                    "Call {call_id} answered as {}",
                    if is_video { "video" } else { "voice" }
                );
            }
            UiEvent::CallMediaFailed { call_id, reason } => {
                warn!("Call {call_id} could not bring up media: {reason}");
                self.notify_user(crate::tr!(call_failed, reason), notices::Tone::Problem, cx);
            }
            UiEvent::CallVideoUnavailable { call_id, reason } => {
                warn!("Call {call_id} is continuing without video: {reason}");
                self.notify_user(
                    crate::tr!(camera_failed, reason),
                    notices::Tone::Problem,
                    cx,
                );
            }
            UiEvent::CallEnded(call_id) => {
                info!("Call {call_id} ended");
            }
            UiEvent::CallEndedElsewhere(call_id) => {
                info!("Call {call_id} was handled on another device");
            }
            UiEvent::CallUnrecorded(call_id) => {
                info!("Call {call_id} left no record: it was never answered here");
            }
            UiEvent::CallMuteChanged { call_id, muted } => {
                info!(
                    "Call {call_id} microphone is {}",
                    if muted { "muted" } else { "open" }
                );
                self.settle_call_muted(&call_id, muted, cx);
            }
            UiEvent::CallVideoChanged {
                call_id,
                stream,
                on,
            } => {
                info!(
                    "Call {call_id}: the {stream:?} camera is {}",
                    if on { "on" } else { "off" }
                );
                self.settle_call_video(&call_id, stream, on, cx);
            }
            UiEvent::CallVideoRequested { call_id, pending } => {
                info!(
                    "Call {call_id}: the peer {} video",
                    if pending {
                        "asked to add"
                    } else {
                        "is no longer asking for"
                    }
                );
            }
            UiEvent::OutgoingCallStarted {
                call_id,
                recipient_jid,
                placeholder_id: _,
                is_video: _,
            } => {
                info!(
                    "Outgoing call started: {} to {}",
                    call_id,
                    observe_str(&recipient_jid)
                );
                if !self.call_state(cx).holds(&call_id)
                    && let Some(client) = &self.client
                {
                    info!("cancelling {call_id}, which nobody is waiting for");
                    client.cancel_call(&call_id);
                }
            }
            UiEvent::OutgoingCallFailed {
                recipient_jid,
                error,
            } => {
                warn!(
                    "Outgoing call to {} failed: {}",
                    observe_str(&recipient_jid),
                    error
                );
            }
            UiEvent::ChatPinnedMessages { chat_jid, pins } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    std::sync::Arc::make_mut(chat).pinned_messages = pins;
                    cx.notify();
                }
            }
            UiEvent::MessageStarred {
                chat_jid,
                message_id,
                starred,
            } => {
                self.hear_star(&chat_jid, &message_id, starred, cx);
            }
            UiEvent::FavoritesUpdated { jids } => {
                for chat in &mut self.chats {
                    let fav = jids.iter().any(|j| j == &chat.jid);
                    if chat.is_favorite != fav {
                        std::sync::Arc::make_mut(chat).is_favorite = fav;
                    }
                }
                self.invalidate_chat_cache();
                cx.notify();
            }
            UiEvent::LabelsUpdated { labels } => {
                self.labels = labels;
                self.invalidate_chat_cache();
                cx.notify();
            }
            UiEvent::ChatLabelsChanged {
                chat_jid,
                label_ids,
            } => {
                if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == chat_jid) {
                    std::sync::Arc::make_mut(chat).label_ids = label_ids;
                    self.invalidate_chat_cache();
                    cx.notify();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[test]
    fn generate_qr_png_encodes_valid_png_for_pairing_payload() {
        let bytes = generate_qr_png("2@test-pairing-payload,key1,key2").expect("qr png");
        let img = image::load_from_memory_with_format(&bytes, image::ImageFormat::Png)
            .expect("valid png");
        assert!(img.width() > 0 && img.height() > 0);
    }

    #[gpui::test]
    fn startup_and_pairing_event_progression(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });

        app.update(cx, |app, cx| {
            assert!(matches!(app.app_state(), AppState::Loading));

            app.handle_event(UiEvent::InitComplete, cx);
            assert!(matches!(app.app_state(), AppState::Connecting));

            app.handle_event(
                UiEvent::QrCode {
                    code: "qr-payload-1".into(),
                    timeout_secs: 60,
                },
                cx,
            );
            assert!(matches!(
                app.app_state(),
                AppState::WaitingForPairing {
                    qr_code: Some(_),
                    pair_code: None
                }
            ));

            app.handle_event(
                UiEvent::PairCode {
                    code: "ABCD1234".into(),
                    timeout_secs: 120,
                },
                cx,
            );
            assert!(matches!(
                app.app_state(),
                AppState::WaitingForPairing {
                    qr_code: Some(_),
                    pair_code: Some(_)
                }
            ));

            app.handle_event(UiEvent::PairSuccess, cx);
            assert!(matches!(app.app_state(), AppState::Syncing));

            app.handle_event(UiEvent::Connected, cx);
            assert!(matches!(app.app_state(), AppState::Connected));

            app.handle_event(UiEvent::LoggedOut("device removed".into()), cx);
            assert!(matches!(app.app_state(), AppState::LoggedOut { .. }));

            // Stale Connected event after logout is ignored.
            app.handle_event(UiEvent::Connected, cx);
            assert!(matches!(app.app_state(), AppState::LoggedOut { .. }));
        });
    }
}
