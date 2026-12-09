//! A click-to-chat link, acted on by the window that holds the chats.
//!
//! Two ways an intent arrives: queued by `main` when this process was started
//! by the link itself, and relayed by the daemon when a window was already up
//! and a second process handed the link over instead of opening beside it.
//! Either way the choice is the same one — the chat this window has, an empty
//! one it may open, or a notice that the number is not on WhatsApp — and it is
//! [`open_chat_choice`](oxidezap_core::open_chat_choice)'s to make, because
//! that half needs no window in it.
//!
//! Held until the chat list has hydrated. A fresh window's rows arrive with
//! the first history load, and answering "no such chat" against an empty list
//! would open an empty conversation beside the real one still in flight; the
//! load is also what makes an existing chat findable at all. An intent whose
//! number already has a chat may act sooner — the chat is here, which is the
//! whole question — but a missing one waits for the load before the lookup
//! that decides between a new conversation and a notice.

use oxidezap_core::{CheckedNumber, OpenChatChoice, SendIntent, open_chat_choice};

use super::ChatOpen;
use super::WhatsAppApp;
use super::notices::Tone;

/// One link intent and where its answer stands.
///
/// `checking` is held here rather than in a task handle because the retry
/// that fires on every history load would otherwise ask the daemon the same
/// question again for every load that lands while one is in flight.
pub(super) struct PendingOpenChat {
    intent: SendIntent,
    checked: Option<CheckedNumber>,
    checking: bool,
}

impl WhatsAppApp {
    /// Queue a click-to-chat intent for this window to act on.
    ///
    /// Replaces any intent still pending: the newest click is the one the
    /// person means, and two links in flight would open two conversations
    /// for what was, to them, one gesture repeated.
    pub(crate) fn queue_open_chat(&mut self, intent: SendIntent) {
        self.pending_open_chat = Some(PendingOpenChat {
            intent,
            checked: None,
            checking: false,
        });
    }

    /// Act on the queued intent if it can be acted on yet.
    ///
    /// Deferred through the window handle the way a queued notification
    /// click is: selecting a chat needs the live window, and the events that
    /// retry this — a history load, the relay itself — arrive holding only
    /// the app.
    pub(super) fn retry_pending_open_chat(&mut self, cx: &mut gpui::Context<Self>) {
        if self.pending_open_chat.is_none() {
            return;
        }
        let Some(window) = self.modal_window else {
            return;
        };
        let entity = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = window.update(cx, |_, window, cx| {
                let _ = entity.update(cx, |app, cx| {
                    app.act_on_pending_open_chat(window, cx);
                });
            });
        });
    }

    fn act_on_pending_open_chat(
        &mut self,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        let Some(pending) = self.pending_open_chat.as_ref() else {
            return;
        };
        let phone = pending.intent.phone.clone();
        match open_chat_choice(&self.chats, &phone, pending.checked.as_ref()) {
            OpenChatChoice::Existing(jid) => {
                let text = self.take_pending_text();
                self.open_jid_with_draft(jid, text, window, cx);
            }
            OpenChatChoice::New(jid) => {
                let text = self.take_pending_text();
                self.ensure_chat(&jid);
                self.open_jid_with_draft(jid, text, window, cx);
            }
            OpenChatChoice::NotOnWhatsApp => {
                self.pending_open_chat = None;
                self.notify_user(format!("+{phone} is not on WhatsApp."), Tone::Problem, cx);
            }
            OpenChatChoice::NeedsLookup => {
                if pending.checking || !self.chat_list_hydrated {
                    return;
                }
                let Some(client) = &self.client else {
                    return;
                };
                if let Some(pending) = self.pending_open_chat.as_mut() {
                    pending.checking = true;
                }
                let answer = client.check_contact(phone.clone());
                cx.spawn(async move |app, cx| {
                    match answer.await {
                        Ok(Ok(checked)) => {
                            let _ = app.update(cx, |app, cx| {
                                // A newer click replaced the intent while this
                                // answer was in flight; its answer is not the
                                // newer intent's to spend.
                                if let Some(pending) = app.pending_open_chat.as_mut()
                                    && pending.intent.phone == checked.phone
                                {
                                    pending.checked = Some(checked);
                                }
                                if let Some(pending) = app.pending_open_chat.as_mut() {
                                    pending.checking = false;
                                }
                                app.retry_pending_open_chat(cx);
                            });
                        }
                        Ok(Err(failure)) => {
                            let _ = app.update(cx, |app, cx| {
                                // As with the answer above: a failure for a
                                // replaced intent says nothing about the one
                                // now queued.
                                if app
                                    .pending_open_chat
                                    .as_ref()
                                    .is_none_or(|pending| pending.intent.phone != phone)
                                {
                                    return;
                                }
                                app.pending_open_chat = None;
                                app.notify_user(
                                    super::notices::what_went_wrong(
                                        "That number could not be checked",
                                        &failure,
                                    ),
                                    Tone::Problem,
                                    cx,
                                );
                            });
                        }
                        Err(_) => {
                            // The connection went away mid-question. The
                            // intent stays queued and unchecking it lets the
                            // next hydration after a reconnect ask again,
                            // rather than holding the flag forever.
                            let _ = app.update(cx, |app, _cx| {
                                if let Some(pending) = app.pending_open_chat.as_mut() {
                                    pending.checking = false;
                                }
                            });
                        }
                    }
                })
                .detach();
            }
        }
    }

    /// Take the queued intent's text and clear the queue, for the arms that
    /// act on it.
    fn take_pending_text(&mut self) -> Option<String> {
        self.pending_open_chat
            .take()
            .and_then(|pending| pending.intent.text)
    }

    /// Open `jid` with the composer holding `text` as a draft.
    ///
    /// Nothing is sent: the text lands exactly where a person's own typing
    /// lands, behind the same send button. A draft the window already holds
    /// for the chat is kept above the link's line rather than overwritten by
    /// it — the link was clicked by somebody else's site, and the person's
    /// own unsent words outrank it.
    fn open_jid_with_draft(
        &mut self,
        jid: String,
        text: Option<String>,
        window: &mut gpui::Window,
        cx: &mut gpui::Context<Self>,
    ) {
        if self.selected_chat.as_deref() != Some(jid.as_str()) {
            if let Some(text) = &text {
                let combined = match self.drafts.get(&jid) {
                    Some(existing) if !existing.trim().is_empty() => {
                        format!("{existing}\n{text}")
                    }
                    _ => text.clone(),
                };
                self.drafts.insert(jid.clone(), combined);
            }
            // Before selecting, not after: `select_chat` restores the draft
            // only into an input that already exists, and a fresh window
            // started by this very link has none yet. Creating it here is
            // what lets the restore land; creating it afterwards (as the
            // ToCompose focus does) would leave the draft stranded in the
            // map behind a blank composer.
            self.ensure_input_area(window, cx);
            self.select_chat(jid, ChatOpen::ToCompose, window, cx);
            return;
        }
        self.select_chat(jid, ChatOpen::ToCompose, window, cx);
        if let Some(text) = text {
            // The composer may be holding an edit of an old message rather
            // than a draft for a new one: `select_chat` leaves edit mode
            // only when switching chats, so on a reselect the edit is still
            // live and appending here would make the next send rewrite that
            // message. Leaving edit mode first restores the unsent draft
            // the edit displaced, and the link text appends to that.
            self.leave_message_edit(window, cx);
            self.ensure_input_area(window, cx);
            if let Some(input_area) = self.input_area.clone() {
                input_area.update(cx, |view, cx| {
                    let old = view.swap_text("", window, cx);
                    let combined = if old.trim().is_empty() {
                        text
                    } else {
                        format!("{old}\n{text}")
                    };
                    view.swap_text(&combined, window, cx);
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::AppContext as _;
    use oxidezap_core::{Chat, CheckedNumber, SendIntent};

    use super::PendingOpenChat;
    use crate::app::WhatsAppApp;

    fn window_with_app(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::WindowHandle<gpui_component::Root>,
        gpui::Entity<WhatsAppApp>,
    ) {
        let mut app_entity = None;
        let window = cx.open_window(gpui::size(gpui::px(1000.), gpui::px(800.)), |window, cx| {
            let app = cx.new(|cx| {
                let mut app = WhatsAppApp::new(cx);
                app.app_state = oxidezap_core::AppState::Connected;
                app
            });
            app_entity = Some(app.clone());
            gpui_component::Root::new(app, window, cx)
        });
        (window, app_entity.unwrap())
    }

    fn setup(
        cx: &mut gpui::TestAppContext,
    ) -> (
        gpui::WindowHandle<gpui_component::Root>,
        gpui::Entity<WhatsAppApp>,
    ) {
        cx.update(|cx| {
            cx.set_app_identity("org.oxidezap.test", "OxideZap Test");
            gpui_component::init(cx);
            crate::theme::init(cx);
            crate::app::init_app_bindings(cx);
        });
        window_with_app(cx)
    }

    fn intent(phone: &str, text: Option<&str>) -> SendIntent {
        SendIntent {
            phone: phone.into(),
            text: text.map(str::to_owned),
        }
    }

    /// An existing chat is selected at once, link text in its composer as a
    /// draft — and nothing sent: the composer holds the line, the timeline
    /// stays empty.
    #[gpui::test]
    fn an_existing_chat_is_opened_with_the_link_text_as_a_draft(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let jid = "12025550123@s.whatsapp.net";

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.chats.push(Arc::new(Chat::new(jid.into())));
                app.queue_open_chat(intent("12025550123", Some("hi there")));
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(app.selected_chat.as_deref(), Some(jid));
            assert!(app.pending_open_chat.is_none());
        });
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                let input = app.input_area.clone().expect("composer exists");
                input.update(cx, |view, cx| {
                    assert_eq!(view.swap_text("", window, cx), "hi there");
                });
            });
        });
    }

    /// On a fresh window there is no composer yet when the link that started
    /// it is acted on. The draft restore inside `select_chat` only runs into
    /// an existing input, so the input must be created before selecting or
    /// the link text stays stranded in the drafts map behind a blank
    /// composer.
    #[gpui::test]
    fn launch_text_lands_when_no_composer_exists_yet(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let jid = "12025550123@s.whatsapp.net";

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.input_area = None;
                app.chats.push(Arc::new(Chat::new(jid.into())));
                app.queue_open_chat(intent("12025550123", Some("from the link")));
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            assert_eq!(app.read(cx).selected_chat.as_deref(), Some(jid));
        });
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                let input = app.input_area.clone().expect("composer exists");
                input.update(cx, |view, cx| {
                    assert_eq!(view.swap_text("", window, cx), "from the link");
                });
            });
        });
    }

    /// A link for the chat being read, while its composer holds an edit of an
    /// old message, must not append to that edit: send would rewrite the old
    /// message. The edit is left first, restoring the draft it displaced, and
    /// the link text lands after that draft as an ordinary new message.
    #[gpui::test]
    fn link_text_never_appends_to_an_active_edit(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();
        let jid = "12025550123@s.whatsapp.net";

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.chats.push(Arc::new(Chat::new(jid.into())));
                app.selected_chat = Some(jid.into());
                app.ensure_input_area(window, cx);
                let input = app.input_area.clone().expect("composer exists");
                input.update(cx, |view, cx| {
                    view.swap_text("edited old message", window, cx);
                });
                app.edit_draft = Some(crate::app::editing::EditDraft {
                    jid: jid.into(),
                    id: "m1".into(),
                    revision: 1,
                    previous_text: "unsent draft".into(),
                });
                app.queue_open_chat(intent("12025550123", Some("link line")));
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let app = app.read(cx);
            assert!(
                app.edit_draft.is_none(),
                "the edit was left, not appended to"
            );
            assert_eq!(app.selected_chat.as_deref(), Some(jid));
        });
        cx.update(|window, cx| {
            app.update(cx, |app, cx| {
                let input = app.input_area.clone().expect("composer exists");
                input.update(cx, |view, cx| {
                    assert_eq!(view.swap_text("", window, cx), "unsent draft\nlink line");
                });
            });
        });
    }

    /// A number with no chat waits for the history load before it asks
    /// anything: against an empty list "not found" would be a guess.
    #[gpui::test]
    fn a_missing_chat_waits_for_hydration_before_acting(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.queue_open_chat(intent("12025550123", Some("hi")));
                app.retry_pending_open_chat(cx);
                assert!(
                    !app.chat_list_hydrated,
                    "a fresh window has not been told its chats yet"
                );
            });
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.selected_chat.is_none());
            assert!(app.pending_open_chat.is_some(), "the intent is held");
        });

        // The load arrives — empty, because the number has no chat — and the
        // held intent is retried against it. With no session in the test
        // window there is nobody to ask, so it stays held rather than
        // guessing.
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.chat_list_hydrated = true;
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();
        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.selected_chat.is_none());
            assert!(app.pending_open_chat.is_some());
        });
    }

    /// A registered answer opens an empty conversation under the resolved
    /// address — a live-only chat, which a complete store load spares — with
    /// the link text waiting in its composer.
    #[gpui::test]
    fn a_registered_number_opens_an_empty_conversation(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.chat_list_hydrated = true;
                app.pending_open_chat = Some(PendingOpenChat {
                    intent: intent("12025550123", Some("hello")),
                    checked: Some(CheckedNumber {
                        phone: "12025550123".into(),
                        registered: true,
                        jid: Some("12025550123@s.whatsapp.net".into()),
                    }),
                    checking: false,
                });
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let app = app.read(cx);
            assert_eq!(
                app.selected_chat.as_deref(),
                Some("12025550123@s.whatsapp.net")
            );
            let chat = app.chat_named("12025550123@s.whatsapp.net").unwrap();
            assert!(chat.messages.is_empty());
            assert!(!chat.is_from_store(), "a live-only chat, spared by loads");
            assert!(app.pending_open_chat.is_none());
        });
    }

    /// An unregistered answer is a notice naming the number, and no
    /// conversation is opened for it.
    #[gpui::test]
    fn an_unregistered_number_is_a_notice(cx: &mut gpui::TestAppContext) {
        let (window, app) = setup(cx);
        let mut cx = gpui::VisualTestContext::from_window(window.into(), cx);
        cx.run_until_parked();

        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            app.update(cx, |app, cx| {
                app.set_modal_window(window.window_handle());
                app.chat_list_hydrated = true;
                app.pending_open_chat = Some(PendingOpenChat {
                    intent: intent("12025550123", None),
                    checked: Some(CheckedNumber {
                        phone: "12025550123".into(),
                        registered: false,
                        jid: None,
                    }),
                    checking: false,
                });
                app.retry_pending_open_chat(cx);
            });
        });
        cx.run_until_parked();

        cx.read(|cx| {
            let app = app.read(cx);
            assert!(app.selected_chat.is_none());
            assert!(app.chats.is_empty(), "no empty conversation was opened");
            assert!(app.pending_open_chat.is_none());
            assert!(
                app.notices.read(cx).has_problem("12025550123"),
                "the notice names the number"
            );
        });
    }
}
