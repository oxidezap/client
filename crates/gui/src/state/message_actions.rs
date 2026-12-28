//! Sent-message actions, scoped to the chat and row the menu named.

use super::*;

/// A deletion choice captured from one message's context menu. The request is
/// not made until the user confirms this exact target and scope.
pub struct DeleteConfirmation {
    pub jid: String,
    pub message_id: String,
    pub for_everyone: bool,
    pub chat_name: String,
    pub message_preview: String,
    pub message_time: String,
}

pub fn can_delete_sent(message: &ChatMessage, for_everyone: bool, now_ms: i64) -> bool {
    message.is_from_me
        && !message.revoked
        && message.system.is_none()
        && !message
            .album
            .as_ref()
            .is_some_and(|album| album.parent_album_id.is_none())
        && message.status.has_left_this_device()
        && (!for_everyone
            || now_ms.saturating_sub(message.timestamp.timestamp_millis())
                <= 2 * 24 * 60 * 60 * 1_000)
}

/// Tombstone a message whose deletion the daemon accepted.
/// `mark_revoked` clears text and media but not the newer
/// rich-card fields, so they are cleared here too: the row
/// in hand must not keep displaying the deleted message's
/// link preview or sticker pack until a store refresh
/// replaces it. The bubble also refuses to draw them for a
/// revoked row, whichever copy it is handed.
fn revoke_locally(message: &mut ChatMessage) {
    message.mark_revoked();
    message.link_preview = None;
    message.sticker_pack = None;
}

impl WhatsAppApp {
    pub fn delete_confirmation(&self) -> Option<&DeleteConfirmation> {
        self.delete_confirmation.as_ref()
    }

    pub fn message_delete_focus(&self) -> &FocusHandle {
        &self.message_delete_focus
    }

    pub(super) fn delete_sent_message(
        &mut self,
        jid: &str,
        message_id: &str,
        for_everyone: bool,
        cx: &mut Context<Self>,
    ) {
        let key = (jid.to_owned(), message_id.to_owned());
        if self.pending_message_actions.contains(&key) || self.pending_edits.contains(&key) {
            return;
        }
        let eligible = self
            .find_chat(jid)
            .filter(|_| self.selected_chat.as_deref() == Some(jid))
            .and_then(|chat| {
                chat.messages
                    .iter()
                    .find(|message| message.id == message_id)
            })
            .is_some_and(|message| {
                can_delete_sent(message, for_everyone, wacore::time::now_millis())
            });
        if !self.can_send() || !eligible {
            self.notify_user(
                crate::tr!(ThisMessageCanNoLongerBeDeleted),
                notices::Tone::Problem,
                cx,
            );
            return;
        }
        let Some(client) = self.client.as_ref() else {
            self.notify_user(
                crate::tr!(ThisMessageCanNoLongerBeDeleted),
                notices::Tone::Problem,
                cx,
            );
            return;
        };
        let answer = client.revoke_message(jid.to_owned(), message_id.to_owned(), for_everyone);
        self.pending_message_actions.insert(key.clone());
        let generation = self.edit_generation;
        let jid_owned = jid.to_owned();
        let id_owned = message_id.to_owned();
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = answer.await.unwrap_or_else(|_| {
                Err(crate::session::Failure::worth_retrying(
                    "The daemon disconnected before confirming deletion.",
                ))
            });
            let _ = entity.update(cx, |app, cx| {
                if app.edit_generation != generation {
                    return;
                }
                app.pending_message_actions.remove(&key);
                match result {
                    Ok(()) => {
                        if let Some(chat) = app.find_chat_mut(&jid_owned) {
                            if for_everyone {
                                let last_id = chat.messages.last().map(|m| m.id.clone());
                                if let Some(message) =
                                    chat.messages.iter_mut().find(|m| m.id == id_owned)
                                {
                                    revoke_locally(message);
                                    if last_id.as_deref() == Some(id_owned.as_str()) {
                                        chat.last_message = Some(message.preview_text());
                                    }
                                }
                            } else {
                                chat.remove_message_for_me(&id_owned);
                            }
                        }
                        // The gallery lists shared items the
                        // timeline no longer holds, so the
                        // cached page copy must go too, in
                        // either scope.
                        app.forget_shared_message(&jid_owned, &id_owned);
                        if app.forward_selection_source.as_deref() == Some(&jid_owned)
                            && let Some(selection) = &mut app.forward_selection
                        {
                            selection.remove(&id_owned);
                        }
                        app.invalidate_message_cache(&jid_owned, cx);
                        app.invalidate_chat_cache();
                        cx.notify();
                    }
                    Err(error) => {
                        app.notify_user(error.detail, notices::Tone::Problem, cx);
                    }
                }
            });
        })
        .detach();
    }

    pub fn can_begin_message_delete(&self) -> bool {
        self.delete_confirmation.is_none()
            && self.edit_draft.is_none()
            && self.paste_preview.is_none()
    }

    pub fn begin_viewer_delete(
        &mut self,
        jid: &str,
        id: &str,
        everyone: bool,
        cx: &mut Context<Self>,
    ) {
        if self
            .media_viewer(cx)
            .is_some_and(|viewer| viewer.jid == jid && viewer.current_id() == Some(id))
            && self.begin_message_delete(jid, id, everyone, cx)
        {
            self.close_media_viewer(cx);
        }
    }

    pub fn begin_message_delete(
        &mut self,
        jid: &str,
        message_id: &str,
        for_everyone: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.can_begin_message_delete() {
            return false;
        }
        let Some(chat) = self
            .find_chat(jid)
            .filter(|_| self.selected_chat.as_deref() == Some(jid))
        else {
            return false;
        };
        let Some(message) = chat
            .messages
            .iter()
            .find(|message| message.id == message_id)
        else {
            return false;
        };
        if !self.can_send()
            || !can_delete_sent(message, for_everyone, wacore::time::now_millis())
            || self
                .pending_message_actions
                .contains(&(jid.to_owned(), message_id.to_owned()))
            || self
                .pending_edits
                .contains(&(jid.to_owned(), message_id.to_owned()))
        {
            self.notify_user(
                crate::tr!(ThisMessageCanNoLongerBeDeleted),
                notices::Tone::Problem,
                cx,
            );
            return false;
        }
        let preview = message.preview_text();
        let message_preview: String = preview.chars().take(120).collect();
        self.delete_confirmation = Some(DeleteConfirmation {
            jid: jid.to_owned(),
            message_id: message_id.to_owned(),
            for_everyone,
            chat_name: if chat.name.trim().is_empty() {
                jid.to_owned()
            } else {
                chat.name.clone()
            },
            message_preview,
            message_time: crate::utils::format_time_local(&message.timestamp),
        });
        cx.notify();
        true
    }

    pub fn cancel_message_delete(&mut self, cx: &mut Context<Self>) -> bool {
        if self.delete_confirmation.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn confirm_message_delete(&mut self, cx: &mut Context<Self>) {
        let Some(confirmation) = self.delete_confirmation.take() else {
            return;
        };
        cx.notify();
        self.delete_sent_message(
            &confirmation.jid,
            &confirmation.message_id,
            confirmation.for_everyone,
            cx,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::revoke_locally;
    use oxidezap_core::fixtures;

    #[gpui::test]
    fn editing_blocks_delete_confirmation_without_dismissing_the_viewer(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::AppContext as _;
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(super::WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let jid = fixtures::PEER;
            let mut child = fixtures::outgoing("child", "photo");
            let mut media = fixtures::media(oxidezap_core::MediaType::Image);
            media.cache_key = Some("photo".into());
            child.media = Some(media);
            let viewer =
                super::MediaViewer::open_with_fallback(jid.into(), "child", &[child], Vec::new())
                    .unwrap();
            app.viewer.update(cx, |state, cx| state.open(viewer, cx));
            app.edit_draft = Some(super::EditDraft {
                jid: jid.into(),
                id: "text".into(),
                revision: 1,
                previous_text: "draft".into(),
            });
            assert!(!app.can_begin_message_delete());
            app.begin_viewer_delete(jid, "child", false, cx);
            assert_eq!(app.media_viewer(cx).unwrap().current_id(), Some("child"));
            assert!(app.delete_confirmation().is_none());
            assert!(app.edit_draft.is_some());
        });
    }

    #[test]
    fn album_parent_cannot_be_deleted_as_a_single_message() {
        let mut message = fixtures::message("m1", fixtures::PEER, "album");
        message.is_from_me = true;
        message.status = oxidezap_core::MessageStatus::Sent;
        message.album = Some(oxidezap_core::AlbumContent {
            expected_image_count: 2,
            expected_video_count: 0,
            parent_album_id: None,
        });
        for everyone in [true, false] {
            assert!(!super::can_delete_sent(
                &message,
                everyone,
                message.timestamp.timestamp_millis()
            ));
        }
        message.album.as_mut().unwrap().parent_album_id = Some("parent".into());
        assert!(super::can_delete_sent(&message, false, 0));
    }

    /// The deletion ack tombstones the row in hand, rich
    /// cards included, without waiting for a store refresh
    /// to replace it.
    #[test]
    fn revoking_locally_clears_the_rich_cards() {
        let mut message = fixtures::message("m1", fixtures::PEER, "https://example.invalid");
        message.link_preview = Some(oxidezap_core::LinkPreview {
            url: "https://example.invalid".into(),
            title: Some("Title".into()),
            description: Some("Description".into()),
            thumbnail: None,
        });
        message.sticker_pack = Some(oxidezap_core::StickerPackContent {
            pack_id: "pack".into(),
            name: "Pack".into(),
            publisher: "Publisher".into(),
            description: None,
            caption: None,
            sticker_count: 1,
        });
        message.is_forwarded = true;
        revoke_locally(&mut message);
        assert!(!message.is_forwarded);
        assert!(message.revoked);
        assert!(message.link_preview.is_none());
        assert!(message.sticker_pack.is_none());
    }
}
