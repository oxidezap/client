//! Unsolicited events published by the daemon over the IPC connection.

use serde::{Deserialize, Serialize};

use crate::dto::{ChatDto, ConnectionStatusDto, MessageDto, PresenceState};

/// Author of the original message, from the receiving account's perspective.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RevokeAuthor {
    Own,
    DirectPeer,
    Participant {
        jid: String,
        alternate: Option<String>,
    },
}

impl RevokeAuthor {
    pub fn matches(&self, from_me: bool, sender: &str) -> bool {
        match self {
            Self::Own => from_me,
            Self::DirectPeer => !from_me,
            Self::Participant { jid, alternate } => {
                if from_me || sender.is_empty() {
                    return false;
                }
                let matches = |bare: &str| {
                    if bare == sender {
                        return true;
                    }
                    let Some((user, server)) = sender.split_once('@') else {
                        return false;
                    };
                    let Some((user, _)) = user.split_once(':') else {
                        return false;
                    };
                    bare.split_once('@') == Some((user, server))
                };
                matches(jid) || alternate.as_deref().is_some_and(matches)
            }
        }
    }
}

/// Lifecycle and state changes pushed to subscribed clients.
#[allow(clippy::large_enum_variant)]
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data", rename_all = "snake_case")]
pub enum DaemonEvent {
    /// Connection state to WhatsApp changed.
    ConnectionChanged(ConnectionStatusDto),
    /// New message arrived or existing message status updated.
    MessageReceived(MessageDto),
    /// Message was revoked/deleted for everyone.
    MessageRevoked {
        author: RevokeAuthor,
        chat_jid: String,
        message_id: String,
    },
    EventResponsesUpdated {
        chat_jid: String,
        event_id: String,
        rsvps: Vec<crate::dto::RsvpDto>,
        my_rsvp: Option<crate::dto::RsvpStatus>,
    },
    PollVotesUpdated {
        chat_jid: String,
        poll_id: String,
        voters: Vec<Vec<String>>,
        my_votes: Vec<u32>,
    },
    ReactionReceived {
        chat_jid: String,
        message_id: String,
        target_author: Option<String>,
        sender: String,
        emoji: String,
    },
    /// A chat was updated (unread count, last message, pinned, muted).
    ChatUpdated(ChatDto),
    /// Peer presence state changed.
    PresenceChanged {
        chat_jid: String,
        sender_jid: String,
        state: PresenceState,
    },
    /// Progress notification during sync or backfill.
    SyncProgress { percent: f32, message: String },
}
