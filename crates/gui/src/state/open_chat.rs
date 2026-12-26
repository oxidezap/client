//! A click-to-chat link, acted on by the window that holds the chats.

use oxidezap_core::{CheckedNumber, OpenChatChoice, SendIntent, open_chat_choice};

use super::ChatOpen;
use super::WhatsAppApp;
use super::notices::Tone;

/// One link intent and where its answer stands.
pub(super) struct PendingOpenChat {
    intent: SendIntent,
    checked: Option<CheckedNumber>,
    checking: bool,
}

impl WhatsAppApp {
    /// Queue a click-to-chat intent for this window to act on.
    pub fn queue_open_chat(&mut self, intent: SendIntent) {
        self.pending_open_chat = Some(PendingOpenChat {
            intent,
            checked: None,
            checking: false,
        });
    }

    /// Act on the queued intent if it can be acted on yet.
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
                cx.spawn(async move |app, cx| match answer.await {
                    Ok(Ok(checked)) => {
                        let _ = app.update(cx, |app, cx| {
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
                        let _ = app.update(cx, |app, _cx| {
                            if let Some(pending) = app.pending_open_chat.as_mut() {
                                pending.checking = false;
                            }
                        });
                    }
                })
                .detach();
            }
        }
    }

    fn take_pending_text(&mut self) -> Option<String> {
        self.pending_open_chat
            .take()
            .and_then(|pending| pending.intent.text)
    }

    /// Open `jid` with the composer holding `text` as a draft.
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
            self.ensure_input_area(window, cx);
            self.select_chat(jid, ChatOpen::ToCompose, window, cx);
            return;
        }
        self.select_chat(jid, ChatOpen::ToCompose, window, cx);
        if let Some(text) = text {
            self.leave_message_edit(window, cx);
            self.ensure_input_area(window, cx);
            if let Some(input_area) = self.input_area.clone() {
                let old = input_area.swap_text("", window, cx);
                let combined = if old.trim().is_empty() {
                    text
                } else {
                    format!("{old}\n{text}")
                };
                input_area.swap_text(&combined, window, cx);
            }
        }
    }
}
