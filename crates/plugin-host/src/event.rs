//! The value a plugin reads through a handle.
//!
//! Nothing here is serialized. A [`UiEvent`] becomes a short list of
//! `(field, value)` pairs once, when it is delivered, and the plugin reads
//! back only what it touches — which is the whole reason the ABI is built on
//! handles rather than on a payload. An autoreply that looks at the text and
//! the chat pays for two strings out of an event that has a dozen fields on
//! it, and a plugin subscribed to a kind it then ignores pays for the match
//! statement below and nothing else.
//!
//! The pairs are a `Vec` and lookup is a linear scan. No event here holds
//! more than a dozen, and a map would cost a hash per read to save a
//! comparison per read.

use oxidezap_core::{MediaType, UiEvent};
use oxidezap_plugin_abi as abi;
use oxidezap_plugin_abi::fields;

/// One field's value, in the three shapes the ABI can answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Value {
    Str(String),
    Int(i64),
    /// A repeated string field, reached through `oxi_field_len` and
    /// `oxi_field_at`.
    List(Vec<String>),
}

/// One delivery: what kind it is, and what it holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    pub kind: i32,
    fields: Vec<(i32, Value)>,
}

impl Event {
    /// An event of `kind` with nothing on it. Used for the kinds whose whole
    /// content is added by the caller — a timer, a UI action.
    #[must_use]
    pub fn new(kind: i32) -> Self {
        Self {
            kind,
            fields: Vec::new(),
        }
    }

    /// Add a field, skipping an empty string.
    ///
    /// The absence rule from the ABI docs, enforced at the one place a value
    /// enters: an empty string and a missing one must not be distinguishable
    /// by a reader, so the host never stores one that would be.
    pub fn str(mut self, field: i32, value: impl Into<String>) -> Self {
        let value = value.into();
        if !value.is_empty() {
            self.fields.push((field, Value::Str(value)));
        }
        self
    }

    /// Add an integer, skipping a zero — which is what an absent one reads
    /// back as anyway.
    pub fn int(mut self, field: i32, value: i64) -> Self {
        if value != 0 {
            self.fields.push((field, Value::Int(value)));
        }
        self
    }

    /// Add a boolean as `1`. A false one is not stored, by the same rule.
    pub fn flag(self, field: i32, value: bool) -> Self {
        self.int(field, i64::from(value))
    }

    pub fn list(mut self, field: i32, values: Vec<String>) -> Self {
        if !values.is_empty() {
            self.fields.push((field, Value::List(values)));
        }
        self
    }

    /// What `field` holds, if anything.
    #[must_use]
    pub fn get(&self, field: i32) -> Option<&Value> {
        self.fields
            .iter()
            .find(|(f, _)| *f == field)
            .map(|(_, v)| v)
    }
}

/// Turn a session event into what a plugin sees, or `None` for one no plugin
/// kind covers.
///
/// The mapping is deliberately lossy and coarser than [`UiEvent`]: a plugin
/// asks for "messages", not for each of the events a message produces. What
/// is dropped here is everything a plugin has no way to act on — a QR code it
/// cannot show, a history load it has nowhere to put, a video frame it cannot
/// decode.
#[must_use]
pub fn from_session(event: &UiEvent) -> Option<Event> {
    use fields::{call, connection, media, receipt};

    // `Sent` is the session's live projection of a server acknowledgement,
    // not a peer receipt. The plugin ABI's weakest receipt means "reached the
    // device", so translating this as Delivered would overstate the event and
    // then publish the real delivery a second time.
    if matches!(
        event,
        UiEvent::ReceiptReceived {
            receipt_type: oxidezap_core::ReceiptType::Sent,
            ..
        }
    ) {
        return None;
    }

    Some(match event {
        UiEvent::MessageReceived {
            chat_jid,
            message,
            sender_name,
            ..
        } => Event::new(abi::kinds::MESSAGE)
            .str(fields::CHAT_JID, chat_jid.clone())
            .flag(fields::IS_GROUP, is_group(chat_jid))
            .str(fields::MESSAGE_ID, message.id.clone())
            // Flattened, because a plugin matching on text should not have to
            // know that `*ping*` is the same word as `ping`. The markers are
            // presentation, and the one surface here that would have to parse
            // them is the one least equipped to.
            .str(
                fields::TEXT,
                if message.view_once.is_some() {
                    message.preview_text()
                } else {
                    oxidezap_core::plain_message_text(&message.content).into_owned()
                },
            )
            .flag(fields::FROM_ME, message.is_from_me)
            .int(fields::TIMESTAMP_MS, message.timestamp.timestamp_millis())
            // Only in a group. In a one-to-one chat the sender *is* the chat,
            // and repeating it would make "who wrote this" look like a
            // question worth asking there.
            .str(
                fields::SENDER_JID,
                if is_group(chat_jid) {
                    message.sender.clone()
                } else {
                    String::new()
                },
            )
            .str(
                fields::SENDER_NAME,
                sender_name
                    .clone()
                    .or_else(|| message.sender_name.clone())
                    .unwrap_or_default(),
            )
            .flag(fields::REVOKED, message.revoked)
            .int(
                fields::MEDIA_KIND,
                message
                    .media
                    .as_ref()
                    .filter(|_| message.view_once.is_none())
                    .map_or(media::NONE, |m| match m.media_type {
                        MediaType::Image => media::IMAGE,
                        MediaType::Video => media::VIDEO,
                        MediaType::Audio => media::AUDIO,
                        MediaType::Document => media::DOCUMENT,
                        MediaType::Sticker => media::STICKER,
                    }),
            )
            .str(
                fields::QUOTED_ID,
                message
                    .quoted
                    .as_ref()
                    .map(|q| q.message_id.clone())
                    .unwrap_or_default(),
            ),

        UiEvent::Connected => {
            Event::new(abi::kinds::CONNECTION).int(fields::CONNECTION_STATE, connection::CONNECTED)
        }
        // The state a front end is given for this same event
        // (`session_bridge` translates it to `ConnectionState::Connecting`),
        // and without it `connection::CONNECTING` is a value the ABI defines
        // and nothing can ever observe: a plugin watching the connection
        // would see nothing at all until pairing or a connection finished.
        UiEvent::InitComplete => {
            Event::new(abi::kinds::CONNECTION).int(fields::CONNECTION_STATE, connection::CONNECTING)
        }
        UiEvent::Disconnected(reason) => Event::new(abi::kinds::CONNECTION)
            .int(fields::CONNECTION_STATE, connection::DISCONNECTED)
            .str(fields::REASON, reason.clone()),
        UiEvent::LoggedOut(reason) => Event::new(abi::kinds::CONNECTION)
            .int(fields::CONNECTION_STATE, connection::LOGGED_OUT)
            .str(fields::REASON, reason.clone()),
        // A pair code and a QR are two credentials for one state, and a
        // plugin has no way to show either. What it can act on is that the
        // account is not usable yet.
        UiEvent::QrCode { .. } | UiEvent::PairCode { .. } => {
            Event::new(abi::kinds::CONNECTION).int(fields::CONNECTION_STATE, connection::PAIRING)
        }
        UiEvent::PairSuccess => {
            Event::new(abi::kinds::CONNECTION).int(fields::CONNECTION_STATE, connection::SYNCING)
        }

        UiEvent::ReceiptReceived {
            chat_jid,
            message_ids,
            receipt_type,
        } => Event::new(abi::kinds::RECEIPT)
            .str(fields::CHAT_JID, chat_jid.clone())
            .flag(fields::IS_GROUP, is_group(chat_jid))
            .int(
                fields::RECEIPT_KIND,
                match receipt_type {
                    oxidezap_core::ReceiptType::Read | oxidezap_core::ReceiptType::ReadSelf => {
                        receipt::READ
                    }
                    oxidezap_core::ReceiptType::Played | oxidezap_core::ReceiptType::PlayedSelf => {
                        receipt::PLAYED
                    }
                    // Delivered, and anything the library adds later. A
                    // receipt kind this host does not recognise is still a
                    // receipt, and reporting the weakest of them is the
                    // reading that cannot overstate what happened.
                    _ => receipt::DELIVERED,
                },
            )
            .list(fields::MESSAGE_IDS, message_ids.clone()),

        UiEvent::ReactionReceived {
            chat_jid,
            message_id,
            sender,
            emoji,
            ..
        } => Event::new(abi::kinds::REACTION)
            .str(fields::CHAT_JID, chat_jid.clone())
            .flag(fields::IS_GROUP, is_group(chat_jid))
            .str(fields::MESSAGE_ID, message_id.clone())
            .str(fields::SENDER_JID, sender.clone())
            .str(fields::EMOJI, emoji.clone()),

        UiEvent::ChatPresence {
            chat_jid,
            sender_jid,
            sender_name,
            composing,
        } => Event::new(abi::kinds::PRESENCE)
            .str(fields::CHAT_JID, chat_jid.clone())
            .flag(fields::IS_GROUP, is_group(chat_jid))
            .str(fields::SENDER_JID, sender_jid.clone())
            .str(fields::SENDER_NAME, sender_name.clone().unwrap_or_default())
            .flag(fields::COMPOSING, composing.is_some()),

        UiEvent::IncomingCall(call) => Event::new(abi::kinds::CALL)
            .str(fields::CALL_ID, call.call_id.clone())
            .int(fields::CALL_EVENT, call::INCOMING)
            .flag(fields::CALL_IS_VIDEO, call.is_video)
            .str(fields::PEER_JID, call.caller_jid.clone()),
        UiEvent::OutgoingCallStarted {
            call_id,
            recipient_jid,
            is_video,
            ..
        } => Event::new(abi::kinds::CALL)
            .str(fields::CALL_ID, call_id.clone())
            .int(fields::CALL_EVENT, call::OUTGOING)
            .flag(fields::CALL_IS_VIDEO, *is_video)
            .str(fields::PEER_JID, recipient_jid.clone()),
        UiEvent::CallAnswered { call_id, is_video } => Event::new(abi::kinds::CALL)
            .str(fields::CALL_ID, call_id.clone())
            .int(fields::CALL_EVENT, call::ANSWERED)
            .flag(fields::CALL_IS_VIDEO, *is_video),
        // The other way a call becomes one people are talking through: the
        // peer accepted the one *this* side placed. Without it a plugin
        // watching an outgoing call sees it start and end with nothing in
        // between, and can never tell a call that connected from one nobody
        // picked up. It carries no `CALL_IS_VIDEO`, deliberately: what an
        // outgoing call went out as was said by `OUTGOING`, under the same
        // id, and answering here from a stanza that does not say would be
        // inventing it.
        UiEvent::CallAccepted(call_id) => Event::new(abi::kinds::CALL)
            .str(fields::CALL_ID, call_id.clone())
            .int(fields::CALL_EVENT, call::ANSWERED),
        // Both ways a call can stop being one. `CallEndedElsewhere` is the
        // same fact to a plugin, which has no local record to correct.
        UiEvent::CallEnded(call_id) | UiEvent::CallEndedElsewhere(call_id) => {
            Event::new(abi::kinds::CALL)
                .str(fields::CALL_ID, call_id.clone())
                .int(fields::CALL_EVENT, call::ENDED)
        }

        _ => return None,
    })
}

/// Which kind an event will become, without building it.
///
/// Asked first, because converting is the expensive half: a receipt clones
/// its whole list of message ids, and an account's ordinary traffic is
/// receipts and presence. A plugin subscribed to messages alone would
/// otherwise pay for every one of them, only for the loop to throw the
/// result away — and go on paying after every plugin had stopped.
///
/// It must answer for exactly the events [`from_session`] converts. The one
/// test that matters is that they agree, which
/// `every_converted_event_is_one_the_filter_admits` holds.
#[must_use]
pub fn kind_of(event: &UiEvent) -> Option<i32> {
    if matches!(
        event,
        UiEvent::ReceiptReceived {
            receipt_type: oxidezap_core::ReceiptType::Sent,
            ..
        }
    ) {
        return None;
    }
    Some(match event {
        UiEvent::MessageReceived { .. } => abi::kinds::MESSAGE,
        UiEvent::InitComplete
        | UiEvent::Connected
        | UiEvent::Disconnected(_)
        | UiEvent::LoggedOut(_)
        | UiEvent::QrCode { .. }
        | UiEvent::PairCode { .. }
        | UiEvent::PairSuccess => abi::kinds::CONNECTION,
        UiEvent::ReceiptReceived { .. } => abi::kinds::RECEIPT,
        UiEvent::ReactionReceived { .. } => abi::kinds::REACTION,
        UiEvent::ChatPresence { .. } => abi::kinds::PRESENCE,
        UiEvent::IncomingCall(_)
        | UiEvent::OutgoingCallStarted { .. }
        | UiEvent::CallAnswered { .. }
        | UiEvent::CallAccepted(_)
        | UiEvent::CallEnded(_)
        | UiEvent::CallEndedElsewhere(_) => abi::kinds::CALL,
        _ => return None,
    })
}

/// Whether a JID names a group conversation.
///
/// Derived here rather than carried, because it is a property of the
/// identifier and the session event does not say. A plugin filtering "only
/// answer in one-to-one chats" is the first thing anyone writes, and making
/// it parse a JID would put a second, worse JID parser in every plugin.
fn is_group(jid: &str) -> bool {
    jid.ends_with("@g.us")
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::{MessageStatus, fixtures};

    /// The sender is the peer whatever `chat` is, so the group case below has
    /// a sender that is not the chat — which is the only case that maps one.
    fn message(chat: &str, text: &str, from_me: bool) -> UiEvent {
        let mut message = fixtures::message("MSG1", fixtures::PEER, text);
        message.sender_name = Some("Ana".into());
        message.is_from_me = from_me;
        message.status = MessageStatus::Delivered;
        UiEvent::MessageReceived {
            chat_jid: chat.into(),
            message: Box::new(message),
            sender_name: None,
            chat_name: None,
            notification_allowed: false,
            notification_title: None,
            notification_archived: None,
            chat_muted_until_ms: None,
        }
    }

    #[test]
    fn view_once_messages_expose_only_the_label_to_plugins() {
        let mut event = message(fixtures::PEER, "private", false);
        let UiEvent::MessageReceived { message, .. } = &mut event else {
            unreachable!()
        };
        message.view_once = Some(oxidezap_core::ViewOnceContent {
            kind: oxidezap_core::ViewOnceKind::Image,
            available: true,
        });
        message.media = Some(fixtures::image(vec![1]));
        let observed = from_session(&event).unwrap();
        assert_eq!(
            observed.get(fields::TEXT),
            Some(&Value::Str("① Photo".into()))
        );
        assert_eq!(observed.get(fields::MEDIA_KIND), None);
    }

    #[test]
    fn a_message_carries_what_a_filter_needs() {
        let ev = from_session(&message(fixtures::PEER, "ping", false)).expect("mapped");
        assert_eq!(ev.kind, abi::kinds::MESSAGE);
        assert_eq!(
            ev.get(fields::CHAT_JID),
            Some(&Value::Str(fixtures::PEER.into()))
        );
        assert_eq!(ev.get(fields::TEXT), Some(&Value::Str("ping".into())));
        assert_eq!(
            ev.get(fields::TIMESTAMP_MS),
            Some(&Value::Int(1_700_000_000_000))
        );
    }

    /// The absence rule, at the one place values enter: false and zero are
    /// never stored, so a reader cannot tell "not set" from "set to the
    /// default" — which is exactly the guarantee the ABI makes.
    #[test]
    fn a_default_is_not_stored() {
        let ev = from_session(&message(fixtures::PEER, "ping", false)).expect("mapped");
        assert_eq!(ev.get(fields::FROM_ME), None);
        assert_eq!(ev.get(fields::REVOKED), None);
        assert_eq!(ev.get(fields::MEDIA_KIND), None);
        // And a one-to-one chat says nothing about a sender, because the
        // sender is the chat.
        assert_eq!(ev.get(fields::SENDER_JID), None);
        assert_eq!(ev.get(fields::IS_GROUP), None);
    }

    #[test]
    fn a_group_names_its_sender() {
        let ev = from_session(&message(fixtures::GROUP, "hi", false)).expect("mapped");
        assert_eq!(ev.get(fields::IS_GROUP), Some(&Value::Int(1)));
        assert_eq!(
            ev.get(fields::SENDER_JID),
            Some(&Value::Str(fixtures::PEER.into()))
        );
    }

    /// Emphasis markers are presentation. A plugin matching on words should
    /// not have to know that `*ping*` is the same word.
    #[test]
    fn text_arrives_without_its_markup() {
        let ev = from_session(&message(fixtures::PEER, "*ping* me", false)).expect("mapped");
        assert_eq!(ev.get(fields::TEXT), Some(&Value::Str("ping me".into())));
    }

    #[test]
    fn an_event_no_kind_covers_is_not_delivered() {
        assert!(from_session(&UiEvent::Error("boom".into())).is_none());
    }

    /// Every state the ABI names has to be reachable, or it is a constant
    /// that documents something a plugin can never see. `CONNECTING` is the
    /// one that was: it is what a front end is told when the session starts,
    /// and a plugin heard nothing until pairing or a connection finished.
    #[test]
    fn the_session_starting_arrives_as_connecting() {
        let ev = from_session(&UiEvent::InitComplete).expect("mapped");
        assert_eq!(ev.kind, abi::kinds::CONNECTION);
        // Carried by *not* being carried, which is the absence rule doing
        // exactly what it is for: `CONNECTING` is zero, an integer field of
        // zero is not stored, and `oxi_field_i64` answers zero for a field
        // that is not there. The state a plugin reads is the state that was
        // sent, and the frame is a byte shorter.
        assert_eq!(fields::connection::CONNECTING, 0);
        assert_eq!(ev.get(fields::CONNECTION_STATE), None);
    }
}
