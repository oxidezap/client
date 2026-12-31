//! Daemon connection lifecycle, self-healing sync hooks, and outbound commands.

use std::sync::Arc;
use std::time::Duration;

use gpui::{App, AppContext as _};
use oxidezap_core::{AccountId, AppState, Fault, Issued, Recovery};

use super::{HooksRuntime, daemon_pump};
use crate::session::Session;
use crate::stores;
use crate::stores::status::PostTarget;
use crate::stores::stickers::LibraryState;
use crate::stores::timeline::HistoryRemoval;

const RETRY_SECS: u64 = 5;

/// Attach control & account streams to the daemon and start event pumps.
pub fn connect_session(cx: &mut App) {
    let session_entity = stores::session(cx);
    let (account, need_control, already_busy) = {
        let s = session_entity.read(cx);
        (
            s.active_account(),
            s.control_arc().is_none(),
            s.is_connecting() || s.client_arc().is_some(),
        )
    };
    if already_busy {
        return;
    }

    let attempt = session_entity.update(cx, |s, cx| {
        s.set_retry_in(None, cx);
        s.set_app_state(AppState::Loading, cx);
        s.begin_attach()
    });
    cx.global_mut::<HooksRuntime>().retry_task = None;
    crate::session::avatar::set_active_account(Some(account));

    cx.spawn(async move |cx| {
        let control = if need_control {
            Some(Session::attach_control(cx).await)
        } else {
            None
        };
        let connected = Session::attach(account, cx).await;

        cx.update(|cx| {
            let sess = stores::session(cx);
            if !sess.update(cx, |s, _| s.finish_attach(attempt)) {
                return;
            }

            if let Some(Ok((ctrl, ctrl_rx))) = control {
                #[allow(clippy::arc_with_non_send_sync)]
                let ctrl = Arc::new(ctrl);
                sess.update(cx, |s, _| s.set_control(Some(ctrl)));
                daemon_pump::start_control_pump(ctrl_rx, cx);
            }

            match connected {
                Ok((client, events)) => {
                    #[allow(clippy::arc_with_non_send_sync)]
                    let client = Arc::new(client);
                    sess.update(cx, |s, cx| {
                        s.set_client(Some(client));
                        cx.notify();
                    });
                    stores::timeline(cx).update(cx, |tl, cx| tl.retry_deferred_downloads(cx));
                    stores::chats(cx).update(cx, |s, _| s.begin_avatar_session());
                    daemon_pump::start_account_pump(events, cx);
                    sync_account_avatar_if_needed(cx);
                }
                Err(error) => {
                    let settled = Session::is_settled(&error);
                    let detail = error.to_string();
                    if settled {
                        cx.global_mut::<HooksRuntime>().retry_task = None;
                        sess.update(cx, |s, cx| {
                            s.set_retry_in(None, cx);
                            s.set_app_state(AppState::Refused { reason: detail }, cx);
                        });
                    } else {
                        let fault = Fault::unreachable(detail);
                        let should_retry = fault.recovery != Recovery::Nothing;
                        sess.update(cx, |s, cx| s.set_app_state(AppState::Error(fault), cx));
                        if should_retry {
                            schedule_retry(cx);
                        }
                    }
                }
            }
        });
    })
    .detach();
}

/// Cancel active streams/timers and open a fresh connection to the daemon.
pub fn retry_connection(cx: &mut App) {
    reset_phone_request(cx);
    {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.link_lookup = None;
        rt.account_pump = None;
        rt.retry_task = None;
        rt.pairing_tick_task = None;
    }
    stores::session(cx).update(cx, |s, cx| {
        s.set_client(None);
        s.set_retry_in(None, cx);
        s.reset_avatar_request();
    });
    connect_session(cx);
}

/// Switch active account, clear per-account stores, and reconnect cleanly.
pub fn switch_account(next_account: AccountId, cx: &mut App) {
    {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.pending_links.clear();
        rt.failed_links.clear();
        rt.phone_lookup = None;
        rt.pending_dial = None;
        rt.link_lookup = None;
        rt.message_prefetch_task = None;
        rt.media_worker_task = None;
        rt.media_queue.clear();
        rt.posters = Default::default();
        rt.alerts.clear();
        crate::platform::clear_notifications();
        rt.account_pump = None;
        rt.retry_task = None;
        rt.pairing_tick_task = None;
    }
    crate::session::avatar::set_active_account(Some(next_account));
    stores::session(cx).update(cx, |s, cx| s.reset_for_account_switch(next_account, cx));
    stores::calls(cx).update(cx, |s, cx| {
        s.adopt(Default::default());
        cx.notify();
    });
    stores::chats(cx).update(cx, |c, cx| c.clear(cx));
    stores::status(cx).update(cx, |s, cx| s.clear(cx));
    stores::stickers(cx).update(cx, |s, cx| s.clear(cx));
    stores::timeline(cx).update(cx, |t, cx| t.clear(cx));
    stores::nav(cx).update(cx, |n, cx| n.clear(cx));
    connect_session(cx);
}

/// Start a 1-second reconnect countdown loop until retrying `connect_session`.
pub fn schedule_retry(cx: &mut App) {
    stores::session(cx).update(cx, |s, cx| s.set_retry_in(Some(RETRY_SECS), cx));
    let task = cx.spawn(async move |cx| {
        let mut remaining = RETRY_SECS;
        while remaining > 0 {
            crate::platform::sleep(Duration::from_secs(1)).await;
            remaining = remaining.saturating_sub(1);
            cx.update(|cx| {
                stores::session(cx).update(cx, |s, cx| s.set_retry_in(Some(remaining), cx));
            });
        }
        cx.update(|cx| {
            cx.global_mut::<HooksRuntime>().retry_task = None;
            stores::session(cx).update(cx, |s, cx| s.set_retry_in(None, cx));
            connect_session(cx);
        });
    });
    cx.global_mut::<HooksRuntime>().retry_task = Some(task);
}

/// Keep pairing countdown timers ticking once per second while pairing is shown.
pub fn ensure_pairing_tick(cx: &mut App) {
    if cx.global::<HooksRuntime>().pairing_tick_task.is_some() {
        return;
    }
    let task = cx.spawn(async move |cx| {
        loop {
            crate::platform::sleep(Duration::from_secs(1)).await;
            let keep_going = cx.update(|cx| {
                let waiting = matches!(
                    stores::session(cx).read(cx).app_state(),
                    AppState::WaitingForPairing { .. }
                );
                if waiting {
                    stores::session(cx).update(cx, |_, cx| cx.notify());
                    true
                } else {
                    cx.global_mut::<HooksRuntime>().pairing_tick_task = None;
                    false
                }
            });
            if !keep_going {
                break;
            }
        }
    });
    cx.global_mut::<HooksRuntime>().pairing_tick_task = Some(task);
}

/// Self-healing account avatar sync: requests the linked account's avatar once
/// the session is actually `Connected` (avoiding premature `Connecting` refusals).
pub fn sync_account_avatar_if_needed(cx: &mut App) {
    let request = stores::session(cx).update(cx, |s, _| {
        if !matches!(s.app_state(), AppState::Connected) {
            return None;
        }
        if s.account_avatar_key().is_some() || s.account_avatar_requested() {
            return None;
        }
        let jid = s
            .account()
            .and_then(|a| a.jid.clone().or_else(|| a.lid.clone()))?;
        let client = s.client_arc()?;
        s.mark_account_avatar_requested();
        Some((client, jid))
    });

    if let Some((client, jid)) = request {
        let jid = crate::stores::chats::bare_jid(&jid);
        client.ensure_avatars(vec![oxidezap_core::AvatarDemand {
            jid,
            known_picture_id: None,
            cache_key: None,
            need_bytes: true,
            cache_miss: false,
        }]);
    }
}

/// Request an 8-character WhatsApp linking code for `phone` (E.164 digits).
pub fn request_pair_code(phone: String, cx: &mut App) {
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 7 || digits.len() > 15 {
        stores::session(cx).update(cx, |s, cx| {
            s.set_pair_code_error(Some(crate::tr!(InvalidPhoneNumber).to_owned()), cx);
        });
        return;
    }

    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        stores::session(cx).update(cx, |s, cx| {
            s.set_pair_code_error(Some(crate::tr!(Connecting).to_owned()), cx);
        });
        return;
    };

    stores::session(cx).update(cx, |s, cx| {
        s.set_pair_code_requesting(true, cx);
        s.set_pair_code_error(None, cx);
    });

    let rx = client.request_pair_code(digits);
    cx.spawn(async move |cx| {
        let result = rx.await;
        cx.update(|cx| {
            let mut got_code = false;
            stores::session(cx).update(cx, |s, cx| {
                s.set_pair_code_requesting(false, cx);
                match result {
                    Ok(Ok((code, timeout_secs))) => {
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
                        got_code = true;
                    }
                    Ok(Err(failure)) => {
                        s.set_pair_code_error(Some(failure.detail), cx);
                    }
                    Err(_) => {
                        s.set_pair_code_error(Some(crate::tr!(InvalidPhoneNumber).to_owned()), cx);
                    }
                }
            });
            if got_code {
                ensure_pairing_tick(cx);
            }
        });
    })
    .detach();
}

/// Start pairing again, relinking via the daemon control channel after logout.
pub fn pair_again(cx: &mut App) {
    {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.pairing_tick_task = None;
        rt.retry_task = None;
    }

    let (logged_out, control, old_account, has_client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (
            matches!(
                s.app_state(),
                AppState::LoggedOut { .. } | AppState::OfflineLoggedOut { .. }
            ),
            s.control_arc(),
            s.active_account(),
            s.client_arc().is_some(),
        )
    };

    if logged_out && let Some(control) = control {
        stores::session(cx).update(cx, |s, cx| {
            s.set_retry_in(None, cx);
            s.set_app_state(AppState::Loading, cx);
        });
        let rx = control.relink_account(old_account);
        cx.spawn(async move |cx| {
            let result = rx.await;
            cx.update(|cx| match result {
                Ok(Ok(successor)) => switch_account(successor, cx),
                _ => {
                    stores::session(cx).update(cx, |s, cx| {
                        s.set_app_state(
                            AppState::WaitingForPairing {
                                qr_code: None,
                                pair_code: None,
                            },
                            cx,
                        );
                    });
                    retry_connection(cx);
                }
            });
        })
        .detach();
        return;
    }

    stores::session(cx).update(cx, |s, cx| {
        s.set_retry_in(None, cx);
        s.set_app_state(
            AppState::WaitingForPairing {
                qr_code: None,
                pair_code: None,
            },
            cx,
        );
    });
    if !has_client {
        connect_session(cx);
    }
}

/// Select a conversation and request its first message page if needed.
#[allow(dead_code)]
pub fn select_chat(jid: Option<String>, cx: &mut App) {
    stores::status(cx).update(cx, |s, _| s.pending_avatar = None);
    stores::chats(cx).update(cx, |chats, cx| {
        chats.select_chat(jid.clone(), cx);
    });

    let Some(jid) = jid else {
        return;
    };

    let needs_load = stores::timeline(cx).update(cx, |tl, cx| tl.open_chat(jid.clone(), cx));
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        stores::timeline(cx).update(cx, |tl, cx| tl.finish_page_lost(&jid, cx));
        return;
    };
    let (needs_roster, needs_pins, needs_info) = stores::chats(cx).update(cx, |c, _| {
        let roster = if c.needs_roster(&jid) {
            c.mark_roster_requested(&jid);
            true
        } else {
            false
        };
        let pins = if c.needs_pins(&jid) {
            c.mark_pins_requested(&jid);
            true
        } else {
            false
        };
        let info = if c.needs_chat_info(&jid) {
            c.mark_chat_info_requested(&jid);
            true
        } else {
            false
        };
        (roster, pins, info)
    });
    if needs_load {
        request_messages(&client, jid.clone(), None, cx);
    }
    if needs_roster {
        client.load_group_members(jid.clone());
    }
    if needs_pins {
        load_pinned_messages(jid.clone(), cx);
    }
    if needs_info {
        load_chat_info(jid, cx);
    }
}

/// Send a plain-text message optimistically and forward it to the daemon.
pub fn send_text(
    chat_jid: String,
    text: String,
    quoted: Option<oxidezap_core::QuotedMessage>,
    cx: &mut App,
) {
    if !stores::chats(cx).read(cx).can_post(&chat_jid) {
        return;
    }
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return;
    }
    let body = trimmed.to_string();
    let (local_id, now) = stores::timeline(cx).update(cx, |tl, cx| {
        tl.push_optimistic_text(&chat_jid, &body, quoted.clone(), cx)
    });
    stores::chats(cx).update(cx, |chats, cx| {
        chats.apply_outgoing_preview(&chat_jid, &body, now, cx);
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        client.send_message(&chat_jid, &body, local_id, quoted);
    }
}

/// The window WhatsApp accepts a schedule in, from the moment of asking:
/// at least ten minutes out, at most fourteen days.
pub(crate) const SCHEDULE_MIN_AHEAD_SECS: u64 = 10 * 60;
pub(crate) const SCHEDULE_MAX_AHEAD_SECS: u64 = 14 * 24 * 60 * 60;

/// Whether a chat can take a scheduled message at all: a direct chat or a
/// group, never a channel, a broadcast list, or status. Posting rights are
/// [`stores::ChatsStore::can_post`]'s question, asked beside this one.
pub(crate) fn schedulable_jid(jid: &str) -> bool {
    jid.ends_with("@s.whatsapp.net") || jid.ends_with("@lid") || jid.ends_with("@g.us")
}

/// Schedule a text message for later delivery.
///
/// No optimistic bubble and no chat-list preview: nothing has been sent, and
/// the pending row the daemon announces on acceptance is the first thing
/// drawn. The returned receiver resolves with the daemon's answer, which is
/// what decides whether the composer may drop its draft; `None` means the
/// request was never made (ineligible chat, empty text, no daemon).
pub fn schedule_text(
    chat_jid: String,
    text: String,
    send_at_secs: u64,
    cx: &mut App,
) -> Option<tokio::sync::oneshot::Receiver<Result<(), crate::session::Failure>>> {
    let trimmed = text.trim();
    if trimmed.is_empty()
        || !schedulable_jid(&chat_jid)
        || !stores::chats(cx).read(cx).can_post(&chat_jid)
    {
        return None;
    }
    let client = stores::session(cx).read(cx).client_arc()?;
    Some(client.schedule_message(chat_jid, trimmed.to_string(), send_at_secs))
}

/// Cancel a pending scheduled message. The pending row stays drawn until
/// the daemon accepts and announces its retirement; the receiver carries
/// that answer so a refusal can be said out loud.
pub fn unschedule_message(
    chat_jid: String,
    message_id: String,
    reveal_key_id: String,
    cx: &mut App,
) -> Option<tokio::sync::oneshot::Receiver<Result<(), crate::session::Failure>>> {
    let client = stores::session(cx).read(cx).client_arc()?;
    Some(client.unschedule_message(chat_jid, message_id, reveal_key_id))
}

/// Send one or more picked or drag-and-dropped files to `chat_jid`.
pub fn send_picked_files(
    chat_jid: String,
    files: Vec<crate::platform::picker::Picked>,
    quoted: Option<oxidezap_core::QuotedMessage>,
    cx: &mut App,
) {
    if !stores::chats(cx).read(cx).can_post(&chat_jid) {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    for (idx, file) in files.into_iter().enumerate() {
        let local_id = format!(
            "att-{}-{idx}",
            oxidezap_core::time::now_utc().timestamp_millis()
        );
        let attachment = crate::session::Attachment {
            bytes: file.bytes,
            kind: file.kind,
            mime_type: file.mime_type,
            file_name: file.file_name,
            caption: None,
        };
        client.send_media_message(&chat_jid, attachment, local_id, quoted.clone());
    }
}

/// Send an encoded voice note (optionally marked view-once) to `chat_jid`.
pub fn send_voice_note(
    chat_jid: String,
    audio: Vec<u8>,
    duration_secs: u32,
    waveform: Vec<u8>,
    view_once: bool,
    quoted: Option<oxidezap_core::QuotedMessage>,
    cx: &mut App,
) {
    if !stores::chats(cx).read(cx).can_post(&chat_jid) {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let local_id = format!("ptt-{}", oxidezap_core::time::now_utc().timestamp_millis());
    client.send_audio_message(
        &chat_jid,
        audio,
        duration_secs,
        waveform,
        local_id,
        quoted,
        view_once,
    );
}

/// Fetch the library metadata. The visible grid requests its own thumbnails.
pub fn load_synced_stickers(favorites: bool, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let store = stores::stickers(cx);
    if store.read(cx).state(favorites) == LibraryState::Loading {
        return;
    }
    let generation = store.update(cx, |s, cx| {
        s.retry_previews();
        s.set_state(favorites, LibraryState::Loading, cx);
        s.generation()
    });
    let rx = client.sticker_library(favorites);
    cx.spawn(async move |cx| {
        let result = rx.await;
        store.update(cx, |s, cx| {
            if s.generation() != generation {
                return;
            }
            match result {
                Ok(Ok(items)) => s.apply_stickers(favorites, items, cx),
                _ => s.set_state(favorites, LibraryState::Failed, cx),
            }
        });
    })
    .detach();
}

/// Called by the virtual list for rows in view. An active account owns
/// both the download and its decoded image.
pub fn request_sticker_preview(item: &oxidezap_core::PickerSticker, cx: &mut App) {
    let store = stores::stickers(cx);
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    if !store.update(cx, |s, _| s.begin_preview(item)) {
        return;
    }
    let generation = store.read(cx).generation();
    let item = item.clone();
    cx.spawn(async move |cx| {
        let hash = item.media.content_hash().to_vec();
        let mut preview = None;
        if !hash.is_empty()
            && let Ok(Some(bytes)) = crate::session::read_persistent_media_async(hash.clone()).await
        {
            preview = cx
                .background_spawn(async move { crate::utils::sticker_preview(&bytes) })
                .await;
        }
        if preview.is_none()
            && store.read_with(cx, |s, _| s.generation() == generation)
            && let Ok(Ok(bytes)) = client.download_downloadable_media(item.media.clone()).await
        {
            let src = bytes.clone();
            preview = cx
                .background_spawn(async move { crate::utils::sticker_preview(&src) })
                .await;
            if preview.is_some()
                && !hash.is_empty()
                && store.read_with(cx, |s, _| s.generation() == generation)
            {
                crate::session::write_persistent_media_async(hash, bytes);
            }
        }
        store.update(cx, |s, cx| {
            if s.generation() == generation {
                s.finish_preview(&item, preview, cx);
            }
        });
    })
    .detach();
}

/// Reuse and send a sticker from the account's favorite or recent sticker library.
pub fn send_picker_sticker(chat_jid: String, sticker: oxidezap_core::PickerSticker, cx: &mut App) {
    if !stores::chats(cx).read(cx).can_post(&chat_jid) {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let library = stores::stickers(cx);
    let rx = client.reuse_composer_media(library.read(cx).send_request(sticker, chat_jid));
    cx.spawn(async move |_| {
        if let Ok(Err(err)) = rx.await {
            log::warn!("[stickers] send picker sticker failed: {err}");
        }
    })
    .detach();
}

/// Toggle or send an emoji reaction on a message.
pub fn send_reaction(chat_jid: String, message_id: String, emoji: String, cx: &mut App) {
    let sender = stores::session(cx)
        .read(cx)
        .account()
        .and_then(|a| a.lid.as_deref().or(a.jid.as_deref()))
        .map(stores::chats::bare_jid)
        .unwrap_or_else(|| "me".to_string());
    stores::timeline(cx).update(cx, |tl, cx| {
        tl.apply_reaction_received(&chat_jid, &message_id, (None, None), &sender, &emoji, cx);
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        client.send_reaction(&chat_jid, &message_id, &emoji);
    }
}

/// Pin or unpin a message inside a chat.
pub fn pin_message(
    chat_jid: String,
    message_id: String,
    pin: bool,
    duration_secs: Option<u32>,
    cx: &mut App,
) {
    if !pin {
        stores::chats(cx).update(cx, |c, cx| {
            if let Some(chat) = c.chat_by_jid(&chat_jid) {
                let remaining = chat
                    .pinned_messages
                    .iter()
                    .filter(|p| p.message_id != message_id)
                    .cloned()
                    .collect();
                c.apply_pinned_messages(&chat_jid, remaining, cx);
            }
        });
    }
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.pin_message(chat_jid, message_id, pin, duration_secs));
    }
}

/// Request the next page of conversations from the daemon.
#[allow(dead_code)]
pub fn load_more_chats(cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let request = stores::chats(cx).update(cx, |chats, cx| chats.begin_load_more(cx));
    if let Some((cursor, archived)) = request {
        client.load_chats(Some(cursor), archived);
    }
}

/// Request a page of chats including archived threads from the daemon.
pub fn load_archived_chats(force: bool, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        log::info!("[archived] skip load_archived_chats(force={force}): no daemon client");
        return;
    };
    let request = stores::chats(cx).update(cx, |chats, cx| chats.begin_load_archived(force, cx));
    if let Some(cursor) = request {
        log::info!(
            "[archived] requesting LoadChats(archived=true, force={force}, cursor={:?})",
            cursor.as_ref().map(|c| c.as_str())
        );
        client.load_chats(cursor, true);
    } else {
        log::info!(
            "[archived] load_archived_chats(force={force}) skipped (already loading or complete)"
        );
    }
}

pub(super) fn request_messages(
    client: &Session,
    jid: String,
    cursor: Option<oxidezap_ipc::PageCursor>,
    cx: &mut App,
) {
    if jid == oxidezap_core::STATUS_BROADCAST_JID {
        stores::status(cx).update(cx, |s, cx| s.mark_status_requested(cursor.clone(), cx));
    }
    let generation = stores::timeline(cx).update(cx, |t, _| t.request_page(&jid));
    client.load_messages(jid, cursor, generation);
}

/// Request an older page of messages for the given chat.
#[allow(dead_code)]
pub fn load_older_messages(jid: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    if let Some(cursor) = stores::timeline(cx).update(cx, |tl, cx| tl.begin_load_older(&jid, cx)) {
        request_messages(&client, jid, Some(cursor), cx);
    }
}

/// Self-healing hook: resolve any `@lid` chats to their PN/phone representation.
pub fn sync_unresolved_lids(cx: &mut App) {
    let (connected, client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (matches!(s.app_state(), AppState::Connected), s.client_arc())
    };
    if !connected {
        return;
    }
    let Some(client) = client else {
        return;
    };
    let lids = stores::chats(cx).update(cx, |c, _| {
        let unresolved = c.unresolved_lid_jids();
        if !unresolved.is_empty() {
            c.mark_lids_requested(&unresolved);
        }
        unresolved
    });
    if !lids.is_empty() {
        client.resolve_phones(lids);
    }
}

/// Resolve an avatar `ImageSource` from the RAM cache, falling back to the
/// daemon's local `MediaCache` so previously fetched photos appear immediately.
pub fn resolve_avatar_image(key: Option<&str>, cx: &gpui::App) -> Option<gpui::ImageSource> {
    let key = key?;
    if key.is_empty() {
        return None;
    }
    if let Some(img) = crate::session::get_avatar_image(key) {
        return Some(img);
    }
    stores::session(cx)
        .read(cx)
        .client_arc()
        .and_then(|c| c.media_cache().image_source(key))
}

/// Self-healing hook: request avatars for all visible chats, contacts, channels,
/// status peers, and communities not yet cached in RAM.
pub fn sync_visible_chat_avatars(cx: &mut App) {
    let (connected, client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (matches!(s.app_state(), AppState::Connected), s.client_arc())
    };
    if !connected {
        return;
    }
    let Some(client) = client else {
        return;
    };
    let demands = stores::chats(cx).update(cx, |c, _| {
        let batch = c.avatar_demands_needed(128);
        if !batch.is_empty() {
            c.mark_avatars_requested(&batch);
        }
        batch
    });
    if !demands.is_empty() {
        client.ensure_avatars(demands);
    }
}

/// Request avatar photo buffers for all saved contacts (used by `NewChat` / `NewGroup`).
pub fn sync_contact_avatars(cx: &mut App) {
    let (connected, client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (matches!(s.app_state(), AppState::Connected), s.client_arc())
    };
    if !connected {
        return;
    }
    let Some(client) = client else {
        return;
    };
    let demands = stores::chats(cx).update(cx, |c, _| {
        let batch = c.contact_jids_needing_avatars();
        if !batch.is_empty() {
            c.mark_avatars_requested(&batch);
        }
        batch
    });
    if !demands.is_empty() {
        client.ensure_avatars(demands);
    }
}

/// Self-healing hook: request avatars for incoming group message senders.
pub fn sync_sender_avatars(jids: Vec<String>, cx: &mut App) {
    let (connected, client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (matches!(s.app_state(), AppState::Connected), s.client_arc())
    };
    if !connected {
        return;
    }
    let Some(client) = client else {
        return;
    };
    let demands = stores::chats(cx).update(cx, |c, _| {
        let batch = c.missing_avatar_demands_for_jids(&jids);
        if !batch.is_empty() {
            c.mark_avatars_requested(&batch);
        }
        batch
    });
    if !demands.is_empty() {
        client.ensure_avatars(demands);
    }
}

/// Star or unstar a message optimistically and sync with the daemon.
pub fn star_message(chat_jid: String, message_id: String, starred: bool, cx: &mut App) {
    stores::timeline(cx).update(cx, |tl, cx| {
        tl.apply_message_starred(&chat_jid, &message_id, starred, cx);
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.star_message(chat_jid, message_id, starred));
    }
}

/// Delete/revoke a message optimistically and forward to the daemon.
pub fn revoke_message(chat_jid: String, message_id: String, for_everyone: bool, cx: &mut App) {
    stores::timeline(cx).update(cx, |tl, cx| {
        tl.apply_message_revoked(
            &chat_jid,
            &message_id,
            for_everyone.then_some(&oxidezap_core::RevokeAuthor::Own),
            cx,
        );
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.revoke_message(chat_jid, message_id, for_everyone));
    }
}

/// Fetch active pinned messages for `jid` and store them in `ChatsStore`.
pub fn load_pinned_messages(jid: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.load_pinned_messages(jid.clone());
    cx.spawn(async move |cx| {
        if let Ok(Ok(pins)) = rx.await {
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| c.apply_pinned_messages(&jid, pins, cx));
            });
        }
    })
    .detach();
}

pub(super) fn refresh_open_group(jid: &str, cx: &mut App) {
    if !jid.ends_with("@g.us") || stores::chats(cx).read(cx).selected_jid() != Some(jid) {
        return;
    }
    refresh_group_roster(jid, cx);
    let refresh = stores::chats(cx).update(cx, |s, _| {
        if !s.needs_chat_info(jid) {
            s.pending_group_refresh = Some(jid.to_owned());
            return false;
        }
        true
    });
    if refresh {
        load_chat_info(jid.to_owned(), cx);
    }
}

pub(super) fn refresh_group_roster(jid: &str, cx: &mut App) {
    if let Some(client) = stores::session(cx).read(cx).client_arc()
        && stores::chats(cx).update(cx, |s, _| s.begin_roster_refresh(jid))
    {
        client.load_group_members(jid.to_owned());
    }
}

/// Fetch detailed chat/contact metadata (including `is_business`) for `jid`.
pub fn load_chat_info(jid: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    stores::chats(cx).update(cx, |s, _| s.mark_chat_info_requested(&jid));
    let rx = client.load_chat_info(jid.clone());
    cx.spawn(async move |cx| {
        let result = rx.await;
        cx.update(|cx| {
            if !stores::session(cx)
                .read(cx)
                .client_arc()
                .is_some_and(|current| std::sync::Arc::ptr_eq(&current, &client))
            {
                return;
            }
            let refresh = stores::chats(cx).update(cx, |c, cx| {
                c.finish_chat_info(&jid, cx);
                if let Ok(Ok(info)) = result {
                    c.apply_chat_info(info, cx);
                }
                c.pending_group_refresh
                    .take_if(|pending| *pending == jid)
                    .is_some()
            });
            if refresh && stores::chats(cx).read(cx).selected_jid() == Some(&jid) {
                load_chat_info(jid, cx);
            }
        });
    })
    .detach();
}

/// Cast or update a vote on a poll optimistically and send it to the daemon.
pub fn vote_poll(chat_jid: String, poll_id: String, selected: Vec<u32>, cx: &mut App) {
    let self_voter = stores::session(cx)
        .read(cx)
        .account()
        .and_then(|a| a.jid.clone().or_else(|| a.lid.clone()))
        .unwrap_or_else(|| "me".to_string());
    stores::timeline(cx).update(cx, |tl, cx| {
        tl.apply_optimistic_poll_vote(&chat_jid, &poll_id, selected.clone(), &self_voter, cx);
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        client.vote_poll(&chat_jid, &poll_id, selected);
    }
}

/// Fetch shared media (images/videos/docs) for `jid` into `ChatsStore` once.
pub fn load_shared_media(jid: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let Some(token) = stores::chats(cx).update(cx, |c, _| c.begin_shared_media(&jid)) else {
        return;
    };
    let rx = client.load_shared_media(jid.clone(), oxidezap_core::SharedMediaTab::Media, None);
    cx.spawn(async move |cx| {
        let items = rx.await.ok().and_then(Result::ok).map(|page| page.items);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.finish_shared_media(&jid, token, items, cx));
        });
    })
    .detach();
}

/// Download a message's media once (idempotent) via the low-CPU sequential queue.
pub fn ensure_message_media_downloaded(
    message_id: String,
    media: oxidezap_core::DownloadableMedia,
    cx: &mut App,
) {
    super::media_queue::enqueue(message_id, media, cx);
}

/// Download a message's full media payload via the low-CPU sequential queue.
pub fn download_message_media(
    message_id: String,
    media: oxidezap_core::DownloadableMedia,
    cx: &mut App,
) {
    super::media_queue::enqueue(message_id, media, cx);
}

pub fn archive_chat(jid: String, archive: bool, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_archived(&jid, archive, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.archive_chat(jid, archive));
    }
}

pub fn mute_chat(jid: String, duration_secs: Option<u64>, cx: &mut App) {
    let until = match duration_secs {
        Some(0) => None,
        Some(secs) => Some(
            oxidezap_core::time::now_utc()
                + chrono::Duration::seconds(secs.min(i64::MAX as u64) as i64),
        ),
        None => Some(chrono::DateTime::<chrono::Utc>::MAX_UTC),
    };
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_muted(&jid, until, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.mute_chat(jid, duration_secs));
    }
}

pub fn pin_chat(jid: String, pin: bool, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_pinned(&jid, pin, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.pin_chat(jid, pin));
    }
}

pub fn set_chat_unread(jid: String, unread: bool, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_unread(&jid, unread, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        if unread {
            drop(client.mark_chat_unread(jid));
        } else {
            client.mark_chat_read(&jid, None);
        }
    }
}

pub fn toggle_favorite(jid: String, is_favorite: bool, cx: &mut App) {
    let next = !is_favorite;
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_favorite(&jid, next, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.set_chat_list_member("favorites".into(), jid, next));
    }
}

pub fn set_chat_list_member(label_id: String, jid: String, member: bool, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| {
        c.apply_chat_label_member(&jid, &label_id, member, cx);
    });
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.set_chat_list_member(label_id, jid, member));
    }
}

pub fn create_chat_list(name: String, cx: &mut App) {
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.create_chat_list(trimmed, None);
    cx.spawn(async move |cx| {
        if let Ok(Ok(())) = rx.await {
            cx.update(|cx| {
                if let Some(client) = stores::session(cx).read(cx).client_arc() {
                    client.reload_history();
                }
            });
        }
    })
    .detach();
}

pub fn clear_chat(jid: String, cx: &mut App) {
    remove_history(jid, HistoryRemoval::Clear, cx);
}

pub fn delete_chat(jid: String, cx: &mut App) {
    remove_history(jid, HistoryRemoval::Delete, cx);
}

fn remove_history(jid: String, removal: HistoryRemoval, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let Some(token) = stores::timeline(cx).update(cx, |t, _| t.begin_removal(&jid)) else {
        return;
    };
    let result = match removal {
        HistoryRemoval::Clear => client.clear_chat(jid.clone()),
        HistoryRemoval::Delete => client.delete_chat(jid.clone()),
    };
    cx.spawn(async move |cx| {
        let success = matches!(result.await, Ok(Ok(()))).then_some(removal);
        cx.update(|cx| {
            let tl = stores::timeline(cx);
            if !tl.update(cx, |t, cx| t.finish_removal(&jid, token, success, cx)) {
                return;
            }
            let kept = tl.read(cx).messages_for(&jid);
            stores::chats(cx).update(cx, |c, cx| {
                if matches!(removal, HistoryRemoval::Delete) && kept.is_empty() {
                    c.apply_chat_removed(&jid, cx);
                } else {
                    c.apply_history_cleared(&jid, &kept, cx);
                }
            });
        });
    })
    .detach();
}

pub fn leave_group(jid: String, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_removed(&jid, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        drop(client.leave_group(jid));
    }
}

pub fn start_call(jid: &str, video: bool, cx: &mut App) {
    place_call(jid, video, None, cx);
}

fn place_call(jid: &str, video: bool, dial: Option<PhoneRequest>, cx: &mut App) -> bool {
    let session = stores::session(cx);
    let session = session.read(cx);
    let Some(client) = session.client_arc() else {
        return false;
    };
    let Some(chat) = stores::chats(cx).read(cx).chat_by_jid(jid) else {
        return false;
    };
    if !matches!(session.app_state(), oxidezap_core::AppState::Connected)
        || stores::calls(cx).read(cx).calls.is_busy()
        || chat.is_group
        || stores::chats::is_bot_jid(jid)
        || !(jid.ends_with("@s.whatsapp.net") || jid.ends_with("@lid"))
        || session.matches_account_jid(jid)
        || crate::platform::calls_unavailable().is_some()
        || crate::platform::calls_belong_to_another_tab().is_some()
        || (video && crate::platform::video_decode_unavailable().is_some())
    {
        return false;
    }
    let id = format!("ui-call-{}", wacore::time::now_millis());
    let accepted = client.start_call(jid, video, id.clone());
    if let Some(request) = dial {
        request.await_call(id.clone(), jid.to_owned(), cx);
        cx.spawn(async move |cx| {
            if !matches!(accepted.await, Ok(Ok(()))) {
                cx.update(|cx| complete_dial(&id, Err(crate::tr!(CallUnavailableNow)), cx));
            }
        })
        .detach();
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct PhoneRequest {
    account: AccountId,
    page_seq: u64,
    dial: bool,
}

impl PhoneRequest {
    fn current(cx: &App) -> Option<Self> {
        let nav = stores::nav(cx);
        if nav.read(cx).active_page() != stores::NavPage::Chats
            || nav.read(cx).is_media_modal_open()
            || stores::ui(cx).read(cx).is_app_locked()
        {
            return None;
        }
        Self::owner(cx)
    }

    fn owner(cx: &App) -> Option<Self> {
        let chats = stores::chats(cx);
        let chats = chats.read(cx);
        let dial = match chats.sub_page() {
            stores::ChatListSubPage::PhoneNumber => false,
            stores::ChatListSubPage::DialNumber => true,
            _ => return None,
        };
        Some(Self {
            account: stores::session(cx).read(cx).active_account(),
            page_seq: chats.sub_page_seq(),
            dial,
        })
    }

    fn finish(self, jid: String, cx: &mut App) {
        if Some(self) != Self::current(cx) {
            return;
        }
        stores::chats(cx).update(cx, |c, cx| c.ensure_chat(&jid, cx));
        if self.dial {
            if !place_call(&jid, false, Some(self), cx) {
                phone_status(crate::tr!(CallUnavailableNow), cx);
            }
        } else {
            stores::chats(cx).update(cx, |c, cx| c.reset_sub_pages(cx));
            select_chat(Some(jid), cx);
        }
    }

    fn await_call(self, placeholder: String, jid: String, cx: &mut App) {
        cx.global_mut::<HooksRuntime>().pending_dial = Some(PendingDial {
            request: self,
            phase: DialPhase::Placing,
            placeholder,
            jid,
        });
        phone_status(crate::tr!(Calling), cx);
    }
}

enum DialPhase {
    Placing,
    Renamed(String),
    // CallsChanged can retire the placeholder before the session sends
    // its error. Release the controls but still accept the matching detail.
    Retired,
}

pub(super) struct PendingDial {
    phase: DialPhase,
    request: PhoneRequest,
    placeholder: String,
    jid: String,
}

impl PendingDial {
    fn active_id(&self) -> Option<&str> {
        match &self.phase {
            DialPhase::Placing => Some(&self.placeholder),
            DialPhase::Renamed(id) => Some(id),
            DialPhase::Retired => None,
        }
    }
}

pub fn dial_in_progress(cx: &App) -> bool {
    cx.global::<HooksRuntime>()
        .pending_dial
        .as_ref()
        .is_some_and(|d| d.active_id().is_some() && Some(d.request) == PhoneRequest::owner(cx))
}

pub(super) fn reconcile_dial(
    previous: &oxidezap_core::CallState,
    next: &oxidezap_core::CallState,
    cx: &mut App,
) {
    let Some(dial) = cx.global_mut::<HooksRuntime>().pending_dial.as_mut() else {
        return;
    };
    let Some(id) = dial.active_id() else {
        return;
    };
    if !previous.holds(id) || next.holds(id) {
        return;
    }
    // Renaming preserves the start time. A redial to the same peer does not.
    if let (Some(old), Some(new)) = (previous.outgoing(), next.outgoing())
        && old.call_id == id
        && old.recipient_jid == new.recipient_jid
        && old.initiated_at == new.initiated_at
    {
        dial.phase = DialPhase::Renamed(new.call_id.clone());
        return;
    }
    dial.phase = DialPhase::Retired;
    let request = dial.request;
    if Some(request) == PhoneRequest::owner(cx) {
        stores::chats(cx).update(cx, |s, cx| s.set_phone_check_status(None, cx));
    }
}

pub fn cancel_dial(id: &str, cx: &mut App) {
    if cx
        .global::<HooksRuntime>()
        .pending_dial
        .as_ref()
        .is_some_and(|d| d.placeholder == id || d.active_id() == Some(id))
    {
        reset_phone_request(cx);
    }
}

pub(super) fn complete_dial(placeholder: &str, outcome: Result<(), &str>, cx: &mut App) {
    let pending = &mut cx.global_mut::<HooksRuntime>().pending_dial;
    let Some(dial) = pending.take_if(|dial| dial.placeholder == placeholder) else {
        return;
    };
    if Some(dial.request) != PhoneRequest::owner(cx) {
        return;
    }
    if dial.active_id().is_none() && outcome.is_ok() {
        return;
    }
    if outcome.is_ok() && Some(dial.request) != PhoneRequest::current(cx) {
        stores::chats(cx).update(cx, |s, cx| s.set_phone_check_status(None, cx));
        return;
    }
    if let Err(detail) = outcome {
        phone_status(detail, cx);
    } else {
        stores::chats(cx).update(cx, |c, cx| c.reset_sub_pages(cx));
        stores::nav(cx).update(cx, |nav, cx| nav.open_page(stores::NavPage::Calls, cx));
    }
}

pub(super) fn dial_failed(placeholder: Option<&str>, jid: &str, error: &str, cx: &mut App) {
    let detail = if error.trim().is_empty() {
        crate::tr!(CallUnavailableNow)
    } else {
        error
    };
    if let Some(id) = placeholder {
        return complete_dial(id, Err(detail), cx);
    }
    let Some(dial) = cx
        .global::<HooksRuntime>()
        .pending_dial
        .as_ref()
        .filter(|d| d.jid == jid)
    else {
        return;
    };
    complete_dial(&dial.placeholder.clone(), Err(detail), cx);
}

fn phone_status(text: &str, cx: &mut App) {
    stores::chats(cx).update(cx, |c, cx| c.set_phone_check_status(Some(text.into()), cx));
}

pub fn cancel_phone_lookup(cx: &mut App) {
    if !dial_in_progress(cx) {
        reset_phone_request(cx);
    }
}

pub(super) fn reset_phone_request(cx: &mut App) {
    cx.global_mut::<HooksRuntime>().phone_lookup = None;
    cx.global_mut::<HooksRuntime>().pending_dial = None;
    stores::chats(cx).update(cx, |c, cx| c.set_phone_check_status(None, cx));
}

pub fn check_and_open_phone(digits: String, cx: &mut App) {
    let Some(request) = PhoneRequest::current(cx) else {
        return;
    };
    if dial_in_progress(cx) {
        return;
    }
    reset_phone_request(cx);
    if !(7..=15).contains(&digits.len())
        || !digits.bytes().all(|b| b.is_ascii_digit())
        || digits.starts_with('0')
    {
        phone_status(crate::tr!(InvalidPhoneNumber), cx);
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        phone_status(crate::tr!(PhoneLookupFailed), cx);
        return;
    };
    phone_status(crate::tr!(Connecting), cx);
    let rx = client.check_contact(digits.clone());
    let task = cx.spawn(async move |cx| {
        let result = rx.await;
        cx.update(|cx| {
            cx.global_mut::<HooksRuntime>().phone_lookup = None;
            if PhoneRequest::current(cx) != Some(request) {
                if PhoneRequest::owner(cx) == Some(request) {
                    stores::chats(cx).update(cx, |c, cx| c.set_phone_check_status(None, cx));
                }
                return;
            }
            let Ok(Ok(checked)) = result else {
                return phone_status(crate::tr!(PhoneLookupFailed), cx);
            };
            if checked.phone != digits {
                return phone_status(crate::tr!(PhoneLookupFailed), cx);
            }
            if !checked.registered {
                return phone_status(crate::tr!(PhoneNotRegistered), cx);
            }
            match stores::chats(cx)
                .read(cx)
                .link_choice(&digits, Some(&checked))
            {
                oxidezap_core::OpenChatChoice::Existing(jid)
                | oxidezap_core::OpenChatChoice::New(jid) => request.finish(jid, cx),
                _ => phone_status(crate::tr!(PhoneLookupFailed), cx),
            }
        });
    });
    cx.global_mut::<HooksRuntime>().phone_lookup = Some(task);
}

pub fn load_starred_messages(cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    stores::chats(cx).update(cx, |c, cx| c.set_starred_loading(true, cx));
    let rx = client.load_all_starred_messages(None);
    cx.spawn(async move |cx| {
        let result = rx.await;
        cx.update(|cx| match result {
            Ok(Ok(page)) => {
                stores::chats(cx).update(cx, |c, cx| c.set_starred_messages(page.messages, cx));
            }
            _ => {
                stores::chats(cx).update(cx, |c, cx| c.set_starred_loading(false, cx));
            }
        });
    })
    .detach();
}

pub fn create_community(name: String, description: Option<String>, cx: &mut App) {
    let trimmed = name.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.create_community(trimmed, description);
    cx.spawn(async move |cx| {
        if let Ok(Ok(())) = rx.await {
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| c.reset_sub_pages(cx));
                if let Some(client) = stores::session(cx).read(cx).client_arc() {
                    client.reload_history();
                }
            });
        }
    })
    .detach();
}

pub fn logout_session(cx: &mut App) {
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        client.forget_session();
    }
    stores::session(cx).update(cx, |s, cx| {
        s.set_app_state(
            AppState::LoggedOut {
                message: "Logged out".to_string(),
            },
            cx,
        );
    });
}

/// An initial sync already requests the first page. Issuing a second
/// request would invalidate the first response before it can arrive.
pub fn refresh_status_data(cx: &mut App) {
    if !sync_status_data(cx) {
        reload_status_messages(cx);
    }
}

/// Load `status@broadcast` messages, status privacy settings, and muted status authors.
/// Returns whether this sync requested the message page.
pub fn sync_status_data(cx: &mut App) -> bool {
    let (connected, client) = {
        let sess = stores::session(cx);
        let s = sess.read(cx);
        (matches!(s.app_state(), AppState::Connected), s.client_arc())
    };
    if !connected {
        return false;
    }
    let Some(client) = client else {
        return false;
    };

    let (need_messages, need_privacy, need_mutes, generation) =
        stores::status(cx).update(cx, |st, cx| {
            let nm = !st.status_requested();

            let np = st.can_retry_privacy();
            if np {
                st.mark_privacy_requested(cx);
            }
            let nmu = !st.mutes_requested();
            if nmu {
                st.mark_mutes_requested();
            }
            (nm, np, nmu, st.account_generation())
        });

    if need_messages {
        request_messages(
            &client,
            oxidezap_core::STATUS_BROADCAST_JID.to_string(),
            None,
            cx,
        );
    }

    if need_privacy {
        let rx_privacy = client.get_status_privacy();
        cx.spawn(async move |cx| {
            let dto = rx_privacy.await.ok().and_then(Result::ok);
            cx.update(|cx| {
                stores::status(cx).update(cx, |st, cx| st.finish_privacy_load(generation, dto, cx))
            });
        })
        .detach();
    }

    if need_mutes {
        let rx_mutes = client.status_mutes();
        cx.spawn(async move |cx| {
            let mutes = rx_mutes.await.ok().and_then(Result::ok);
            cx.update(|cx| {
                stores::status(cx).update(cx, |st, cx| st.finish_mutes_load(generation, mutes, cx))
            });
        })
        .detach();
    }
    need_messages
}

/// Reply to a status update (or send a quick reaction) safely as a DM quoting
/// the `status@broadcast` update — never calling `send_reaction` with a status ID
/// into a 1:1 DM chat.
pub fn reply_to_status(
    author_jid: String,
    status_msg: &oxidezap_core::ChatMessage,
    reply_text: String,
    cx: &mut App,
) {
    let trimmed = reply_text.trim();
    if trimmed.is_empty() || author_jid.is_empty() || author_jid == "me" {
        return;
    }
    let preview = status_msg
        .media
        .as_ref()
        .and_then(|m| m.caption.clone().filter(|c| !c.trim().is_empty()))
        .unwrap_or_else(|| {
            if !status_msg.content.trim().is_empty() {
                status_msg.content.clone()
            } else {
                "Status".to_string()
            }
        });
    let quoted = oxidezap_core::QuotedMessage {
        remote_jid: Some(oxidezap_core::STATUS_BROADCAST_JID.to_string()),
        message_id: status_msg.id.clone(),
        sender: status_msg.sender.clone(),
        sender_name: status_msg
            .sender_name
            .clone()
            .unwrap_or_else(|| "Contact".to_string()),
        preview,
        kind: None,
        thumbnail: None,
        duration_secs: status_msg.media.as_ref().and_then(|m| m.duration_secs),
        is_animated: status_msg.media.as_ref().is_some_and(|m| m.is_animated),
    };
    send_text(author_jid, trimmed.to_string(), Some(quoted), cx);
}

pub fn retry_status_page(cx: &mut App) {
    let Some(before) = stores::status(cx)
        .read(cx)
        .failed_page()
        .map(|page| page.cloned())
    else {
        return;
    };
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        request_messages(
            &client,
            oxidezap_core::STATUS_BROADCAST_JID.into(),
            before,
            cx,
        );
    }
}

/// Request the latest statuses once any current sequence of pages has settled.
pub fn reload_status_messages(cx: &mut App) {
    if let Some(client) = stores::session(cx).read(cx).client_arc()
        && !stores::status(cx).update(cx, |s, _| s.defer_status_refresh())
    {
        request_messages(
            &client,
            oxidezap_core::STATUS_BROADCAST_JID.to_string(),
            None,
            cx,
        );
    }
}

/// Optimistically mark status messages watched and send the receipt to the daemon.
pub fn mark_status_watched(message_ids: Vec<String>, cx: &mut App) {
    if message_ids.is_empty() {
        return;
    }
    stores::status(cx).update(cx, |st, cx| st.mark_watched(&message_ids, cx));
    if let Some(client) = stores::session(cx).read(cx).client_arc() {
        client.mark_status_watched(message_ids);
    }
}

/// Persist status privacy option and target JID list to the daemon.
pub fn save_status_privacy(
    option: stores::StatusPrivacyOption,
    user_jids: Vec<String>,
    cx: &mut App,
) {
    let status = stores::status(cx);
    let Some(generation) = status.update(cx, |st, cx| st.begin_privacy_save(cx)) else {
        return;
    };
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        status.update(cx, |st, cx| st.finish_privacy_save(generation, None, cx));
        return;
    };
    let rx = client.set_status_privacy(option.daemon_mode().to_string(), user_jids.clone());
    cx.spawn(async move |cx| {
        let confirmed = matches!(rx.await, Ok(Ok(()))).then_some((option, user_jids));
        cx.update(|cx| {
            status.update(cx, |st, cx| {
                st.finish_privacy_save(generation, confirmed, cx)
            })
        });
    })
    .detach();
}

/// Publish a text status (or send as a post into a selected owned/admin channel).
pub fn publish_text_status(
    text: String,
    target: PostTarget,
    background_argb: Option<u32>,
    font: Option<i32>,
    cx: &mut App,
) {
    let trimmed = text.trim().to_string();
    if trimmed.is_empty() {
        return;
    }
    if let PostTarget::Channel(ch) = target {
        send_text(ch, trimmed, None, cx);
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    // Pass empty explicit recipients so the session resolves WhatsApp's synced
    // `status_privacy` audience cleanly — matching `oxidezap-cli send status`.
    let generation = stores::status(cx).read(cx).account_generation();
    let rx = client.publish_status(trimmed, Vec::new(), background_argb, font);
    cx.spawn(async move |cx| {
        if let Ok(Ok(())) = rx.await {
            cx.update(|cx| {
                if stores::status(cx).read(cx).account_generation() == generation {
                    reload_status_messages(cx);
                }
            });
        }
    })
    .detach();
}

/// Reshare an active status update onto My status with `RESHARED_FROM_POST`.
pub fn reshare_status(status_id: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let status = stores::status(cx);
    let generation = status.read(cx).account_generation();
    let slide = status
        .read(cx)
        .viewer()
        .filter(|v| v.message_id == status_id)
        .map(|v| v.slide_seq);
    let rx = client.reshare_status(oxidezap_core::STATUS_BROADCAST_JID.to_string(), status_id);
    cx.spawn(async move |cx| {
        if let Ok(Ok(())) = rx.await {
            cx.update(|cx| {
                if status.read(cx).account_generation() != generation {
                    return;
                }
                if slide.is_some() && status.read(cx).viewer().map(|v| v.slide_seq) == slide {
                    status.update(cx, |st, cx| {
                        st.update_viewer(
                            |v| v.reply_toast = Some(crate::tr!(StatusReshared).to_string()),
                            cx,
                        );
                    });
                }
                reload_status_messages(cx);
            });
        }
    })
    .detach();
}

/// Fetch per-user viewers (read/played receipts) for one of our own status updates.
pub fn load_status_viewers(status_id: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let generation = stores::status(cx).read(cx).account_generation();
    let msg_id = status_id.clone();
    let rx =
        client.get_message_receipts(oxidezap_core::STATUS_BROADCAST_JID.to_string(), status_id);
    cx.spawn(async move |cx| {
        if let Ok(Ok((receipts, _reactions))) = rx.await {
            let viewers: Vec<oxidezap_ipc::wire::dto::MessageReceiptDto> = receipts
                .into_iter()
                .filter(|r| {
                    let s = r.status.to_ascii_lowercase();
                    s == "read" || s == "played"
                })
                .collect();
            cx.update(|cx| {
                stores::status(cx).update(cx, |st, cx| {
                    if st.account_generation() == generation {
                        st.apply_status_viewers(msg_id, viewers, cx);
                    }
                });
            });
        }
    })
    .detach();
}

/// Publish one or more photos/videos as status updates (or to a selected channel).
pub fn publish_media_status(
    items: Vec<stores::PickedStatusMedia>,
    caption: String,
    target: PostTarget,
    cx: &mut App,
) {
    if items.is_empty() {
        return;
    }
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let cap = {
        let t = caption.trim();
        (!t.is_empty()).then(|| t.to_string())
    };
    if let PostTarget::Channel(ch) = target {
        for (idx, item) in items.into_iter().enumerate() {
            let local_id = format!("st_ch_{}_{}", wacore::time::now_millis(), idx);
            let file = crate::session::Attachment {
                kind: item.kind,
                bytes: (*item.bytes).clone(),
                mime_type: item.mime_type,
                file_name: item.file_name,
                caption: if idx == 0 { cap.clone() } else { None },
            };
            client.send_media_message(&ch, file, local_id, None);
        }
        return;
    }
    // Pass empty explicit recipients so the session uses WhatsApp's synced
    // `status_privacy` audience cleanly — matching `oxidezap-cli send status`.
    let generation = stores::status(cx).read(cx).account_generation();
    let mut rxs = Vec::with_capacity(items.len());
    for (idx, item) in items.into_iter().enumerate() {
        let file = crate::session::Attachment {
            kind: item.kind,
            bytes: (*item.bytes).clone(),
            mime_type: item.mime_type,
            file_name: item.file_name,
            caption: if idx == 0 { cap.clone() } else { None },
        };
        rxs.push(client.publish_status_media(file, Vec::new()));
    }
    cx.spawn(async move |cx| {
        let mut any_ok = false;
        for rx in rxs {
            if let Ok(Ok(())) = rx.await {
                any_ok = true;
            }
        }
        if any_ok {
            cx.update(|cx| {
                if stores::status(cx).read(cx).account_generation() == generation {
                    reload_status_messages(cx);
                }
            });
        }
    })
    .detach();
}

/// Open the native/browser media picker for photos & videos and launch the Status Media Composer.
pub fn pick_status_media_and_open_composer(for_channel: bool, cx: &mut App) {
    let account = stores::session(cx).read(cx).active_account();
    let Some(ticket) = stores::status(cx).update(cx, |st, cx| {
        if st.resume_post(cx) {
            None
        } else {
            Some(st.begin_media_pick())
        }
    }) else {
        return;
    };
    let pick_fut = crate::platform::picker::choose_category(
        cx,
        crate::platform::picker::AttachmentCategory::PhotosVideos,
    );
    cx.spawn(async move |cx| {
        if let Ok(chosen) = pick_fut.await
            && !chosen.files.is_empty()
        {
            let items: Vec<stores::PickedStatusMedia> = chosen
                .files
                .into_iter()
                .map(|p| stores::PickedStatusMedia {
                    file_name: p.file_name,
                    mime_type: p.mime_type,
                    kind: p.kind,
                    bytes: Arc::new(p.bytes),
                    filter: stores::StatusMediaFilter::None,
                    rotation_quarters: 0,
                    text_overlay: String::new(),
                    hd: false,
                })
                .collect();
            cx.update(|cx| {
                if stores::session(cx).read(cx).active_account() != account {
                    return;
                }
                stores::status(cx).update(cx, |st, cx| {
                    if st.accept_media_pick(ticket) {
                        st.open_media_composer(for_channel, items, cx);
                    }
                });
            });
        }
    })
    .detach();
}

/// Follow/subscribe to a WhatsApp channel with optimistic UI update.
pub fn join_channel(jid: String, cx: &mut App) {
    log::info!("[channels] join_channel jid={jid}");
    stores::chats(cx).update(cx, |c, cx| c.apply_channel_following(&jid, true, cx));
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let log_jid = jid.clone();
    let rx = client.join_channel(jid);
    cx.spawn(async move |_cx| match rx.await {
        Ok(Ok(())) => log::info!("[channels] join_channel ok jid={log_jid}"),
        Ok(Err(e)) => log::warn!("[channels] join_channel failed jid={log_jid}: {}", e.detail),
        Err(_) => log::warn!("[channels] join_channel cancelled jid={log_jid}"),
    })
    .detach();
}

/// Unfollow/unsubscribe from a WhatsApp channel with optimistic UI update.
pub fn leave_channel(jid: String, cx: &mut App) {
    log::info!("[channels] leave_channel jid={jid}");
    stores::chats(cx).update(cx, |c, cx| c.apply_channel_following(&jid, false, cx));
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let log_jid = jid.clone();
    let rx = client.leave_channel(jid);
    cx.spawn(async move |_cx| match rx.await {
        Ok(Ok(())) => log::info!("[channels] leave_channel ok jid={log_jid}"),
        Ok(Err(e)) => log::warn!(
            "[channels] leave_channel failed jid={log_jid}: {}",
            e.detail
        ),
        Err(_) => log::warn!("[channels] leave_channel cancelled jid={log_jid}"),
    })
    .detach();
}

/// Mute or unmute a WhatsApp channel (`@newsletter`) with optimistic UI update.
pub fn set_channel_mute(jid: String, muted: bool, cx: &mut App) {
    log::info!("[channels] set_channel_mute jid={jid} muted={muted}");
    let until = muted.then(|| oxidezap_core::time::now_utc() + chrono::Duration::days(3650));
    stores::chats(cx).update(cx, |c, cx| c.apply_chat_muted(&jid, until, cx));
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let log_jid = jid.clone();
    let rx = client.set_channel_mute(jid, muted);
    cx.spawn(async move |_cx| match rx.await {
        Ok(Ok(())) => log::info!("[channels] set_channel_mute ok jid={log_jid} muted={muted}"),
        Ok(Err(e)) => log::warn!(
            "[channels] set_channel_mute failed jid={log_jid}: {}",
            e.detail
        ),
        Err(_) => log::warn!("[channels] set_channel_mute cancelled jid={log_jid}"),
    })
    .detach();
}

/// Delete a WhatsApp channel owned by this account.
pub fn delete_channel(jid: String, cx: &mut App) {
    log::info!("[channels] delete_channel jid={jid}");
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let target = jid.clone();
    let rx = client.delete_channel(jid);
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(())) => {
            log::info!("[channels] delete_channel ok jid={target}");
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| c.apply_chat_removed(&target, cx));
            });
        }
        Ok(Err(e)) => log::warn!(
            "[channels] delete_channel failed jid={target}: {}",
            e.detail
        ),
        Err(_) => log::warn!("[channels] delete_channel cancelled jid={target}"),
    })
    .detach();
}

/// Update channel name, description, or reaction mode (`ALL` | `BASIC` | `NONE`).
pub fn update_channel(
    jid: String,
    name: Option<String>,
    description: Option<String>,
    reaction_codes: Option<String>,
    cx: &mut App,
) {
    log::info!(
        "[channels] update_channel jid={jid} name={:?} has_desc={} reaction_codes={:?}",
        name,
        description.is_some(),
        reaction_codes
    );
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let log_jid = jid.clone();
    let rx = client.update_channel(jid, name, description, reaction_codes);
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(updated)) => {
            log::info!("[channels] update_channel ok jid={log_jid}");
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.apply_channel_updated(updated, cx);
                });
            });
        }
        Ok(Err(e)) => log::warn!(
            "[channels] update_channel failed jid={log_jid}: {}",
            e.detail
        ),
        Err(_) => log::warn!("[channels] update_channel cancelled jid={log_jid}"),
    })
    .detach();
}

/// Invite a contact to become a channel admin.
pub fn invite_channel_admin(
    channel_jid: String,
    user_jid: String,
    caption: Option<String>,
    cx: &mut App,
) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.invite_channel_admin(channel_jid, user_jid, caption);
    cx.spawn(async move |_cx| {
        let _ = rx.await;
    })
    .detach();
}

/// Revoke a pending channel admin invite.
pub fn revoke_channel_admin_invite(channel_jid: String, user_jid: String, cx: &mut App) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.revoke_channel_admin_invite(channel_jid, user_jid);
    cx.spawn(async move |_cx| {
        let _ = rx.await;
    })
    .detach();
}

/// Load channel admin count, admins, and pending invites into a callback.
pub fn load_channel_admin_info(
    channel_jid: String,
    on_loaded: impl FnOnce(crate::session::ChannelAdminInfoPayload, &mut App) + 'static,
    cx: &mut App,
) {
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.get_channel_admin_info(channel_jid);
    cx.spawn(async move |cx| {
        if let Ok(Ok(info)) = rx.await {
            cx.update(|cx| on_loaded(info, cx));
        }
    })
    .detach();
}

/// Discover recommended or searched WhatsApp channels, optionally filtered by country ISO code.
pub fn discover_channels(
    query: Option<String>,
    view: Option<String>,
    country_code: Option<String>,
    limit: u32,
    on_loaded: impl FnOnce(Vec<oxidezap_core::Chat>, &mut App) + 'static,
    cx: &mut App,
) {
    log::info!(
        "[channels] discover_channels query={:?} view={:?} country={:?} limit={}",
        query,
        view,
        country_code,
        limit
    );
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        log::warn!("[channels] discover_channels skipped: no client");
        return;
    };
    let rx = client.discover_channels(query, view, country_code, limit);
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(channels)) => {
            log::info!(
                "[channels] discover_channels returned {} channels",
                channels.len()
            );
            let client_av = client.clone();
            cx.update(|cx| {
                let demands: Vec<oxidezap_core::AvatarDemand> = {
                    let cs = stores::chats(cx).read(cx);
                    channels
                        .iter()
                        .filter(|c| cs.avatar_key_for_sender(&c.jid).is_none())
                        .map(|c| oxidezap_core::AvatarDemand {
                            jid: c.jid.clone(),
                            known_picture_id: None,
                            cache_key: None,
                            need_bytes: true,
                            cache_miss: false,
                        })
                        .collect()
                };
                if !demands.is_empty() {
                    log::info!(
                        "[channels] requesting {} avatars for discovered channels",
                        demands.len()
                    );
                    client_av.ensure_avatars(demands);
                }
                on_loaded(channels, cx);
            });
        }
        Ok(Err(e)) => log::warn!("[channels] discover_channels failed: {}", e.detail),
        Err(_) => log::warn!("[channels] discover_channels cancelled"),
    })
    .detach();
}

/// Create a new WhatsApp channel, store it locally, and select it.
pub fn create_channel(
    name: String,
    description: Option<String>,
    on_created: impl FnOnce(oxidezap_core::Chat, &mut App) + 'static,
    cx: &mut App,
) {
    log::info!(
        "[channels] create_channel name={:?} has_desc={}",
        name,
        description.is_some()
    );
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    let rx = client.create_channel(name, description, None);
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(created)) => {
            let jid = created.jid.clone();
            log::info!("[channels] create_channel ok jid={jid}");
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.apply_channel_updated(created.clone(), cx);
                });
                select_chat(Some(jid), cx);
                on_created(created, cx);
            });
        }
        Ok(Err(e)) => log::warn!("[channels] create_channel failed: {}", e.detail),
        Err(_) => log::warn!("[channels] create_channel cancelled"),
    })
    .detach();
}

/// Preview an unfollowed channel: upsert metadata, select it, and load recent posts.
pub fn preview_channel(channel: oxidezap_core::Chat, cx: &mut App) {
    let jid = channel.jid.clone();
    let followers = channel
        .channel_info
        .as_ref()
        .map_or(0, |i| i.subscriber_count);
    log::info!(
        "[channels] preview_channel jid={jid} name={:?} followers={followers}",
        channel.name
    );
    stores::chats(cx).update(cx, |c, cx| c.upsert_preview_channel(channel, cx));
    stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(jid.clone()), cx));
    let Some(client) = stores::session(cx).read(cx).client_arc() else {
        return;
    };
    client.ensure_avatars(vec![oxidezap_core::AvatarDemand {
        jid: jid.clone(),
        known_picture_id: None,
        cache_key: None,
        need_bytes: true,
        cache_miss: false,
    }]);
    let log_jid = jid.clone();
    let rx = client.load_channel_messages(jid.clone(), 25, None);
    cx.spawn(async move |cx| match rx.await {
        Ok(Ok(messages)) => {
            log::info!(
                "[channels] preview_channel loaded {} posts for jid={log_jid}",
                messages.len()
            );
            cx.update(|cx| {
                stores::timeline(cx).update(cx, |tl, cx| {
                    tl.apply_messages_page(jid, messages, None, cx);
                });
            });
        }
        Ok(Err(e)) => log::warn!(
            "[channels] preview_channel messages failed jid={log_jid}: {}",
            e.detail
        ),
        Err(_) => log::warn!("[channels] preview_channel messages cancelled jid={log_jid}"),
    })
    .detach();
}

#[cfg(test)]
mod phone_tests {
    use super::*;
    use oxidezap_core::fixtures;
    use stores::ChatListSubPage::{DialNumber, PhoneNumber};

    #[gpui::test]
    fn a_disconnected_privacy_save_preserves_the_confirmed_audience(cx: &mut gpui::TestAppContext) {
        use stores::StatusPrivacyOption::{MyContacts, OnlyShareWith};
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let status = stores::status(cx);
            status.update(cx, |s, cx| {
                s.set_privacy_selection(MyContacts, Vec::new(), cx);
                s.open_privacy_picker(OnlyShareWith, cx);
                s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            });
            save_status_privacy(OnlyShareWith, vec![fixtures::PEER.into()], cx);
            assert_eq!(status.read(cx).privacy_mode(), Some(MyContacts));
            assert_eq!(status.read(cx).privacy_picker_mode(), Some(OnlyShareWith));
            assert_eq!(
                status.read(cx).privacy_picker_draft(),
                &[fixtures::PEER.to_string()]
            );
        });
    }

    #[gpui::test]
    fn locked_remote_cancel_clears_progress_without_navigating(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            request.await_call("dial".into(), fixtures::PEER.into(), cx);
            let mut state = oxidezap_core::CallState::default();
            state.set_outgoing(oxidezap_core::OutgoingCall::new(
                "dial",
                fixtures::PEER.into(),
                "test".into(),
                false,
            ));
            stores::ui(cx).update(cx, |ui, cx| {
                ui.enable_app_lock("test".into(), cx);
                ui.lock_app(cx);
            });
            reconcile_dial(&state, &Default::default(), cx);
            assert!(chats.read(cx).phone_check_status().is_none());
            assert_eq!(chats.read(cx).sub_page(), DialNumber);
        });
    }

    #[gpui::test]
    fn editing_does_not_forget_a_submitted_dial(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            request.await_call("dial".into(), fixtures::PEER.into(), cx);
            cancel_phone_lookup(cx);
            assert_eq!(
                chats.read(cx).phone_check_status(),
                Some(crate::tr!(Calling))
            );
            complete_dial("dial", Ok(()), cx);
            assert_eq!(
                stores::nav(cx).read(cx).active_page(),
                stores::NavPage::Calls
            );
        });
    }

    #[gpui::test]
    fn remote_cancel_releases_a_matching_dial_but_rename_does_not(cx: &mut gpui::TestAppContext) {
        use oxidezap_core::{CallState, OutgoingCall};
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            let mut state = CallState::default();
            state.set_outgoing(OutgoingCall::new(
                "dial",
                fixtures::PEER.into(),
                "test".into(),
                false,
            ));
            request.await_call("dial".into(), fixtures::PEER.into(), cx);
            let mut renamed = state.clone();
            renamed.update_outgoing_call_id("dial", "server".into(), false);
            reconcile_dial(&state, &renamed, cx);
            assert!(dial_in_progress(cx));
            reconcile_dial(&renamed, &CallState::default(), cx);
            assert!(!dial_in_progress(cx));
            assert_ne!(
                chats.read(cx).phone_check_status(),
                Some(crate::tr!(Calling))
            );
            dial_failed(Some("dial"), fixtures::PEER, "device unavailable", cx);
            assert_eq!(
                chats.read(cx).phone_check_status(),
                Some("device unavailable")
            );
        });
    }

    #[gpui::test]
    fn a_late_start_cannot_navigate_after_renamed_dial_cancellation(cx: &mut gpui::TestAppContext) {
        use oxidezap_core::{CallState, OutgoingCall};
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            let mut initial = CallState::default();
            initial.set_outgoing(OutgoingCall::new(
                "dial",
                fixtures::PEER.into(),
                "test".into(),
                false,
            ));
            let mut renamed = initial.clone();
            renamed.update_outgoing_call_id("dial", "server".into(), false);
            for local in [false, true] {
                request.await_call("dial".into(), fixtures::PEER.into(), cx);
                reconcile_dial(&initial, &renamed, cx);
                if local {
                    cancel_dial("server", cx);
                } else {
                    reconcile_dial(&renamed, &CallState::default(), cx);
                }
                complete_dial("dial", Ok(()), cx);
                assert_eq!(chats.read(cx).sub_page(), DialNumber);
                assert_eq!(
                    stores::nav(cx).read(cx).active_page(),
                    stores::NavPage::Chats
                );
                assert!(!dial_in_progress(cx));
            }
        });
    }

    #[gpui::test]
    fn dial_waits_for_its_own_confirmation_and_can_retry(cx: &mut gpui::TestAppContext) {
        use oxidezap_core::UiEvent;
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            let started = |id: &str| UiEvent::OutgoingCallStarted {
                recipient_jid: fixtures::PEER.into(),
                call_id: "server".into(),
                placeholder_id: id.into(),
                is_video: false,
            };
            request.await_call("first".into(), fixtures::PEER.into(), cx);
            daemon_pump::dispatch_ui_event(started("other"), cx);
            assert_eq!(chats.read(cx).sub_page(), DialNumber);
            daemon_pump::dispatch_ui_event(
                UiEvent::OutgoingCallFailed {
                    recipient_jid: fixtures::PEER.into(),
                    placeholder_id: Some("first".into()),
                    error: "device unavailable".into(),
                },
                cx,
            );
            assert_eq!(chats.read(cx).sub_page(), DialNumber);
            assert_eq!(
                chats.read(cx).phone_check_status(),
                Some("device unavailable")
            );
            request.await_call("second".into(), fixtures::PEER.into(), cx);
            daemon_pump::dispatch_ui_event(
                UiEvent::OutgoingCallFailed {
                    recipient_jid: fixtures::PEER.into(),
                    placeholder_id: Some("first".into()),
                    error: "stale".into(),
                },
                cx,
            );
            assert_eq!(
                chats.read(cx).phone_check_status(),
                Some(crate::tr!(Calling))
            );
            daemon_pump::dispatch_ui_event(started("first"), cx);
            assert_eq!(chats.read(cx).sub_page(), DialNumber);
            daemon_pump::dispatch_ui_event(started("second"), cx);
            assert_eq!(
                stores::nav(cx).read(cx).active_page(),
                stores::NavPage::Calls
            );
            assert!(chats.read(cx).phone_check_status().is_none());
        });
    }

    #[gpui::test]
    fn disconnected_lookup_clears_the_progress_label(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            phone_status(crate::tr!(Connecting), cx);
            daemon_pump::dispatch_ui_event(
                oxidezap_core::UiEvent::Disconnected("offline".into()),
                cx,
            );
            assert!(stores::chats(cx).read(cx).phone_check_status().is_none());
        });
    }

    #[gpui::test]
    fn dial_pad_and_new_chat_have_distinct_scoped_actions(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| s.push_sub_page(DialNumber, cx));
            let request = PhoneRequest::current(cx).unwrap();
            assert!(request.dial);
            chats.update(cx, |s, cx| {
                s.pop_sub_page(cx);
                s.push_sub_page(DialNumber, cx);
            });
            assert_ne!(Some(request), PhoneRequest::current(cx));
            request.finish(fixtures::PEER.into(), cx);
            assert!(chats.read(cx).chat_by_jid(fixtures::PEER).is_none());
            PhoneRequest::current(cx)
                .unwrap()
                .finish(fixtures::PEER.into(), cx);
            assert_eq!(
                chats.read(cx).phone_check_status(),
                Some(crate::tr!(CallUnavailableNow))
            );
            assert!(chats.read(cx).selected_jid().is_none());
            chats.update(cx, |s, cx| s.push_sub_page(PhoneNumber, cx));
            let chat = PhoneRequest::current(cx).unwrap();
            assert!(!chat.dial);
            chat.finish(fixtures::PEER.into(), cx);
            assert!(chats.read(cx).chat_by_jid(fixtures::PEER).is_some());
            assert_eq!(chats.read(cx).selected_jid(), Some(fixtures::PEER));
            assert!(PhoneRequest::current(cx).is_none());
        });
    }
}
