//! One row of a conversation.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;

use super::media::{MediaContent, MediaType};
use super::{fallback_sender_name, is_false};
use crate::message_status::MessageStatus;
use crate::quoted::QuotedMessage;
use crate::system_notice::SystemNotice;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionSticker {
    pub download: crate::DownloadableMedia,
    pub thumbnail: Option<String>,
}

/// A chat message
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatMessage {
    /// Unique message ID
    pub id: String,
    /// Sender identifier (JID)
    pub sender: String,
    /// Sender's display name (push name, for group chats)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    /// Message text content
    pub content: String,
    /// Whether the body is text rather than a projection of another message kind.
    #[serde(default)]
    pub is_text: bool,
    /// When the message was sent/received
    pub timestamp: DateTime<Utc>,
    /// Whether this message was sent by the current user
    pub is_from_me: bool,
    /// Whether the message has been read
    pub is_read: bool,
    /// Optional media content
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub media: Option<MediaContent>,
    /// Reactions on this message (emoji -> list of sender JIDs)
    #[serde(default, skip_serializing_if = "HashMap::is_empty")]
    pub reactions: HashMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub reaction_stickers: std::collections::BTreeMap<String, ReactionSticker>,
    /// How far an outgoing message got. Meaningless for an incoming one:
    /// read it through [`Self::delivery`], which returns `None` there rather
    /// than reporting our own send state for someone else's message.
    pub status: MessageStatus,
    /// The message this one replies to, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quoted: Option<QuotedMessage>,
    /// Whether the sender took this message back.
    ///
    /// Kept as a fact rather than left implicit in the "[Message deleted]"
    /// text it produces: a tombstone is still a row, and the surfaces that
    /// have to know it is one — the status feed, which must not offer a
    /// deleted update to watch — should not have to recognise a sentence.
    #[serde(default, skip_serializing_if = "is_false")]
    pub revoked: bool,
    /// The store has accepted at least one edit to this message.
    #[serde(default, skip_serializing_if = "is_false")]
    pub edited: bool,
    /// Set when nobody typed this: a call record, a group change. Such a row
    /// has no author and no ticks, and renders centred rather than as a bubble.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub system: Option<SystemNotice>,
    /// A poll this message opens, if it is one. Tallies are not carried:
    /// votes arrive as separate updates and counting them is a separate
    /// pass, so what a bubble draws is the question and what can be voted
    /// on. `None` on every other message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<PollContent>,
    /// Template, interactive card or business response.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub business: Option<crate::BusinessContent>,
    /// Monotonic server id for posts in `@newsletter` channels.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_server_id: Option<u64>,
    /// View count for channel posts when the viewer's role entitles them to it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub views_count: Option<u64>,
    /// Whether this message is starred.
    #[serde(default, skip_serializing_if = "is_false")]
    pub starred: bool,
    /// Whether this message was forwarded from another chat.
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_forwarded: bool,
    /// Pin expiry timestamp in unix milliseconds (`i64::MAX` = no expiry) when pinned.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pinned_until_ms: Option<i64>,
    /// Parsed shared vCard contacts when this is a contact message.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<SharedContact>,
    /// Parsed event metadata when this is an event message.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<EventContent>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub view_once: Option<ViewOnceContent>,
    /// Metadata for a sealed scheduled message envelope.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<ScheduledContent>,
    /// Album metadata when this is an album header or media child belonging to an album.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<AlbumContent>,
    /// Sticker pack metadata when this is a `sticker_pack_message`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker_pack: Option<StickerPackContent>,
    /// Link preview metadata carried by an `ExtendedTextMessage`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub link_preview: Option<LinkPreview>,
    /// Channel metadata when this message was forwarded from a `@newsletter`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forwarded_channel: Option<ForwardedChannel>,
    /// Solid background colour (ARGB) carried on WhatsApp text status updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_background_argb: Option<u32>,
    /// Font style enum value carried on WhatsApp text status updates.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status_font: Option<i32>,
}

/// Source channel metadata carried on messages forwarded from a `@newsletter`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ForwardedChannel {
    pub newsletter_jid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub newsletter_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_message_id: Option<u64>,
}

/// Aggregated vote tally and known voter JIDs for one poll option.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollOptionVotes {
    #[serde(default)]
    pub count: u32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub voters: Vec<String>,
}

/// Link preview metadata carried by an `ExtendedTextMessage`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkPreview {
    pub url: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<Vec<u8>>,
}

/// Album metadata carried by an `album_message` header or its child media items.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AlbumContent {
    #[serde(default)]
    pub expected_image_count: u32,
    #[serde(default)]
    pub expected_video_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_album_id: Option<String>,
}

/// Sticker pack metadata parsed from `sticker_pack_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerPackContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tray_icon_file_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub thumbnail: Option<crate::DownloadableMedia>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub archive: Option<crate::DownloadableMedia>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub stickers: Vec<StickerPackEntry>,
    pub pack_id: String,
    pub name: String,
    pub publisher: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default)]
    pub sticker_count: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StickerPackEntry {
    pub file_name: String,
    pub is_animated: bool,
    pub emojis: Vec<String>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ViewOnceKind {
    Text,
    Image,
    Video,
    Audio,
    Document,
    Unknown,
}
impl ViewOnceKind {
    pub fn preview(self) -> String {
        format!("① {}", self.label())
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Image => "Photo",
            Self::Video => "Video",
            Self::Audio => "Voice message",
            Self::Document => "Document",
            Self::Unknown => "View once",
        }
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ViewOnceContent {
    pub kind: ViewOnceKind,
    pub available: bool,
}

/// Structured contact card parsed from `contact_message` / `contacts_array_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedContact {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    pub vcard: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EventRsvpStatus {
    Going,
    NotGoing,
    Maybe,
    Unknown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventRsvpEntry {
    pub responder_jid: String,
    pub status: EventRsvpStatus,
    pub extra_guests: i32,
    pub timestamp_ms: i64,
}

/// Structured metadata parsed from an `event_message`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EventContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rsvps: Vec<EventRsvpEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_rsvp: Option<EventRsvpStatus>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_link: Option<String>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_canceled: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub extra_guests_allowed: bool,
}

/// Metadata for a sealed scheduled message envelope.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduledContent {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal_key_id: Option<String>,
    /// When WhatsApp will reveal it, unix milliseconds. `None` when the
    /// envelope arrived without its own-device metadata (a peer's pending
    /// message, whose time only the server and sender know).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at_ms: Option<i64>,
}

/// What a failed message can be sent again as.
///
/// Borrowed from the message, because the common caller only wants to know
/// whether there is anything here at all.
pub enum Resend<'a> {
    Text(&'a str),
    VoiceNote(&'a MediaContent),
}

/// A poll a message opens: its question and its votable options.
///
/// Tallies are deliberately absent — see [`ChatMessage::poll`]. One entry
/// per raw creation option, in raw order: an unnamed option is an empty
/// placeholder the bubble draws nothing for and the vote refuses, so named
/// choices keep the indexes the ballot resolves..
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollContent {
    pub question: String,
    pub options: Vec<String>,
    /// How many options one vote may select. One on every creation this
    /// client has seen; carried because the protocol allows more.
    pub selectable_count: u32,
    /// Whether this poll is a quiz (`PollType::QUIZ`).
    #[serde(default, skip_serializing_if = "is_false")]
    pub is_quiz: bool,
    /// Option indices selected by the current user, when decrypted locally.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub my_votes: Vec<u32>,
    /// Whether the current user has voted in this poll (true even if the
    /// encrypted ballot could not be decrypted locally).
    #[serde(default, skip_serializing_if = "is_false")]
    pub my_voted: bool,
    /// Per-option vote counts and voter JIDs hydrated from stored ballots.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub option_votes: Vec<PollOptionVotes>,
}

/// Metadata for the sidebar, which can receive a summary before the message page.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PreviewKind {
    Poll { voters: u32 },
    Event { responses: u32, canceled: bool },
    Business(crate::BusinessKind),
    ViewOnce(ViewOnceKind),
    Reaction,
    Edited,
    Revoked,
    ForwardedChannel,
}

impl PreviewKind {
    pub fn poll(options: &[PollOptionVotes]) -> Self {
        // Multiple selections from one voter count once. Channel aggregates
        // can carry counts without identities.
        let mut voters = std::collections::HashSet::new();
        let mut anonymous = 0u32;
        for option in options {
            voters.extend(option.voters.iter().map(String::as_str));
            anonymous =
                anonymous.saturating_add(option.count.saturating_sub(option.voters.len() as u32));
        }
        Self::Poll {
            voters: anonymous.saturating_add(voters.len() as u32),
        }
    }
}

impl ChatMessage {
    pub fn preview_kind(&self) -> Option<PreviewKind> {
        self.delivered_preview_kind(None)
    }

    /// A duplicate creation carries no replies. Only a tally update or a
    /// hydrated snapshot can explicitly reset the count to zero.
    pub fn delivered_preview_kind(&self, previous: Option<PreviewKind>) -> Option<PreviewKind> {
        if self.revoked {
            Some(PreviewKind::Revoked)
        } else if let Some(once) = self.view_once {
            Some(PreviewKind::ViewOnce(once.kind))
        } else if let Some(poll) = &self.poll {
            if poll.option_votes.is_empty() && matches!(previous, Some(PreviewKind::Poll { .. })) {
                return previous;
            }
            Some(PreviewKind::poll(&poll.option_votes))
        } else if let Some(event) = &self.event {
            if !event.is_canceled
                && event.rsvps.is_empty()
                && matches!(previous, Some(PreviewKind::Event { .. }))
            {
                return previous;
            }
            Some(PreviewKind::Event {
                responses: event.rsvps.len() as u32,
                canceled: event.is_canceled,
            })
        } else if let Some(business) = &self.business {
            Some(PreviewKind::Business(business.kind))
        } else if self.edited {
            Some(PreviewKind::Edited)
        } else {
            self.forwarded_channel
                .as_ref()
                .map(|_| PreviewKind::ForwardedChannel)
        }
    }

    /// What to draw for whoever wrote this: the name somebody has for them,
    /// or the number if nobody has one yet.
    ///
    /// The number is produced here rather than stored in `sender_name`,
    /// because that field only ever gains a value —
    /// [`Chat::update_participant`](super::Chat::update_participant) fills
    /// blanks. A row stamped with a number
    /// could never take the push name that arrives a second later, so the
    /// same person would read as a number on their reloaded bubbles and by
    /// name on their new ones.
    pub fn author_label(&self) -> std::borrow::Cow<'_, str> {
        match &self.sender_name {
            Some(name) => std::borrow::Cow::Borrowed(name),
            None => fallback_sender_name(&self.sender),
        }
    }

    /// Create a new outgoing message
    pub fn new_outgoing(id: String, content: String) -> Self {
        Self {
            id,
            sender: "Me".to_string(),
            sender_name: None,
            content,
            is_text: true,
            timestamp: crate::time::now_utc(),
            is_from_me: true,
            is_read: false,
            media: None,
            reactions: HashMap::new(),
            reaction_stickers: Default::default(),
            status: MessageStatus::Pending,
            quoted: None,
            revoked: false,
            edited: false,
            system: None,
            poll: None,
            business: None,
            channel_server_id: None,
            views_count: None,
            starred: false,
            is_forwarded: false,
            pinned_until_ms: None,
            contacts: Vec::new(),
            event: None,
            scheduled: None,
            album: None,
            sticker_pack: None,
            view_once: None,
            link_preview: None,
            forwarded_channel: None,
            status_background_argb: None,
            status_font: None,
        }
    }

    /// Create a new outgoing message with media
    pub fn new_outgoing_with_media(id: String, content: String, media: MediaContent) -> Self {
        Self {
            media: Some(media),
            is_text: false,
            ..Self::new_outgoing(id, content)
        }
    }

    /// Create a new incoming message
    #[allow(dead_code)]
    pub fn new_incoming(id: String, sender: String, content: String) -> Self {
        Self {
            id,
            sender,
            sender_name: None,
            content,
            is_text: true,
            timestamp: crate::time::now_utc(),
            is_from_me: false,
            is_read: false,
            media: None,
            reactions: HashMap::new(),
            reaction_stickers: Default::default(),
            status: MessageStatus::default(),
            quoted: None,
            revoked: false,
            edited: false,
            system: None,
            poll: None,
            business: None,
            channel_server_id: None,
            views_count: None,
            starred: false,
            is_forwarded: false,
            pinned_until_ms: None,
            contacts: Vec::new(),
            event: None,
            scheduled: None,
            album: None,
            sticker_pack: None,
            view_once: None,
            link_preview: None,
            forwarded_channel: None,
            status_background_argb: None,
            status_font: None,
        }
    }

    /// How far this message got, or `None` when it is not ours to report.
    pub fn delivery(&self) -> Option<MessageStatus> {
        self.is_from_me.then_some(self.status)
    }

    /// The ticks to draw, given whether this conversation is with your own
    /// number.
    ///
    /// A message to yourself has been read by the only person who could read
    /// it, and every WhatsApp client shows it as read the moment it lands. No
    /// receipt ever arrives to say so — the peer that would send one is this
    /// account — so a status derived from receipts alone sits on one grey tick
    /// for good. The rule lives here rather than in a renderer because the
    /// timeline and the chat list both draw those ticks and would otherwise
    /// have to agree by hand.
    pub fn delivery_in(&self, is_self_chat: bool) -> Option<MessageStatus> {
        let status = self.delivery()?;
        // Not a blanket promotion: a send that is still pending or has failed
        // says something true about this device, and claiming it was read
        // would be a lie about a message that never left.
        if is_self_chat && status.has_left_this_device() {
            return Some(MessageStatus::Read);
        }
        Some(status)
    }

    /// Whether the send failed, which is what the bubble draws in red.
    pub fn is_failed(&self) -> bool {
        self.is_from_me && self.status.is_failed()
    }

    /// Only a missed incoming call can badge a conversation among system rows.
    pub fn is_unread_incoming(&self) -> bool {
        !self.is_from_me
            && !self.is_read
            && !self.revoked
            && self.scheduled.is_none()
            && match &self.system {
                None => true,
                Some(SystemNotice::Call(call)) => call.is_missed_inbound(),
                Some(SystemNotice::GroupChanged(_) | SystemNotice::GroupMembership(_)) => false,
            }
    }

    /// Apply an accepted deletion without retaining displayable original content.
    pub fn mark_revoked(&mut self) {
        self.revoked = true;
        self.is_forwarded = false;
        self.forwarded_channel = None;
        self.content = "[Message deleted]".into();
        self.media = None;
        self.quoted = None;
        self.poll = None;
        self.business = None;
        self.event = None;
        self.view_once = None;
        self.contacts.clear();
        self.link_preview = None;
        self.sticker_pack = None;
        self.reactions.clear();
        self.reaction_stickers.clear();
        self.scheduled = None;
        self.is_text = false;
    }

    /// What sending this again would put on the wire, if anything.
    ///
    /// One question with one answer, asked by the bubble to decide whether to
    /// offer a retry and by the retry to decide what to send. They were two
    /// separate conditions — "did it fail" and "is there text or opus here" —
    /// so a failed message with neither drew a control that answered a click
    /// with nothing. Text and voice notes are what this client composes, and
    /// therefore what it can compose a second time.
    pub fn resend(&self) -> Option<Resend<'_>> {
        if self.view_once.is_some() || !self.is_failed() {
            return None;
        }
        // Text only where there is nothing else: a captioned photo carries
        // its caption as its content, and retrying that as a plain-text
        // message would send the caption without the file. Failed media has
        // no resendable form here — the echo of a video holds no bytes — so
        // it offers no retry rather than a wrong one.
        if self.is_text
            && self.business.is_none()
            && self.media.is_none()
            && !self.content.is_empty()
        {
            return Some(Resend::Text(&self.content));
        }
        // A voice note has no text and is not therefore beyond recovery: the
        // failed bubble still holds the encoded opus, its length and its
        // waveform, which is everything the send needs.
        self.media
            .as_ref()
            .filter(|media| media.media_type == MediaType::Audio && !media.data.is_empty())
            .map(Resend::VoiceNote)
    }

    pub fn public_content(&self) -> String {
        // A pending scheduled message's content is the sender's own
        // projection of what will post later; surfaces that quote a message
        // to somebody else must not carry it before its time.
        if self.scheduled.is_some() {
            return "Scheduled message".into();
        }
        self.view_once
            .map_or_else(|| self.content.clone(), |once| once.kind.preview())
    }

    /// Get the preview text for chat list display.
    ///
    /// Returns:
    /// - For text-only messages: the message content
    /// - For media messages: "[MediaType] caption" or just "[MediaType]"
    pub fn preview_text(&self) -> String {
        if self.scheduled.is_some() {
            return "Scheduled message".into();
        }
        if let Some(once) = self.view_once {
            return once.kind.preview();
        }
        if let Some(business) = &self.business {
            if !self.content.is_empty() {
                return self.content.clone();
            }
            return business.summary();
        }
        if let Some(poll) = &self.poll {
            return format!("\u{1f4ca} {}", poll.question);
        }
        if let Some(media) = &self.media {
            if media.media_type == MediaType::Document
                && media.caption.as_deref().is_none_or(|c| c.trim().is_empty())
                && let Some(name) = media
                    .file_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
            {
                return format!("📄 {name}");
            }
            let label = media.media_type.display_label();
            // Check caption first, then fall back to content
            let caption = media
                .caption
                .as_ref()
                .filter(|c| !c.is_empty())
                .or_else(|| Some(&self.content).filter(|c| !c.is_empty()));

            if let Some(text) = caption {
                format!("{} {}", label, text)
            } else {
                label.to_string()
            }
        } else {
            self.content.clone()
        }
    }

    /// Create a message with media content
    #[allow(dead_code)]
    pub fn with_media(mut self, media: MediaContent) -> Self {
        // Use caption as content if available
        if let Some(caption) = &media.caption
            && !caption.is_empty()
        {
            self.content = caption.clone();
        }
        self.media = Some(media);
        self
    }
}

/// An incoming row at a known second, for the tests in this crate that care
/// about where a message lands rather than what is in it.
///
/// Here rather than in each test module: ordering, hydration and reactions are
/// tested in three files and all three want the same row.
#[cfg(test)]
pub(super) fn make_message(id: &str, timestamp_secs: i64) -> ChatMessage {
    use chrono::TimeZone;

    ChatMessage {
        timestamp: Utc.timestamp_opt(timestamp_secs, 0).unwrap(),
        ..ChatMessage::new_incoming(id.to_string(), "test".to_string(), format!("Message {id}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_display_projection_is_not_sent_again_as_plain_text() {
        let mut message =
            ChatMessage::new_outgoing("pack".into(), "Sticker pack\nExample pack".into());
        message.status = MessageStatus::Failed;
        message.is_text = false;
        assert!(message.resend().is_none());
    }

    /// A message to your own number has been read by the only person who could
    /// read it, and no receipt will ever say so — the peer that would send one
    /// is this account. Left to receipts alone the bubble sat on one grey tick
    /// for good.
    #[test]
    fn a_message_to_yourself_is_read_the_moment_it_lands() {
        let mut message = ChatMessage::new_outgoing("m".into(), "hi".into());
        message.status = MessageStatus::Sent;

        assert_eq!(message.delivery_in(false), Some(MessageStatus::Sent));
        assert_eq!(message.delivery_in(true), Some(MessageStatus::Read));
    }

    /// Not a blanket promotion: a send still queued, or one that failed, says
    /// something true about this device. Calling it read would claim a message
    /// was seen that never left.
    #[test]
    fn a_send_that_never_left_is_not_read_even_in_your_own_chat() {
        for status in [MessageStatus::Pending, MessageStatus::Failed] {
            let mut message = ChatMessage::new_outgoing("m".into(), "hi".into());
            message.status = status;
            assert_eq!(message.delivery_in(true), Some(status), "for {status:?}");
        }
    }

    /// A person nobody has named is still somebody. The number is drawn, not
    /// stored: the stored field only ever gains a value, so a row stamped
    /// with a number could never take the name that arrives after it.
    #[test]
    fn an_unnamed_author_is_drawn_as_their_number() {
        let mut message =
            ChatMessage::new_incoming("m".into(), "12025550143@s.whatsapp.net".into(), "hi".into());
        assert_eq!(message.author_label(), "+12025550143");

        message.sender_name = Some("Ana".into());
        assert_eq!(message.author_label(), "Ana");
    }

    #[test]
    fn documents_preview_the_file_name_but_never_the_private_name() {
        let mut row = ChatMessage::new_outgoing("doc".into(), String::new());
        row.media = Some(crate::fixtures::media(MediaType::Document));
        assert!(row.preview_text().contains("fixture.pdf"));
        row.view_once = Some(ViewOnceContent {
            kind: ViewOnceKind::Document,
            available: true,
        });
        assert_eq!(row.preview_text(), "① Document");
    }

    /// A poll reads as its question in the list, marked as a poll so it
    /// does not pass for something somebody typed.
    #[test]
    fn a_poll_previews_as_its_question() {
        let mut message =
            ChatMessage::new_incoming("m".into(), "a@s.whatsapp.net".into(), String::new());
        message.poll = Some(PollContent {
            question: "Onde jantamos?".into(),
            options: vec!["Centro".into(), "Praia".into()],
            selectable_count: 1,
            is_quiz: false,
            my_votes: Vec::new(),
            my_voted: false,
            option_votes: Vec::new(),
        });
        assert_eq!(message.preview_text(), "\u{1f4ca} Onde jantamos?");
    }

    /// Their message in your own chat is not yours to have ticks on at all.
    #[test]
    fn an_incoming_message_has_no_ticks_in_any_chat() {
        let mut message = ChatMessage::new_outgoing("m".into(), "hi".into());
        message.is_from_me = false;
        assert_eq!(message.delivery_in(true), None);
    }

    /// A failed captioned photo offers no text retry: its caption rides as
    /// the content, and retrying that would send the caption as a new
    /// plain-text message while the file stays unsent. Failed media has no
    /// resendable form, so no retry is offered rather than a wrong one —
    /// while a failed text still retries, and a failed voice note still
    /// carries its opus.
    #[test]
    fn a_failed_captioned_photo_is_not_retried_as_text() {
        use std::sync::Arc;

        let media = MediaContent::image(Arc::new(b"bytes".to_vec()), "image/png".into(), false);
        let mut photo =
            ChatMessage::new_outgoing_with_media("m".into(), "olha a foto".into(), media);
        photo.status = MessageStatus::Failed;
        assert!(photo.resend().is_none());

        let mut text = ChatMessage::new_outgoing("m".into(), "hi".into());
        text.status = MessageStatus::Failed;
        assert!(matches!(text.resend(), Some(Resend::Text("hi"))));
    }

    #[test]
    fn a_pending_scheduled_message_previews_without_its_text() {
        let mut message = ChatMessage::new_outgoing("s".into(), "later".into());
        message.scheduled = Some(ScheduledContent {
            reveal_key_id: Some("key".into()),
            scheduled_at_ms: Some(1_700_003_600_000),
        });
        assert_eq!(message.preview_text(), "Scheduled message");
        assert_eq!(message.public_content(), "Scheduled message");
        let json = serde_json::to_string(&message).expect("serialize");
        assert!(json.contains("scheduled_at_ms"));
        // A frame from before the field existed still parses.
        let old: ScheduledContent =
            serde_json::from_str(r#"{"reveal_key_id":"key"}"#).expect("old frame");
        assert_eq!(old.scheduled_at_ms, None);
    }

    #[test]
    fn forwarded_channel_and_poll_option_votes_round_trip() {
        let mut msg =
            ChatMessage::new_incoming("p1".into(), "a@s.whatsapp.net".into(), "vote?".into());
        msg.forwarded_channel = Some(ForwardedChannel {
            newsletter_jid: "12345@newsletter".into(),
            newsletter_name: Some("Test Channel".into()),
            server_message_id: Some(42),
        });
        msg.poll = Some(PollContent {
            question: "Which?".into(),
            options: vec!["A".into(), "B".into()],
            selectable_count: 1,
            is_quiz: false,
            my_votes: vec![0],
            my_voted: true,
            option_votes: vec![
                PollOptionVotes {
                    count: 1,
                    voters: vec!["a@s.whatsapp.net".into()],
                },
                PollOptionVotes::default(),
            ],
        });
        let json = serde_json::to_string(&msg).expect("serialize");
        let back: ChatMessage = serde_json::from_str(&json).expect("deserialize");
        assert_eq!(back.forwarded_channel, msg.forwarded_channel);
        assert_eq!(back.poll, msg.poll);

        let plain = ChatMessage::new_outgoing("t1".into(), "hi".into());
        let plain_json = serde_json::to_string(&plain).expect("serialize plain");
        assert!(!plain_json.contains("forwarded_channel"));
    }
}
