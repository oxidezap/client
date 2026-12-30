use gpui::{App, SystemNotification};
use oxidezap_core::{ChatMessage, OpenChatChoice, SendIntent};

use super::{HooksRuntime, daemon_sync};
use crate::stores::{self, NavPage, nav::LinkIssue};

pub fn visible(jid: &str, cx: &App) -> bool {
    stores::nav(cx).read(cx).active_page() != NavPage::Channels && timeline_visible(jid, cx)
}

pub fn timeline_visible(jid: &str, cx: &App) -> bool {
    let nav = stores::nav(cx);
    let nav = nav.read(cx);
    let status = stores::status(cx);
    let status = status.read(cx);
    let chats = stores::chats(cx);
    let chats = chats.read(cx);
    cx.global::<HooksRuntime>().focused
        && chats.hydrated()
        && chats.selected_jid() == Some(jid)
        && chats.chat_by_jid(jid).is_some()
        && match nav.active_page() {
            NavPage::Chats | NavPage::Archived | NavPage::Communities => true,
            NavPage::Channels => jid.ends_with("@newsletter"),
            _ => false,
        }
        && !stores::calls(cx).read(cx).calls.is_busy()
        && !nav.is_media_modal_open()
        && !nav.viewer_open()
        && !stores::ui(cx).read(cx).is_app_locked()
        && status.viewer().is_none()
        && status.composer().is_none()
        && status.privacy_picker_mode().is_none()
}

pub fn read_visible(cx: &mut App) {
    if let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned) {
        daemon_sync::mark_active_chat_read(&jid, None, cx);
    }
}

pub fn bring_forward(cx: &mut App) {
    if let Some(handle) = cx.global::<HooksRuntime>().window {
        cx.activate(true);
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| window.activate_window());
        });
    }
}

fn open(jid: String, text: Option<String>, cx: &mut App) {
    bring_forward(cx);
    stores::status(cx).update(cx, |st, cx| {
        st.close_viewer(cx);
        st.suspend_drafts(cx);
    });
    stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Chats, cx));
    stores::chats(cx).update(cx, |c, cx| {
        c.reset_sub_pages(cx);
        c.ensure_chat(&jid, cx);
    });
    if let Some(text) = text.filter(|s| !s.is_empty()) {
        stores::timeline(cx).update(cx, |t, cx| {
            let old = t.draft_for(&jid);
            let combined = if old.trim().is_empty() {
                text
            } else {
                format!("{old}\n{text}")
            };
            t.set_draft(&jid, combined, cx);
        });
    }
    daemon_sync::select_chat(Some(jid), cx);
}

pub fn queue_link(intent: SendIntent, cx: &mut App) {
    cx.global_mut::<HooksRuntime>()
        .pending_links
        .push_back(intent);
    retry_link(cx);
}

fn fail_link(issue: LinkIssue, cx: &mut App) {
    let rt = cx.global_mut::<HooksRuntime>();
    if let Some(link) = rt.pending_links.pop_front()
        && issue == LinkIssue::Retry
    {
        rt.failed_links.push_back(link);
    }
    stores::nav(cx).update(cx, |nav, cx| nav.report_link_issue(issue, cx));
}

pub fn resume_links(cx: &mut App) {
    let rt = cx.global_mut::<HooksRuntime>();
    rt.pending_links.append(&mut rt.failed_links);
    stores::nav(cx).update(cx, |nav, cx| nav.clear_link_issue(LinkIssue::Retry, cx));
    retry_link(cx);
}

pub fn dismiss_issue(cx: &mut App) {
    let Some(issue) = stores::nav(cx).read(cx).link_issue() else {
        return;
    };
    if issue == LinkIssue::Retry {
        let rt = cx.global_mut::<HooksRuntime>();
        rt.failed_links.pop_front();
        if !rt.failed_links.is_empty() {
            return;
        }
    }
    stores::nav(cx).update(cx, |nav, cx| nav.clear_link_issue(issue, cx));
}

pub fn retry_link(cx: &mut App) {
    if cx.global::<HooksRuntime>().link_lookup.is_some() || !stores::chats(cx).read(cx).hydrated() {
        return;
    }
    while let Some(intent) = cx.global::<HooksRuntime>().pending_links.front() {
        let phone = intent.phone.clone();
        if let OpenChatChoice::Existing(jid) = stores::chats(cx).read(cx).link_choice(&phone, None)
        {
            let text = cx
                .global_mut::<HooksRuntime>()
                .pending_links
                .pop_front()
                .and_then(|i| i.text);
            open(jid, text, cx);
            continue;
        }
        let session = stores::session(cx);
        let session = session.read(cx);
        let Some(client) = session.client_arc() else {
            return;
        };
        if !matches!(session.app_state(), oxidezap_core::AppState::Connected) {
            return;
        }
        let reply = client.check_contact(phone.clone());
        let task = cx.spawn(async move |cx| {
            let result = reply.await;
            cx.update(|cx| {
                cx.global_mut::<HooksRuntime>().link_lookup = None;
                match result {
                    Ok(Ok(checked)) if checked.phone == phone => {
                        match stores::chats(cx)
                            .read(cx)
                            .link_choice(&phone, Some(&checked))
                        {
                            OpenChatChoice::Existing(jid) | OpenChatChoice::New(jid) => {
                                let text = cx
                                    .global_mut::<HooksRuntime>()
                                    .pending_links
                                    .pop_front()
                                    .and_then(|i| i.text);
                                open(jid, text, cx);
                            }
                            OpenChatChoice::NotOnWhatsApp => fail_link(LinkIssue::Unregistered, cx),
                            OpenChatChoice::NeedsLookup => fail_link(LinkIssue::Retry, cx),
                        }
                    }
                    Ok(Err(failure)) if !failure.retryable => fail_link(LinkIssue::Failed, cx),
                    _ => fail_link(LinkIssue::Retry, cx),
                }
                retry_link(cx);
            });
        });
        cx.global_mut::<HooksRuntime>().link_lookup = Some(task);
        break;
    }
}

fn alert_allowed(allowed: bool, unread: bool, visible: bool, muted: bool) -> bool {
    allowed && unread && !visible && !muted
}

pub fn notify(
    jid: &str,
    message: &ChatMessage,
    allowed: bool,
    title: Option<String>,
    cx: &mut App,
) {
    let Some(chat) = stores::chats(cx).read(cx).chat_by_jid(jid) else {
        return;
    };
    if !alert_allowed(
        allowed,
        message.is_unread_incoming(),
        visible(jid, cx),
        crate::utils::mute_active(chat.muted_until, oxidezap_core::time::now_utc()),
    ) || stores::ui(cx).read(cx).is_app_locked()
    {
        return;
    }
    let rt = cx.global_mut::<HooksRuntime>();
    let key = (jid.to_string(), message.id.clone(), message.sender.clone());
    if rt.alerts.contains_key(&key) {
        return;
    }
    rt.alert_seq = rt.alert_seq.wrapping_add(1);
    let tag = format!("oxidezap-{}-{}", wacore::time::now_millis(), rt.alert_seq);
    rt.alerts.insert(key, tag.clone());
    if rt.alerts.len() > 256 {
        rt.alerts.shift_remove_index(0);
    }
    let title = title.unwrap_or_else(|| chat.name.clone());
    let body = if chat.is_group {
        format!("{}: {}", message.author_label(), message.preview_text())
    } else {
        message.preview_text()
    };
    let cache = stores::session(cx)
        .read(cx)
        .client_arc()
        .map(|c| c.media_cache());
    let avatar = chat.avatar_cache_key.clone();
    if !crate::platform::show_notification_with_avatar(&tag, &title, &body, move || {
        cache.as_ref()?.read(avatar.as_deref()?).ok()
    }) {
        cx.show_system_notification(SystemNotification {
            tag: tag.into(),
            title: title.into(),
            body: body.into(),
            actions: Vec::new(),
        });
    }
}

pub fn activate(tag: &str, cx: &mut App) {
    let jid = cx
        .global::<HooksRuntime>()
        .alerts
        .iter()
        .find(|(_, stored)| stored.as_str() == tag)
        .map(|((jid, _, _), _)| jid.clone());
    if let Some(jid) = jid {
        open(jid, None, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::fixtures;

    #[gpui::test]
    fn each_terminal_link_failure_gets_its_own_notice(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            for (phone, issue) in [
                ("10000000001", LinkIssue::Retry),
                ("10000000002", LinkIssue::Unregistered),
                ("10000000003", LinkIssue::Failed),
            ] {
                queue_link(
                    SendIntent {
                        phone: phone.into(),
                        text: None,
                    },
                    cx,
                );
                fail_link(issue, cx);
            }
            resume_links(cx);
            fail_link(LinkIssue::Unregistered, cx);
            for expected in [
                LinkIssue::Unregistered,
                LinkIssue::Failed,
                LinkIssue::Unregistered,
            ] {
                assert_eq!(stores::nav(cx).read(cx).link_issue(), Some(expected));
                dismiss_issue(cx);
            }
            assert!(stores::nav(cx).read(cx).link_issue().is_none());
        });
    }

    #[gpui::test]
    fn failed_retry_waits_behind_the_undismissed_notice(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            for (phone, issue) in [
                ("10000000001", LinkIssue::Retry),
                ("10000000002", LinkIssue::Unregistered),
            ] {
                queue_link(
                    SendIntent {
                        phone: phone.into(),
                        text: None,
                    },
                    cx,
                );
                fail_link(issue, cx);
            }
            resume_links(cx);
            fail_link(LinkIssue::Failed, cx);
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Unregistered)
            );
            dismiss_issue(cx);
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Failed)
            );
        });
    }

    #[gpui::test]
    fn reconnect_keeps_an_unrelated_permanent_notice(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            for (phone, issue) in [
                ("10000000001", LinkIssue::Retry),
                ("10000000002", LinkIssue::Unregistered),
            ] {
                queue_link(
                    SendIntent {
                        phone: phone.into(),
                        text: None,
                    },
                    cx,
                );
                fail_link(issue, cx);
            }
            resume_links(cx);
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Unregistered)
            );
            assert_eq!(cx.global::<HooksRuntime>().pending_links.len(), 1);
        });
    }

    #[gpui::test]
    fn a_failed_lookup_does_not_block_a_known_recipient(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            stores::chats(cx).update(cx, |s, cx| {
                s.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx)
            });
            queue_link(
                SendIntent {
                    phone: "10000000001".into(),
                    text: Some("first".into()),
                },
                cx,
            );
            fail_link(LinkIssue::Retry, cx);
            let phone = fixtures::PEER.split_once('@').unwrap().0;
            queue_link(
                SendIntent {
                    phone: phone.into(),
                    text: Some("second".into()),
                },
                cx,
            );
            assert_eq!(
                stores::timeline(cx).read(cx).draft_for(fixtures::PEER),
                "second"
            );
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Retry)
            );
            dismiss_issue(cx);
            assert!(cx.global::<HooksRuntime>().pending_links.is_empty());
        });
    }

    #[gpui::test]
    fn reconnect_replays_the_pending_link_once(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let phone = fixtures::PEER.split_once('@').unwrap().0;
            queue_link(
                SendIntent {
                    phone: phone.into(),
                    text: Some("retry".into()),
                },
                cx,
            );
            fail_link(LinkIssue::Retry, cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx)
            });
            retry_link(cx);
            assert!(stores::chats(cx).read(cx).selected_jid().is_none());
            super::super::daemon_pump::dispatch_ui_event(oxidezap_core::UiEvent::Connected, cx);
            retry_link(cx);
            assert_eq!(
                stores::timeline(cx).read(cx).draft_for(fixtures::PEER),
                "retry"
            );
            assert!(cx.global::<HooksRuntime>().pending_links.is_empty());
            assert!(stores::nav(cx).read(cx).link_issue().is_none());
        });
    }

    #[gpui::test]
    fn retryable_lookup_keeps_text_and_permanent_error_is_visible(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let phone = fixtures::PEER.split_once('@').unwrap().0;
            queue_link(
                SendIntent {
                    phone: phone.into(),
                    text: Some("keep".into()),
                },
                cx,
            );
            fail_link(LinkIssue::Retry, cx);
            assert_eq!(
                cx.global::<HooksRuntime>()
                    .failed_links
                    .front()
                    .unwrap()
                    .text
                    .as_deref(),
                Some("keep")
            );
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Retry)
            );
            resume_links(cx);
            fail_link(LinkIssue::Unregistered, cx);
            assert!(cx.global::<HooksRuntime>().pending_links.is_empty());
            assert_eq!(
                stores::nav(cx).read(cx).link_issue(),
                Some(LinkIssue::Unregistered)
            );
        });
    }

    #[gpui::test]
    fn external_chat_survives_attach_and_dismisses_status_overlays(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            stores::status(cx).update(cx, |s, cx| {
                s.open_text_composer(false, cx);
                s.open_viewer(fixtures::PEER.into(), "status".into(), 1000, false, cx);
                s.open_privacy_picker(stores::StatusPrivacyOption::OnlyShareWith, cx);
                s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            });
            open(fixtures::PEER.into(), Some("draft".into()), cx);
            stores::chats(cx).update(cx, |c, cx| c.apply_history_loaded(vec![], true, None, cx));
            assert!(
                stores::chats(cx)
                    .read(cx)
                    .chat_by_jid(fixtures::PEER)
                    .is_some()
            );
            let status = stores::status(cx);
            assert!(status.read(cx).composer().is_none());
            assert!(status.read(cx).viewer().is_none());
            assert!(status.read(cx).privacy_picker_mode().is_none());
            assert_eq!(status.read(cx).privacy_picker_draft(), [fixtures::PEER]);
            status.update(cx, |s, cx| s.resume_drafts(cx));
            assert!(status.read(cx).composer().is_some());
            assert_eq!(
                status.read(cx).privacy_picker_mode(),
                Some(stores::StatusPrivacyOption::OnlyShareWith)
            );
            assert_eq!(status.read(cx).privacy_picker_draft(), [fixtures::PEER]);
        });
    }

    #[gpui::test]
    fn hidden_conversations_do_not_suppress_unread_or_alerts(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let jid = fixtures::PEER;
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(jid, 1)], cx);
                c.select_chat(Some(jid.into()), cx);
            });
            assert!(!visible(jid, cx));
            cx.global_mut::<HooksRuntime>().focused = true;
            assert!(visible(jid, cx));
            for page in [
                NavPage::Calls,
                NavPage::Status,
                NavPage::Settings,
                NavPage::Profile,
                NavPage::Channels,
            ] {
                stores::nav(cx).update(cx, |n, cx| n.open_page(page, cx));
                assert!(!visible(jid, cx));
            }
            stores::nav(cx).update(cx, |n, cx| {
                n.open_page(NavPage::Chats, cx);
                n.open_media_modal(cx);
            });
            assert!(!visible(jid, cx));
            assert!(!alert_allowed(false, true, false, false));
            assert!(!alert_allowed(true, true, false, true));
            assert!(alert_allowed(true, true, false, false));
        });
    }

    #[gpui::test]
    fn launch_and_relay_append_to_the_same_draft(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            super::super::init(cx);
            let phone = fixtures::PEER.split_once('@').unwrap().0;
            let intent = |text: &str| SendIntent {
                phone: phone.into(),
                text: Some(text.into()),
            };
            queue_link(intent("one"), cx);
            queue_link(intent("two"), cx);
            assert!(stores::chats(cx).read(cx).selected_jid().is_none());
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx)
            });
            retry_link(cx);

            assert_eq!(
                stores::chats(cx).read(cx).selected_jid(),
                Some(fixtures::PEER)
            );
            assert_eq!(
                stores::timeline(cx).read(cx).draft_for(fixtures::PEER),
                "one\ntwo"
            );
        });
    }
}
