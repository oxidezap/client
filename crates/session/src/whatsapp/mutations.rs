//! Mutations a front end asks the account to perform.
//!
//! Reactions, edits, revokes, forwards and chat-state changes (pin, mute,
//! archive, unread). Reads live in [`super::paging`]; sends live beside
//! [`WhatsAppClient::send_message`]. What is here follows the same shape: a
//! synchronous constructor returning a [`Task`] that resolves once the network
//! answered, with failures as strings a front end can display.

use oxidezap_chat_store::{MessageKind, MessageStatus};

use whatsapp_rust::wacore_binary::jid::{Jid, JidExt as _, observe_str};
use whatsapp_rust::waproto::{protobuf::MessageField, whatsapp as wa};

use super::WhatsAppClient;
use crate::exec::Task;

/// Resolve a 1:1 LID chat to its PN JID for WhatsApp App State mutations.
///
/// WhatsApp mobile and desktop index App State actions (`pin_v1`, `clearChat`,
/// `deleteChat`, `archive`, `mute`, `label_jid`, `favorites`) under the PN JID
/// whenever a LID↔PN mapping exists, while `chat-store` routes the echoed
/// updates back to whichever key holds the local thread.
pub(super) async fn app_state_chat_jid(client: &whatsapp_rust::Client, chat: &Jid) -> Jid {
    let chat = chat.to_non_ad();
    if chat.is_lid()
        && let Ok(Some(entry)) = client.get_lid_pn_entry(&chat).await
    {
        return Jid::pn(entry.phone_number.as_ref());
    }
    chat
}

/// What a send-like mutation produced: the server-assigned message id.
pub type SendId = String;

/// Once the remote delete succeeds, a local writer failure must not invite a
/// retry of a mutation that already happened. Keep the local update ordered
/// after the remote answer, and report its failures through diagnostics.
pub(super) async fn delete_and_record<T, E: std::fmt::Display>(
    delete: impl std::future::Future<Output = Result<T, E>>,
    record: impl FnOnce() -> oxidezap_chat_store::Result<()>,
    flush: impl std::future::Future<Output = oxidezap_chat_store::Result<()>>,
) -> Result<(), String> {
    delete.await.map_err(|e| e.to_string())?;
    if let Err(e) = record() {
        log::warn!("delete succeeded remotely but could not be queued locally: {e}");
        return Ok(());
    }
    if let Err(e) = flush.await {
        log::warn!("delete succeeded remotely but could not be saved locally: {e}");
    }
    Ok(())
}

fn reusable_composer_media(original: &wa::Message) -> Option<wa::Message> {
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;

    if original.is_view_once() {
        return None;
    }
    let base = original.get_base_message();
    let mut message = wa::Message::default();
    let lottie = base
        .lottie_sticker_message
        .as_option()
        .and_then(|wrapper| wrapper.message.as_option())
        .and_then(|inner| inner.sticker_message.as_option());
    if let Some(sticker) = base.sticker_message.as_option().or(lottie) {
        let mut sticker = sticker.clone();
        sticker.context_info = Default::default();
        if lottie.is_some() && !base.sticker_message.is_set() {
            let mut inner = wa::Message::default();
            inner.sticker_message = MessageField::some(sticker);
            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = MessageField::some(inner);
            message.lottie_sticker_message = MessageField::some(wrapper);
        } else {
            message.sticker_message = MessageField::some(sticker);
        }
    } else {
        let video = base
            .video_message
            .as_option()
            .filter(|video| video.gif_playback == Some(true))?;
        let mut video = video.clone();
        video.context_info = Default::default();
        video.caption = None;
        message.video_message = MessageField::some(video);
    }
    Some(message)
}

fn edit_text_content(original: Option<&wa::Message>, text: String) -> wa::Message {
    let context = original
        .map(oxidezap_chat_store::normalized_message)
        .and_then(|message| message.extended_text_message.as_option())
        .and_then(|extended| extended.context_info.as_option());
    if let Some(context) = context {
        {
            let mut constructed: wa::Message = Default::default();
            constructed.extended_text_message = MessageField::some({
                let mut constructed: wa::message::ExtendedTextMessage = Default::default();
                constructed.text = Some(text);
                constructed.context_info = MessageField::some(context.clone());
                constructed
            });
            constructed
        }
    } else {
        {
            let mut constructed: wa::Message = Default::default();
            constructed.conversation = Some(text);
            constructed
        }
    }
}

fn sent_edit_content(sent: &wa::Message) -> Option<(&wa::Message, i64)> {
    let protocol = oxidezap_chat_store::normalized_message(sent)
        .protocol_message
        .as_option()?;
    Some((protocol.edited_message.as_option()?, protocol.timestamp_ms?))
}

impl WhatsAppClient {
    /// React to a message with an emoji (empty string removes the reaction).
    ///
    /// The key's authorship comes from the store rather than the caller: a
    /// reaction names the message it targets, and who sent that message is a
    /// fact this side already holds. A message this side has never seen is
    /// refused instead of guessed at, because a key with the wrong `from_me`
    /// is a reaction the server drops silently.
    pub fn send_reaction(
        &self,
        chat_jid: String,
        message_id: String,
        emoji: String,
    ) -> Task<Result<SendId, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            if chat.is_newsletter() {
                // A numeric local id is not a server id: the stored row
                // decides, and only an id with no row may name the post
                // directly by its server id.
                let server_id = match live
                    .chat_store
                    .message(&chat, &message_id)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?
                {
                    Some(stored) => stored
                        .channel_server_id
                        .ok_or_else(|| "channel message has no server_id".to_string())?,
                    None => message_id
                        .parse::<u64>()
                        .map_err(|_| "channel message not found".to_string())?,
                };
                let stanza = live
                    .client
                    .newsletter()
                    .send_reaction_raw(&chat, server_id, &emoji)
                    .await
                    .map_err(|e| e.to_string())?;
                return Ok(stanza.as_str().to_owned());
            }
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            let participant = if stored.from_me {
                None
            } else {
                Some(stored.sender_jid.clone())
            };
            let key = {
                let mut constructed: wa::MessageKey = Default::default();
                constructed.id = Some(message_id);
                constructed.remote_jid = Some(chat.to_string());
                constructed.from_me = Some(stored.from_me);
                constructed.participant = participant.map(|j| j.to_string());
                constructed
            };
            let result = live
                .client
                .send_reaction_raw(&chat, key, &emoji)
                .await
                .map_err(|e| e.to_string())?;
            if let Err(error) = live
                .chat_store
                .record_operation(&chat, result.message_id.as_str())
            {
                log::warn!(
                    "reaction was sent but its acknowledgement could not be tracked: {error}"
                );
            }
            Ok(result.message_id.into_string())
        })
    }

    /// Edit one of our own recent text messages.
    pub fn edit_message(
        &self,
        chat_jid: String,
        message_id: String,
        new_text: String,
    ) -> Task<Result<SendId, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            if new_text.trim().is_empty() {
                return Err("new text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .own_message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            if !stored.from_me || stored.revoked || stored.kind != MessageKind::Text {
                return Err("only our own non-deleted text messages can be edited".to_string());
            }
            if matches!(stored.status, MessageStatus::Pending | MessageStatus::Error) {
                return Err("message has not been sent".to_string());
            }
            if wacore::time::now_millis().saturating_sub(stored.timestamp.timestamp_millis())
                >= 15 * 60 * 1_000
            {
                return Err("messages can be edited for 15 minutes after sending".to_string());
            }
            let content = edit_text_content(stored.message.as_deref(), new_text);
            let result = live
                .client
                .edit_message_raw(
                    chat.clone(),
                    message_id.clone(),
                    content.clone(),
                    Default::default(),
                )
                .await
                .map_err(|e| e.to_string())?;
            if let Err(error) = live
                .chat_store
                .record_operation(&chat, result.message_id.as_str())
            {
                log::warn!("edit was sent but its acknowledgement could not be tracked: {error}");
            }
            let (sent_content, timestamp_ms) =
                sent_edit_content(&result.message).ok_or_else(|| {
                    "edit was sent but its protocol content or timestamp is missing".to_string()
                })?;
            let timestamp = wacore::time::from_millis(timestamp_ms)
                .ok_or_else(|| "edit was sent with an invalid timestamp".to_string())?;
            live.chat_store
                .record_edit(
                    &chat,
                    &message_id,
                    sent_content,
                    oxidezap_core::time::from_sdk(timestamp),
                )
                .map_err(|e| format!("edit was sent but could not be saved locally: {e}"))?;
            live.chat_store
                .flush()
                .await
                .map_err(|e| format!("edit was sent but could not be saved locally: {e}"))?;
            let current = live
                .chat_store
                .own_message(&chat, &message_id)
                .await
                .map_err(|e| format!("edit was sent but its stored result could not be read: {e}"))?
                .ok_or_else(|| "the edited message is no longer available".to_string())?;
            if current.revoked
                || current
                    .edited_at
                    .is_none_or(|at| at.timestamp_millis() != timestamp_ms)
            {
                return Err(
                    "the message changed again before this edit was confirmed; reload it and retry"
                        .to_string(),
                );
            }
            Ok(result.message_id.into_string())
        })
    }

    /// Delete a message: locally, or for everyone when asked.
    ///
    /// Revoking for everyone uses the sender path, so it only covers our own
    /// messages; anyone else's is refused with the reason rather than sent as
    /// a revoke the server would reject.
    pub fn revoke_message(
        &self,
        chat_jid: String,
        message_id: String,
        for_everyone: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // A sender revoke names our row even if another group author
            // reused its id. Local deletes can still target an incoming row.
            let stored = if for_everyone {
                live.chat_store.own_message(&chat, &message_id).await
            } else {
                live.chat_store.message(&chat, &message_id).await
            }
            .map_err(|e| format!("database query failed: {e}"))?;
            if for_everyone {
                let stored = stored.ok_or_else(|| "message not found".to_string())?;
                if !stored.from_me {
                    return Err("only our own messages can be revoked for everyone".to_string());
                }
                if stored.revoked {
                    return Err("message was already deleted for everyone".to_string());
                }
                if matches!(stored.status, MessageStatus::Pending | MessageStatus::Error) {
                    return Err("message has not been sent".to_string());
                }
                if wacore::time::now_millis().saturating_sub(stored.timestamp.timestamp_millis())
                    > 2 * 24 * 60 * 60 * 1_000
                {
                    return Err(
                        "messages can be deleted for everyone for two days after sending"
                            .to_string(),
                    );
                }
                delete_and_record(
                    async {
                        let result = live.client.revoke_message_raw(
                            chat.clone(),
                            message_id.clone(),
                            whatsapp_rust::send::RevokeType::Sender,
                        ).await?;
                        if let Err(error) = live.chat_store.record_operation(&chat, result.message_id.as_str()) {
                            log::warn!("revoke was sent but its acknowledgement could not be tracked: {error}");
                        }
                        Ok::<_, whatsapp_rust::send::SendError>(result)
                    },
                    || {
                        live.chat_store
                            .record_revoke(&chat, &message_id, oxidezap_core::time::now_utc())
                    },
                    live.chat_store.flush(),
                )
                .await
            } else {
                // Local delete rides the app-state path, so linked devices
                // converge on it; the store catches up through the event
                // stream. What the store holds decides the key: a group
                // message from someone else names its sender.
                let (from_me, participant, timestamp) = match stored {
                    Some(stored) => (
                        stored.from_me,
                        (!stored.from_me && super::participant_keyed_chat(&chat)).then_some(stored.sender_jid),
                        stored.timestamp.timestamp_millis(),
                    ),
                    None => return Err("message not found".to_string()),
                };
                let target = whatsapp_rust::MessageRef::new(
                    &chat,
                    whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                    participant.as_ref(),
                    from_me,
                ).map_err(|e| e.to_string())?;
                delete_and_record(
                    live.client.chat_actions().delete_message_for_me(
                        &target,
                        false,
                        Some(timestamp),
                    ),
                    || {
                        live.chat_store.record_delete_for_me(
                            &chat,
                            &message_id,
                            from_me,
                            participant.clone(),
                            timestamp,
                            oxidezap_core::time::now_utc(),
                        )
                    },
                    live.chat_store.flush(),
                )
                .await
            }
        })
    }

    /// Forward a stored message to another chat.
    ///
    /// The stored proto is forwarded, not rebuilt: media already on the CDN
    /// is relayed from the same blob rather than re-uploaded, which is what
    /// makes forwarding a photo cheap.
    pub fn forward_message(
        &self,
        source_chat_jid: String,
        message_id: String,
        target_chat_jid: String,
    ) -> Task<Result<SendId, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            forward_one(&session, &source_chat_jid, &message_id, &target_chat_jid).await
        })
    }

    /// Forward several stored messages, in the order given, to one chat.
    ///
    /// Stops at the first one that fails and says how many had gone, so a
    /// half-forwarded selection is reported as exactly that.
    pub fn forward_messages(
        &self,
        source_chat_jid: String,
        message_ids: Vec<String>,
        target_chat_jid: String,
    ) -> Task<Result<(), ForwardFailure>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            for (sent, id) in message_ids.iter().enumerate() {
                if let Err(detail) =
                    forward_one(&session, &source_chat_jid, id, &target_chat_jid).await
                {
                    return Err(ForwardFailure { sent, detail });
                }
            }
            Ok(())
        })
    }

    /// Send a fresh sticker or GIF using media already in this account's history.
    pub fn reuse_composer_media(
        &self,
        source_chat_jid: Option<String>,
        message_id: String,
        target_chat_jid: String,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target: Jid = target_chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            if !(target.is_pn() || target.is_lid() || target.is_group()) {
                return Err(
                    "stickers and GIFs can only be reused in direct and group chats".into(),
                );
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".into());
            };
            let mut message = if let Some(source) = source_chat_jid.as_deref() {
                let source: Jid = source
                    .parse()
                    .map_err(|_| "not a chat address".to_string())?;
                if !(source.is_pn() || source.is_lid() || source.is_group()) {
                    return Err("that chat is unable to supply reusable media".into());
                }
                let stored = live
                    .chat_store
                    .message(&source, &message_id)
                    .await
                    .map_err(|error| format!("could not read that media: {error}"))?
                    .filter(|message| !message.revoked)
                    .and_then(|message| message.message)
                    .ok_or_else(|| "that sticker or GIF is no longer available".to_string())?;
                reusable_composer_media(&stored)
            } else {
                live.stickers.message(&message_id)
            }
            .ok_or_else(|| "that sticker or GIF is no longer available".to_string())?;
            let client = &live.client;
            if source_chat_jid.is_none()
                && let Some(sticker) = message.sticker_message.as_option_mut()
                && sticker.is_animated.is_none()
                && let Ok(bytes) = client
                    .download(sticker, whatsapp_rust::download::DownloadLimits::default())
                    .await
                && let Ok(animated) = super::outgoing::image_has_animation(&bytes)
            {
                if let Some(hash) = &sticker.file_enc_sha256 {
                    live.stickers
                        .remember_animation(&message_id, hash, animated);
                }
                sticker.is_animated = Some(animated);
            }
            let id = client.generate_message_id();
            super::record_outgoing(
                &live.chat_store,
                &target,
                id.as_str(),
                &message,
                &live.resolve_chat_names,
            )?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(id.clone());
            if let Err(error) = client
                .send(whatsapp_rust::SendRequest::new(&target, message).with_options(options))
                .await
            {
                super::mark_send_failed(&live.chat_store, &target, id.as_str());
                return Err(error.to_string());
            }
            Ok(())
        })
    }

    /// Answer an interactive list message by selecting one of its rows.
    ///
    /// The row id is the caller's, taken from the list message the sender
    /// wrote. The library has no named helper for this, so the response proto
    /// is composed here and sent through the generic send, which is what
    /// `send select` in the CLI needs and what a script automating a bot
    /// menu is for.
    pub fn send_list_response(
        &self,
        to: String,
        title: String,
        row_id: String,
        reply_to: Option<String>,
    ) -> Task<Result<SendId, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            if row_id.is_empty() {
                return Err("a list selection needs a row id".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let context = match reply_to {
                Some(id) => Some(super::convert::quote_context(
                    &super::sends::quoted_for_reply(&live.chat_store, &chat, &id).await?,
                )),
                None => None,
            };
            let message = {
                let mut constructed: wa::Message = Default::default();
                constructed.list_response_message = whatsapp_rust::protobuf::MessageField::some({
                    let mut constructed: wa::message::ListResponseMessage = Default::default();
                    constructed.title = Some(title);
                    constructed.list_type =
                        Some(wa::message::list_response_message::ListType::SingleSelect);
                    constructed.single_select_reply = whatsapp_rust::protobuf::MessageField::some({
                        let mut constructed: wa::message::list_response_message::SingleSelectReply =
                            Default::default();
                        constructed.selected_row_id = Some(row_id);
                        constructed
                    });
                    constructed.context_info = context
                        .map(whatsapp_rust::protobuf::MessageField::some)
                        .unwrap_or_default();
                    constructed
                });
                constructed
            };
            let msg_id = live.client.generate_message_id();
            live.chat_store
                .record_operation(&chat, msg_id.as_str())
                .map_err(|error| format!("list response was not sent: {error}"))?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
            live.client
                .send(whatsapp_rust::SendRequest::new(&chat, message).with_options(options))
                .await
                .map(|result| result.message_id.to_string())
                .map_err(|e| e.to_string())
        })
    }

    /// Pin or unpin a conversation.
    pub fn pin_chat(&self, chat_jid: String, pin: bool) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = app_state_chat_jid(&live.client, &chat).await;
            log::info!(
                "pin_chat: chat={} target={} pin={} (is_lid={} -> target_is_pn={})",
                chat,
                target,
                pin,
                chat.is_lid(),
                target.is_pn()
            );
            let actions = live.client.chat_actions();
            if pin {
                actions.pin_chat(&target).await.map_err(|e| e.to_string())?;
            } else {
                actions
                    .unpin_chat(&target)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let now = oxidezap_core::time::now_utc();
            if let Err(e) = live.chat_store.record_pin_chat(&chat, pin, now) {
                log::warn!("pin_chat succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!("pin_chat succeeded remotely but could not be flushed locally: {e}");
            } else {
                log::info!(
                    "pin_chat persisted locally: chat={} pin={} ts_ms={}",
                    chat,
                    pin,
                    now.timestamp_millis()
                );
                emit_hydrated_chat(&live, &ui_tx, &chat).await;
            }
            Ok(())
        })
    }

    /// Mute a conversation, optionally for a bounded duration.
    ///
    /// `None` mutes indefinitely; `Some(0)` unmutes, which is how the CLI
    /// spells it.
    pub fn mute_chat(
        &self,
        chat_jid: String,
        duration_secs: Option<u64>,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            if chat.is_newsletter() {
                if duration_secs.is_some_and(|seconds| seconds != 0) {
                    return Err("channels support indefinite mute or unmute".to_string());
                }
                let muted = duration_secs != Some(0);
                live.client
                    .newsletter()
                    .set_admin_mute(&chat, muted)
                    .await
                    .map_err(|e| e.to_string())?;
                live.chat_store
                    .apply_channel_mutes(vec![(chat.to_string(), muted)])
                    .map_err(|e| e.to_string())?;
                live.chat_store.flush().await.map_err(|e| e.to_string())?;
                emit_hydrated_chat(&live, &ui_tx, &chat).await;
                return Ok(());
            }
            let target = app_state_chat_jid(&live.client, &chat).await;
            let actions = live.client.chat_actions();
            let mute_end_ms = match duration_secs {
                Some(0) => {
                    actions
                        .unmute_chat(&target)
                        .await
                        .map_err(|e| e.to_string())?;
                    None
                }
                Some(secs) => {
                    let until = mute_deadline_ms(whatsapp_rust::wacore::time::now_millis(), secs)
                        .ok_or_else(|| "mute duration is out of range".to_string())?;
                    actions
                        .mute_chat_until(&target, until)
                        .await
                        .map_err(|e| e.to_string())?;
                    Some(until)
                }
                None => {
                    actions
                        .mute_chat(&target)
                        .await
                        .map_err(|e| e.to_string())?;
                    Some(i64::MAX)
                }
            };
            let now = oxidezap_core::time::now_utc();
            if let Err(e) = live.chat_store.record_mute_chat(&chat, mute_end_ms, now) {
                log::warn!("mute_chat succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!("mute_chat succeeded remotely but could not be flushed locally: {e}");
            } else {
                emit_hydrated_chat(&live, &ui_tx, &chat).await;
            }
            Ok(())
        })
    }

    /// Archive or unarchive a conversation.
    pub fn archive_chat(&self, chat_jid: String, archive: bool) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = app_state_chat_jid(&live.client, &chat).await;
            let range = super::ops::latest_message_range(&live.chat_store, &chat, &target).await;
            let actions = live.client.chat_actions();
            if archive {
                actions
                    .archive_chat(&target, Some(range))
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                actions
                    .unarchive_chat(&target, Some(range))
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let now = oxidezap_core::time::now_utc();
            if let Err(e) = live.chat_store.record_archive_chat(&chat, archive, now) {
                log::warn!("archive_chat succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!("archive_chat succeeded remotely but could not be flushed locally: {e}");
            } else {
                emit_hydrated_chat(&live, &ui_tx, &chat).await;
            }
            Ok(())
        })
    }

    /// Mark a conversation unread, keeping whatever is behind it unread too.
    pub fn mark_chat_unread(&self, chat_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = app_state_chat_jid(&live.client, &chat).await;
            let range = super::ops::latest_message_range(&live.chat_store, &chat, &target).await;
            live.client
                .chat_actions()
                .mark_chat_as_read(&target, false, Some(range))
                .await
                .map_err(|e| e.to_string())?;
            let now = oxidezap_core::time::now_utc();
            if let Err(e) = live.chat_store.record_mark_chat_read(&chat, false, now) {
                log::warn!(
                    "mark_chat_unread succeeded remotely but could not be queued locally: {e}"
                );
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!(
                    "mark_chat_unread succeeded remotely but could not be flushed locally: {e}"
                );
            } else {
                emit_hydrated_chat(&live, &ui_tx, &chat).await;
            }
            Ok(())
        })
    }

    /// Pin a message inside a direct or group conversation.
    pub fn pin_message(
        &self,
        chat_jid: String,
        message_id: String,
        duration: oxidezap_core::PinDuration,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            if chat.is_newsletter() {
                return Err("pinning messages is not supported in channels".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            let participant = (!stored.from_me && super::participant_keyed_chat(&chat))
                .then_some(stored.sender_jid.clone());
            let app_chat = app_state_chat_jid(&live.client, &chat).await;
            let target = whatsapp_rust::MessageRef::new(
                &app_chat,
                whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                participant.as_ref(),
                stored.from_me,
            )
            .map_err(|e| e.to_string())?;
            let result = live
                .client
                .pin_message(&target, to_wa_pin_duration(duration))
                .await
                .map_err(|e| e.to_string())?;
            if let Err(error) = live
                .chat_store
                .record_operation(&chat, result.message_id.as_str())
            {
                log::warn!("pin was sent but its acknowledgement could not be tracked: {error}");
            }
            let now = oxidezap_core::time::now_utc();
            let own_sender = live
                .client
                .pn()
                .or_else(|| live.client.lid())
                .map(|j| j.to_non_ad_string())
                .unwrap_or_default();
            if let Err(e) =
                live.chat_store
                    .record_pin_in_chat(oxidezap_chat_store::PinInChatWrite {
                        chat: chat.clone(),
                        target_msg_id: message_id,
                        pin_msg_id: result.message_id.to_string(),
                        sender: own_sender,
                        pinned: true,
                        duration_secs: Some(duration.as_secs()),
                        timestamp: now,
                    })
            {
                log::warn!("pin_message succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!("pin_message succeeded remotely but could not be flushed locally: {e}");
            }
            let canonical_chat = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let mut pins = live
                .chat_store
                .pinned_messages(&canonical_chat, now.timestamp_millis())
                .await
                .unwrap_or_default();
            super::ops::hydrate_pin_senders(&live, &mut pins).await;
            let _ = ui_tx.send(oxidezap_core::UiEvent::ChatPinnedMessages {
                chat_jid: canonical_chat,
                pins,
            });
            Ok(())
        })
    }

    /// Unpin a previously pinned message inside a direct or group conversation.
    pub fn unpin_message(&self, chat_jid: String, message_id: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            if chat.is_newsletter() {
                return Err("unpinning messages is not supported in channels".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            let participant = (!stored.from_me && super::participant_keyed_chat(&chat))
                .then_some(stored.sender_jid.clone());
            let app_chat = app_state_chat_jid(&live.client, &chat).await;
            let target = whatsapp_rust::MessageRef::new(
                &app_chat,
                whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                participant.as_ref(),
                stored.from_me,
            )
            .map_err(|e| e.to_string())?;
            let result = live
                .client
                .unpin_message(&target)
                .await
                .map_err(|e| e.to_string())?;
            if let Err(error) = live
                .chat_store
                .record_operation(&chat, result.message_id.as_str())
            {
                log::warn!("unpin was sent but its acknowledgement could not be tracked: {error}");
            }
            let now = oxidezap_core::time::now_utc();
            let own_sender = live
                .client
                .pn()
                .or_else(|| live.client.lid())
                .map(|j| j.to_non_ad_string())
                .unwrap_or_default();
            if let Err(e) =
                live.chat_store
                    .record_pin_in_chat(oxidezap_chat_store::PinInChatWrite {
                        chat: chat.clone(),
                        target_msg_id: message_id,
                        pin_msg_id: result.message_id.to_string(),
                        sender: own_sender,
                        pinned: false,
                        duration_secs: None,
                        timestamp: now,
                    })
            {
                log::warn!("unpin_message succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!(
                    "unpin_message succeeded remotely but could not be flushed locally: {e}"
                );
            }
            let canonical_chat = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let mut pins = live
                .chat_store
                .pinned_messages(&canonical_chat, now.timestamp_millis())
                .await
                .unwrap_or_default();
            super::ops::hydrate_pin_senders(&live, &mut pins).await;
            let _ = ui_tx.send(oxidezap_core::UiEvent::ChatPinnedMessages {
                chat_jid: canonical_chat,
                pins,
            });
            Ok(())
        })
    }

    /// Star or unstar a message, syncing via WhatsApp App State and committing
    /// optimistically to the local store.
    pub fn star_message(
        &self,
        chat_jid: String,
        message_id: String,
        starred: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            let participant = (!stored.from_me && super::participant_keyed_chat(&chat))
                .then_some(stored.sender_jid.clone());
            let app_chat = app_state_chat_jid(&live.client, &chat).await;
            let target = whatsapp_rust::MessageRef::new(
                &app_chat,
                whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                participant.as_ref(),
                stored.from_me,
            )
            .map_err(|e| e.to_string())?;
            let actions = live.client.chat_actions();
            if starred {
                actions
                    .star_message(&target)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                actions
                    .unstar_message(&target)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            let now = oxidezap_core::time::now_utc();
            if let Err(e) = live.chat_store.record_star_message(
                &chat,
                &message_id,
                stored.from_me,
                participant,
                starred,
                now,
            ) {
                log::warn!("star_message succeeded remotely but could not be queued locally: {e}");
            } else if let Err(e) = live.chat_store.flush().await {
                log::warn!("star_message succeeded remotely but could not be flushed locally: {e}");
            }
            let canonical_chat = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let _ = ui_tx.send(oxidezap_core::UiEvent::MessageStarred {
                chat_jid: canonical_chat,
                message_id,
                starred,
            });
            Ok(())
        })
    }

    /// Appear online to everyone. Awaited, unlike the chat states: there is
    /// no bubble to rename on failure, so the answer is the only signal.
    pub fn set_available(&self) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .presence()
                .set_available()
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Appear offline to everyone. Awaited, like [`Self::set_available`].
    pub fn set_unavailable(&self) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .presence()
                .set_unavailable()
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Send the "recording audio" chat state. Fire and forget, like the
    /// composing and paused indicators it joins.
    pub fn send_recording(&self, jid_str: &str) {
        let session = self.session.clone();
        let jid_str = jid_str.to_string();

        self.exec.spawn(async move {
            let jid: Jid = match jid_str.parse() {
                Ok(j) => j,
                Err(e) => {
                    log::error!("Invalid JID {}: {}", observe_str(&jid_str), e);
                    return;
                }
            };

            let client = session
                .lock()
                .await
                .as_ref()
                .map(|live| live.client.clone());
            if let Some(client) = client
                && let Err(e) = client.chatstate().send_recording(&jid).await
            {
                log::warn!("Failed to send recording state: {}", e);
            }
        });
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ForwardFailure {
    pub sent: usize,
    pub detail: String,
}

#[cfg(test)]
mod composer_media_tests {
    use super::*;

    #[test]
    fn reusing_a_gif_keeps_animation_and_drops_the_original_caption_and_quote() {
        let mut video = wa::message::VideoMessage::default();
        video.gif_playback = Some(true);
        video.caption = Some("source chat caption".into());
        video.direct_path = Some("/media/gif".into());
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("source-reply".into());
        video.context_info = MessageField::some(context);
        let mut original = wa::Message::default();
        original.video_message = MessageField::some(video.clone());

        let outgoing = reusable_composer_media(&original).unwrap();
        let reused = outgoing.video_message.as_option().unwrap();
        assert_eq!(reused.gif_playback, Some(true));
        assert_eq!(reused.direct_path, video.direct_path);
        assert!(reused.caption.is_none());
        assert!(!reused.context_info.is_set());

        video.view_once = Some(true);
        original.video_message = MessageField::some(video.clone());
        assert!(reusable_composer_media(&original).is_none());
        video.view_once = None;
        video.gif_playback = None;
        original.video_message = MessageField::some(video);
        assert!(reusable_composer_media(&original).is_none());
    }

    #[test]
    fn reusing_an_animated_sticker_keeps_its_media() {
        let mut sticker = wa::message::StickerMessage::default();
        sticker.is_animated = Some(true);
        sticker.direct_path = Some("/media/sticker".into());
        let mut original = wa::Message::default();
        original.sticker_message = MessageField::some(sticker.clone());

        let outgoing = reusable_composer_media(&original).unwrap();
        assert_eq!(outgoing.sticker_message.as_option(), Some(&sticker));
    }
}

#[cfg(test)]
mod edit_tests {
    use super::*;
    #[test]
    fn edited_reply_retains_context_and_uses_the_sent_protocol_clock() {
        let context = {
            let mut constructed: wa::ContextInfo = Default::default();
            constructed.stanza_id = Some("QUOTED".into());
            constructed.participant = Some("peer@example.invalid".into());
            constructed.quoted_message = MessageField::some({
                let mut constructed: wa::Message = Default::default();
                constructed.conversation = Some("quoted".into());
                constructed
            });
            constructed
        };
        let original = {
            let mut constructed: wa::Message = Default::default();
            constructed.extended_text_message = MessageField::some({
                let mut constructed: wa::message::ExtendedTextMessage = Default::default();
                constructed.text = Some("original".into());
                constructed.context_info = MessageField::some(context.clone());
                constructed
            });
            constructed
        };
        let edited = edit_text_content(Some(&original), "replacement".into());
        let sent = {
            let mut constructed: wa::Message = Default::default();
            constructed.protocol_message = MessageField::some({
                let mut constructed: wa::message::ProtocolMessage = Default::default();
                constructed.timestamp_ms = Some(1_700_000_050_123);
                constructed.edited_message = MessageField::some(edited);
                constructed
            });
            constructed
        };
        let (body, timestamp) = sent_edit_content(&sent).unwrap();
        let extended = body.extended_text_message.as_option().unwrap();
        assert_eq!(extended.text.as_deref(), Some("replacement"));
        assert_eq!(extended.context_info.as_option().unwrap(), &context);
        assert_eq!(timestamp, 1_700_000_050_123);
    }
}

fn mute_deadline_ms(now_ms: i64, seconds: u64) -> Option<i64> {
    i64::try_from(seconds)
        .ok()?
        .checked_mul(1_000)?
        .checked_add(now_ms)
}

#[cfg(test)]
mod mute_deadline_tests {
    #[test]
    fn duration_uses_milliseconds_and_rejects_overflow() {
        assert_eq!(super::mute_deadline_ms(1000, 60), Some(61000));
        assert_eq!(super::mute_deadline_ms(1000, u64::MAX), None);
        assert_eq!(super::mute_deadline_ms(i64::MAX, 1), None);
    }
}

fn to_wa_pin_duration(duration: oxidezap_core::PinDuration) -> whatsapp_rust::PinDuration {
    match duration {
        oxidezap_core::PinDuration::Hours24 => whatsapp_rust::PinDuration::Hours24,
        oxidezap_core::PinDuration::Days7 => whatsapp_rust::PinDuration::Days7,
        oxidezap_core::PinDuration::Days30 => whatsapp_rust::PinDuration::Days30,
        oxidezap_core::PinDuration::Always => whatsapp_rust::PinDuration::Always,
    }
}

async fn emit_hydrated_chat(live: &super::Session, ui_tx: &super::ui_queue::Sender, chat: &Jid) {
    if let Ok(Some(entry)) = live.chat_store.chat(chat).await {
        let entries = WhatsAppClient::with_alias_rows(
            &live.chat_store,
            &live.client,
            &live.names,
            vec![entry],
        )
        .await;
        if let Ok(mut chats) = WhatsAppClient::hydrate_entries(
            &live.chat_store,
            &live.client,
            &live.names,
            entries,
            WhatsAppClient::attach_page,
        )
        .await
            && !chats.is_empty()
        {
            WhatsAppClient::attach_avatar_descriptors(&live.chat_store, &mut chats).await;
            let _ = ui_tx.send(oxidezap_core::UiEvent::HistoryLoaded {
                chats,
                complete: false,
                next: None,
            });
        }
    }
}

async fn forward_one(
    session: &super::SessionSlot,
    source_chat_jid: &str,
    message_id: &str,
    target_chat_jid: &str,
) -> Result<SendId, String> {
    let source: Jid = source_chat_jid
        .parse()
        .map_err(|_| "not a chat address".to_string())?;
    let target: Jid = target_chat_jid
        .parse()
        .map_err(|_| "not a chat address".to_string())?;
    let Some(live) = session.lock().await.clone() else {
        return Err("no session yet".to_string());
    };
    let stored = live
        .chat_store
        .message(&source, message_id)
        .await
        .map_err(|e| format!("database query failed: {e}"))?
        .ok_or_else(|| "message not found".to_string())?;
    let Some(proto) = stored.message.map(|boxed| *boxed) else {
        return Err("that message has no forwardable content".to_string());
    };
    let result = live
        .client
        .forward_message(target.clone(), &proto)
        .await
        .map_err(|e| e.to_string())?;
    if let Err(error) = live
        .chat_store
        .record_operation(&target, result.message_id.as_str())
    {
        log::warn!("message was forwarded but its acknowledgement could not be tracked: {error}");
    }
    Ok(result.message_id.into_string())
}
