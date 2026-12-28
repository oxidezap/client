//! Acting on a message: replying, retrying, reacting, jumping to a quote.

use super::*;

enum Retry {
    Text(String),
    VoiceNote(Box<MediaContent>),
}

/// A reaction value that is a sticker payload, not a Unicode emoji.
/// Sending one back through `SendReaction` is invalid; joining it goes
/// through the sticker-reaction request with the payload itself.
pub fn is_sticker_reaction(value: &str) -> bool {
    value.starts_with("webp:")
        || value.starts_with("data:image/webp;base64,")
        || value == "[sticker]"
}

/// The base64 WebP a sticker reaction can be joined with, when the
/// reaction value actually carries one. The bare `[sticker]`
/// placeholder has no bytes to send, so it stays unjoinable, and so
/// does a thumbnail-only reaction: the store spells its PNG
/// thumbnail `webp:<base64>` for the renderers, which sniff the
/// format, but the daemon takes WebP bytes and refuses the PNG.
/// The click guard and the send path share this one decision.
pub fn sticker_reaction_payload(value: &str) -> Option<&str> {
    let payload = value
        .strip_prefix("webp:")
        .or_else(|| value.strip_prefix("data:image/webp;base64,"))?;
    // The RIFF/WEBP header in base64, checked without decoding:
    // this runs per render for the chip's click guard, and a PNG
    // thumbnail (`iVBOR...`) never spells it.
    (payload.len() >= 16 && payload.starts_with("UklGR") && payload.get(12..16) == Some("RUJQ"))
        .then_some(payload)
}

impl WhatsAppApp {
    /// Focus target for the call card, so its actions are reachable from the
    /// keyboard while it floats.
    pub fn call_focus(&self) -> &FocusHandle {
        &self.call_focus
    }

    /// Scroll the timeline to a message, for the jump out of a quote,
    /// a starred row, or the media hub. A target outside the loaded
    /// window is not dropped: older pages are chased until it lands
    /// or the chat's history runs out.
    pub fn jump_to_message(&mut self, message_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.selected_chat_data().cloned() else {
            // The selected chat has no row yet — a group contact's
            // direct chat the list never loaded. The jump is still
            // owed: park it and chase the first page, whose arrival
            // materializes the row (see `apply_message_page`).
            if let Some(chat_jid) = self.selected_chat.clone() {
                self.pending_jump = Some((chat_jid.clone(), message_id.to_string()));
                self.chase_pending_jump(&chat_jid, cx);
            }
            return;
        };
        let chat_jid = chat.jid.clone();
        let Some(position) = chat.messages.iter().position(|m| m.id == message_id) else {
            debug!("jump target {message_id} is outside the loaded window; paging older");
            self.pending_jump = Some((chat_jid.clone(), message_id.to_string()));
            self.chase_pending_jump(&chat_jid, cx);
            return;
        };
        let cache = self.message_list_cache.borrow();
        let item_ix = cache
            .get(&chat.jid)
            .and_then(|cache| cache.item_ix_for_message(position));
        drop(cache);

        match item_ix {
            Some(item_ix) => {
                if self
                    .pending_jump
                    .as_ref()
                    .is_some_and(|(chat, id)| chat == &chat_jid && id == message_id)
                {
                    self.pending_jump = None;
                }
                self.message_list.scroll_to_reveal_item(item_ix);
            }
            // The rows have not been built since the page landed;
            // stay pending and let the render that builds them land
            // the jump (see `get_message_list_cache`).
            None => {
                self.pending_jump = Some((chat_jid, message_id.to_string()));
            }
        }
        cx.notify();
    }

    /// Start composing a reply to `message_id`.
    pub fn begin_reply(&mut self, message_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if self.edit_is_pending() {
            return;
        }
        self.cancel_message_edit(window, cx);
        let Some(chat) = self.selected_chat_data() else {
            return;
        };
        let Some(message) = chat.messages.iter().find(|m| m.id == message_id) else {
            return;
        };

        let sender_name = if message.is_from_me {
            self.account_name.clone().unwrap_or_default()
        } else {
            chat.author_name(message)
                .map(str::to_owned)
                .unwrap_or_else(|| chat.name.clone())
        };
        let preview = message.content.clone();

        let sender = if message.is_from_me {
            self.account_jid
                .clone()
                .or_else(|| self.account_lid.clone())
                .unwrap_or_else(|| message.sender.clone())
        } else {
            message.sender.clone()
        };

        let draft = ReplyDraft {
            message_id: message_id.to_string(),
            sender,
            sender_name,
            sender_is_self: message.is_from_me,
            preview,
            kind: message
                .media
                .as_ref()
                .and_then(|media| oxidezap_core::QuotedKind::of(&media.media_type)),
        };

        self.reply_to = Some(draft.clone());
        if let Some(input) = &self.input_area {
            input.set_reply(Some(draft), cx);
        }
        self.focus_composer(window, cx);
        cx.notify();
    }

    /// Drop the reply being composed.
    pub fn cancel_reply(&mut self, cx: &mut Context<Self>) {
        self.reply_to = None;
        if let Some(input) = &self.input_area {
            input.set_reply(None, cx);
        }
        cx.notify();
    }

    /// Send a failed message again.
    pub fn retry_send(&mut self, message_id: &str, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_send() {
            warn!("Cannot send again: this window is offline");
            return;
        }
        let Some(chat) = self.selected_chat_data() else {
            return;
        };
        let Some(message) = chat.messages.iter().find(|m| m.id == message_id) else {
            return;
        };
        let Some(again) = message.resend() else {
            return;
        };
        let quoted = message.quoted.clone();
        let again = match again {
            Resend::Text(text) => Retry::Text(text.to_owned()),
            Resend::VoiceNote(media) => Retry::VoiceNote(Box::new(media.clone())),
        };
        let jid = chat.jid.clone();
        let _ = window;

        match again {
            Retry::Text(content) => self.send_quoted(&content, quoted, cx),
            Retry::VoiceNote(media) => {
                self.send_voice_note(
                    cx,
                    &jid,
                    (*media.data).clone(),
                    media.waveform.as_deref().cloned().unwrap_or_default(),
                    media.duration_secs.unwrap_or(0),
                    quoted,
                );
                cx.notify();
            }
        }
    }

    /// Vote on a poll option.
    pub fn vote_poll(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        option_index: u32,
        cx: &mut Context<Self>,
    ) {
        if !self.can_send() {
            warn!("Cannot vote: this window is offline");
            return;
        }
        let limit = self
            .find_chat(chat_jid)
            .and_then(|chat| chat.messages.iter().find(|m| m.id == message_id))
            .and_then(|message| message.poll.as_ref())
            .map_or(1, |poll| poll.selectable_count.max(1));
        if limit > 1 {
            warn!("Multiple-choice voting needs synchronized ballots");
            return;
        }
        if let Some(client) = self.client.as_ref() {
            client.vote_poll(chat_jid, message_id, vec![option_index]);
            self.attempted_poll_votes
                .insert((chat_jid.to_string(), message_id.to_string()), option_index);
            self.invalidate_message_cache(chat_jid, cx);
            cx.notify();
            debug!("poll vote requested for {message_id}; no confirmation on legacy IPC");
        }
    }

    pub fn attempted_poll_vote(&self, chat_jid: &str, message_id: &str) -> Option<u32> {
        self.attempted_poll_votes
            .get(&(chat_jid.to_string(), message_id.to_string()))
            .copied()
    }

    pub const QUICK_REACTIONS: [&'static str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

    pub fn toggle_reaction_picker(&mut self, message_id: &str, cx: &mut Context<Self>) {
        let open = self.reaction_picker_for.as_deref() == Some(message_id);
        self.reaction_picker_for = (!open).then(|| message_id.to_string());
        if !open {
            self.reaction_details_for = None;
        }
        if let Some(jid) = self.selected_chat_jid() {
            self.invalidate_message_cache(&jid, cx);
        }
        cx.notify();
    }

    pub fn toggle_reaction_details(&mut self, message_id: &str, cx: &mut Context<Self>) {
        let open = self.reaction_details_for.as_deref() == Some(message_id);
        self.reaction_details_for = (!open).then(|| message_id.to_string());
        if !open {
            self.reaction_picker_for = None;
        }
        if let Some(jid) = self.selected_chat_jid() {
            self.invalidate_message_cache(&jid, cx);
        }
        cx.notify();
    }

    fn track_sticker_reaction(
        &self,
        reply: tokio::sync::oneshot::Receiver<Result<(), crate::session::Failure>>,
        chat_jid: String,
        message_id: String,
        emoji: String,
        own: String,
        cx: &mut Context<Self>,
    ) {
        let epoch = self.account_epoch;
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                if app.account_epoch != epoch {
                    return;
                }
                match res {
                    Ok(Ok(())) => {
                        if let Some(chat) = app.find_chat_mut(&chat_jid) {
                            chat.add_reaction(&message_id, emoji, own);
                            app.invalidate_message_cache(&chat_jid, cx);
                        }
                    }
                    Ok(Err(err)) => {
                        app.notify_user(
                            notices::what_went_wrong("Could not send sticker reaction", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    Err(_) => {
                        app.notify_user(
                            "Could not send sticker reaction: the daemon did not respond.",
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn toggle_reaction(
        &mut self,
        message_id: &str,
        emoji: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let _ = window;
        if !self.can_send() {
            warn!("Cannot react: this window is offline");
            return;
        }
        let Some(own) = self
            .account_lid
            .clone()
            .or_else(|| self.account_jid.clone())
        else {
            warn!("Cannot react: the account identity is not known yet");
            return;
        };
        let Some(chat) = self.selected_chat_data() else {
            return;
        };
        let Some(message) = chat.messages.iter().find(|m| m.id == message_id) else {
            return;
        };
        let chat_jid = chat.jid.clone();
        let already_ours = message
            .reactions
            .get(emoji)
            .is_some_and(|senders| senders.contains(&own));
        if is_sticker_reaction(emoji) && !already_ours {
            // Join someone else's sticker reaction with its own payload.
            let Some(payload) = sticker_reaction_payload(emoji) else {
                return;
            };
            let Some(session) = &self.client else {
                return;
            };
            let reply = session.send_sticker_reaction(
                chat_jid.clone(),
                message_id.to_string(),
                payload.to_string(),
            );
            let emoji = emoji.to_string();
            let message_id = message_id.to_string();
            self.reaction_picker_for = None;
            self.reaction_details_for = None;
            self.track_sticker_reaction(reply, chat_jid, message_id, emoji, own, cx);
            cx.notify();
            return;
        }
        let send = if already_ours {
            String::new()
        } else {
            emoji.to_string()
        };

        if let Some(session) = &self.client {
            session.send_reaction(&chat_jid, message_id, &send);
        }
        if let Some(chat) = self.find_chat_mut(&chat_jid) {
            chat.add_reaction(message_id, send, own);
            self.invalidate_message_cache(&chat_jid, cx);
        }
        self.reaction_picker_for = None;
        self.reaction_details_for = None;
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{is_sticker_reaction, sticker_reaction_payload};

    #[gpui::test]
    fn stale_sticker_replies_cannot_touch_the_replacement_account(cx: &mut gpui::TestAppContext) {
        use gpui::AppContext as _;
        use oxidezap_core::fixtures;
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(super::WhatsAppApp::new)
        });
        let replies = app.update(cx, |app, cx| {
            let mut replies = Vec::new();
            for _ in 0..3 {
                let (tx, rx) = tokio::sync::oneshot::channel();
                app.track_sticker_reaction(
                    rx,
                    fixtures::PEER.into(),
                    "m".into(),
                    "webp:AA".into(),
                    "old".into(),
                    cx,
                );
                replies.push(tx);
            }
            app.account_epoch += 1;
            let mut chat = fixtures::chat(fixtures::PEER, 0);
            chat.add_message(fixtures::message("m", fixtures::PEER, "new account"));
            app.chats = vec![std::sync::Arc::new(chat)];
            replies
        });
        let mut replies = replies.into_iter();
        replies.next().unwrap().send(Ok(())).unwrap();
        replies
            .next()
            .unwrap()
            .send(Err(crate::session::Failure::permanent("refused")))
            .unwrap();
        drop(replies);
        cx.run_until_parked();
        app.update(cx, |app, cx| {
            assert!(app.chats[0].messages[0].reactions.is_empty());
            assert!(app.notices.read(cx).shown().is_empty());
        });
    }

    #[test]
    fn sticker_reaction_payloads_are_not_unicode_emoji() {
        assert!(is_sticker_reaction("webp:UklGRhAAAABXRUJQ"));
        assert!(is_sticker_reaction("data:image/webp;base64,UklGRg=="));
        assert!(is_sticker_reaction("[sticker]"));
        assert!(!is_sticker_reaction("\u{1f600}"));
        assert!(!is_sticker_reaction(""));
    }

    #[test]
    fn only_a_carried_payload_can_be_joined() {
        assert_eq!(
            sticker_reaction_payload("webp:UklGRhAAAABXRUJQ"),
            Some("UklGRhAAAABXRUJQ")
        );
        assert_eq!(
            sticker_reaction_payload("data:image/webp;base64,UklGRhAAAABXRUJQ"),
            Some("UklGRhAAAABXRUJQ")
        );
        assert_eq!(sticker_reaction_payload("[sticker]"), None);
        assert_eq!(sticker_reaction_payload("webp:"), None);
        assert_eq!(sticker_reaction_payload("\u{1f600}"), None);
        // A PNG thumbnail in the `webp:` spelling renders, but is not
        // a payload the daemon accepts.
        let png = format!(
            "webp:{}",
            oxidezap_core::base64::encode(b"\x89PNG\r\n\x1a\nrest")
        );
        assert_eq!(sticker_reaction_payload(&png), None);
        assert_eq!(sticker_reaction_payload("webp:not base64!"), None);
        assert_eq!(sticker_reaction_payload("webp:UklGRhAAAABX"), None);
    }
}
