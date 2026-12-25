//! Editing uses the ordinary composer and applies the result after the daemon
//! has both sent and stored it. Drafts and replies remain scoped to their chat.

use super::{WhatsAppApp, notices};
use gpui::{Context, SharedString, Window};
use oxidezap_core::ChatMessage;

pub struct EditDraft {
    pub jid: String,
    pub id: String,
    pub revision: u64,
    pub previous_text: String,
}

pub fn can_edit_text(message: &ChatMessage, now_ms: i64) -> bool {
    message.is_from_me
        && message.is_text
        && message.status.has_left_this_device()
        && !message.revoked
        && message.media.is_none()
        && message.system.is_none()
        && message.poll.is_none()
        && !message.content.trim().is_empty()
        && now_ms.saturating_sub(message.timestamp.timestamp_millis()) < 15 * 60 * 1_000
}

impl WhatsAppApp {
    pub fn begin_message_edit(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(jid) = self.selected_chat.clone() else {
            return;
        };
        if !self.can_send()
            || self.incoming_files_busy()
            || self.recorder.read(cx).is_recording()
            || self.edit_draft.is_some()
            || self.delete_confirmation.is_some()
            || self
                .pending_message_actions
                .contains(&(jid.clone(), id.to_owned()))
            || self.pending_edits.contains(&(jid.clone(), id.to_owned()))
        {
            return;
        }
        let Some(message) = self
            .find_chat(&jid)
            .and_then(|chat| chat.messages.iter().find(|m| m.id == id && m.is_from_me))
        else {
            return;
        };
        if !can_edit_text(message, wacore::time::now_millis()) {
            self.notify_user(
                crate::tr!(ThisMessageCanNoLongerBeEdited),
                notices::Tone::Problem,
                cx,
            );
            return;
        }
        let text = message.content.clone();
        self.ensure_input_area(window, cx);
        let Some(input) = self.input_area.clone() else {
            return;
        };
        input.set_edit_state(true, false, cx);
        let previous_text = input.swap_text(&text, window, cx);
        self.edit_revision = self.edit_revision.wrapping_add(1);
        self.edit_draft = Some(EditDraft {
            jid,
            id: id.to_owned(),
            revision: self.edit_revision,
            previous_text,
        });
        input.focus_handle(cx).focus(window, cx);
        cx.notify();
    }

    pub fn edit_is_pending(&self) -> bool {
        self.edit_draft.as_ref().is_some_and(|draft| {
            self.pending_edits
                .contains(&(draft.jid.clone(), draft.id.clone()))
        })
    }

    pub fn cancel_message_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.edit_is_pending() {
            return true;
        }
        self.leave_message_edit(window, cx)
    }

    pub(super) fn leave_message_edit(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(draft) = self.edit_draft.take() else {
            return false;
        };
        if let Some(input) = self.input_area.clone() {
            input.set_edit_state(false, false, cx);
            input.swap_text(&draft.previous_text, window, cx);
        }
        cx.notify();
        true
    }

    pub fn save_message_edit(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(draft) = self.edit_draft.as_ref() else {
            return;
        };
        let jid = draft.jid.clone();
        let id = draft.id.clone();
        let revision = draft.revision;
        let key = (jid.clone(), id.clone());
        if self.pending_edits.contains(&key) || self.pending_message_actions.contains(&key) {
            return;
        }
        if let Some(input) = self.input_area.clone() {
            input.swap_text(text, window, cx);
        }
        if !self.can_send()
            || !self
                .find_chat(&jid)
                .and_then(|chat| chat.messages.iter().find(|m| m.id == id && m.is_from_me))
                .is_some_and(|message| can_edit_text(message, wacore::time::now_millis()))
        {
            self.notify_user(
                crate::tr!(ThisMessageCanNoLongerBeEdited),
                notices::Tone::Problem,
                cx,
            );
            return;
        }
        let Some(client) = self.client.as_ref() else {
            return;
        };
        let answer = client.edit_message(jid.clone(), id.clone(), text.to_owned());
        self.pending_edits.insert(key.clone());
        if let Some(input) = self.input_area.clone() {
            input.set_edit_state(true, true, cx);
        }
        let generation = self.edit_generation;
        let text = text.to_owned();
        let handle = window.window_handle();
        cx.spawn(async move |entity, cx| {
            let result = answer.await.unwrap_or_else(|_| {
                Err(crate::session::Failure::worth_retrying(crate::tr!(
                    TheDaemonDisconnectedBeforeConfirmingTheEdit
                )))
            });
            let _ = handle.update(cx, |_, window, cx| {
                let _ = entity.update(cx, |app, cx| {
                    if app.edit_generation != generation {
                        return;
                    }
                    app.pending_edits.remove(&key);
                    let same_draft = app
                        .edit_draft
                        .as_ref()
                        .is_some_and(|draft| draft.revision == revision);
                    match result {
                        Ok(()) => {
                            if let Some(chat) = app.chats.iter_mut().find(|chat| chat.jid == jid) {
                                let chat = std::sync::Arc::make_mut(chat);
                                if let Some(message) = chat.messages.iter_mut().find(|message| {
                                    message.id == id && message.is_from_me && !message.revoked
                                }) {
                                    message.content = text;
                                    message.edited = true;
                                }
                            }
                            if same_draft {
                                app.cancel_message_edit(window, cx);
                            }
                            app.invalidate_message_cache(&jid, cx);
                            cx.notify();
                        }
                        Err(error) => {
                            if same_draft && let Some(input) = app.input_area.clone() {
                                input.set_edit_state(true, false, cx);
                            }
                            app.notify_user(error.detail, notices::Tone::Problem, cx);
                        }
                    }
                });
            });
        })
        .detach();
    }
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct EditMessage {
    pub id: SharedString,
}
