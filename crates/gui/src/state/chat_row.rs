//! What a conversation row shows, worked out once per frame.
//!
//! Everything a row needs is derived here so the renderer stays declarative
//! and the decisions — which preview wins, whose tick to draw, whether the
//! badge is a count or a dot — can be tested without a window.

use chrono::{DateTime, Utc};
use oxidezap_core::{
    Chat, ChatMessage, GroupHierarchy, MediaType, MessageStatus, SubgroupKind, SystemNotice,
    TypingSummary, format_duration, plain_message_text,
};
use std::collections::HashMap;

/// The badge at the end of a row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Unread {
    None,
    /// How many messages arrived unread.
    Count(u32),
    /// Marked unread by hand. WhatsApp's `-1` sentinel: a badge with no
    /// number, so it is drawn as a dot rather than a pill containing a bullet.
    Marked,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatKind {
    Direct,
    Group,
    Channel,
}

impl ChatKind {
    pub fn of(chat: &Chat) -> Self {
        if chat.jid.ends_with("@newsletter") {
            Self::Channel
        } else if chat.is_group {
            Self::Group
        } else {
            Self::Direct
        }
    }

    #[allow(dead_code)]
    pub fn label(self) -> Option<&'static str> {
        match self {
            Self::Direct => None,
            Self::Group => Some(crate::tr!(Group)),
            Self::Channel => Some(crate::tr!(Channel)),
        }
    }
}

/// The glyph in front of a media or stub preview, so the kind is recognisable
/// before the word is read.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PreviewGlyph {
    Image,
    Video,
    Audio,
    Document,
    Sticker,
    Call,
    Poll,
    Contact,
    Event,
    StickerPack,
}

/// Visual tone for a [`Preview::Stub`] row in the conversation list.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StubTone {
    Neutral,
    Active,
    Danger,
}

impl PreviewGlyph {
    pub fn of(media_type: &MediaType) -> Self {
        match media_type {
            MediaType::Image => Self::Image,
            MediaType::Video => Self::Video,
            MediaType::Audio => Self::Audio,
            MediaType::Document => Self::Document,
            MediaType::Sticker => Self::Sticker,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Image => crate::tr!(Photo),
            Self::Video => crate::tr!(Video),
            Self::Audio => crate::tr!(VoiceMessage),
            Self::Document => crate::tr!(Document),
            Self::Sticker => crate::tr!(StickerText),
            Self::Call => "Call",
            Self::Poll => "Poll",
            Self::Contact => "Contact",
            Self::Event => "Event",
            Self::StickerPack => "Sticker pack",
        }
    }
}

/// The second line of a row.
#[derive(Debug, Clone, PartialEq)]
pub enum Preview {
    /// The conversation exists but has no messages yet.
    Empty,
    /// Somebody is typing. Outranks the last message: it is the newer fact,
    /// and it is the one that expires.
    Typing(TypingSummary),
    /// An unsent draft, which outranks the last message because it is what the
    /// user will want to come back to.
    Draft(String),
    /// A system/stub line (call status, channel created, group notice, poll vote).
    Stub {
        glyph: Option<PreviewGlyph>,
        text: String,
        tone: StubTone,
    },
    Message {
        /// `Ana:` in a group, `You:` for our own last message.
        prefix: Option<String>,
        glyph: Option<PreviewGlyph>,
        text: String,
        /// The tick, when the last message is ours.
        status: Option<MessageStatus>,
    },
}

/// One row of the conversation list, ready to draw.
#[derive(Debug, Clone, PartialEq)]
pub struct ChatRow {
    pub jid: String,
    pub name: String,
    pub kind: ChatKind,
    pub disambiguator: Option<String>,
    pub is_group: bool,
    pub group_hierarchy: Option<GroupHierarchy>,
    /// The visual role label for a community or subgroup.
    pub hierarchy_label: Option<&'static str>,
    /// Tree presentation assigned by the chat-list projection.
    pub tree_depth: u8,
    pub community_toggle_visible: bool,
    pub community_expanded: bool,
    pub hierarchy_context: bool,
    pub avatar_key: Option<String>,
    pub timestamp: Option<DateTime<Utc>>,
    pub unread: Unread,
    pub preview: Preview,
    pub pinned: bool,
    pub muted_until: Option<DateTime<Utc>>,
    pub verified: bool,
    pub status_count: usize,
    pub status_unseen: usize,
}

impl ChatRow {
    /// Build the row for `chat`.
    ///
    /// `typing` and `draft` are transient state the front end owns; the chat
    /// itself knows nothing about either.
    pub fn new(
        chat: &Chat,
        typing: Option<TypingSummary>,
        draft: Option<&str>,
        is_own_number: bool,
    ) -> Self {
        let is_meta_ai = matches!(
            chat.jid.as_str(),
            "13135550002@s.whatsapp.net" | "13135550002@bot" | "867051314767696@bot"
        );
        Self {
            jid: chat.jid.clone(),
            name: if is_meta_ai {
                "Meta AI".to_string()
            } else {
                display_name(&chat.name, is_own_number)
            },
            kind: ChatKind::of(chat),
            disambiguator: None,
            is_group: chat.is_group,
            group_hierarchy: chat.group_hierarchy.clone(),
            hierarchy_label: hierarchy_label(chat.group_hierarchy.as_ref()),
            tree_depth: 0,
            community_toggle_visible: false,
            community_expanded: false,
            hierarchy_context: false,
            avatar_key: chat.avatar_cache_key.clone(),
            timestamp: chat.last_message_time,
            unread: if chat.unread_count > 0 {
                Unread::Count(chat.unread_count)
            } else if chat.manually_unread {
                Unread::Marked
            } else {
                Unread::None
            },
            preview: preview_for(chat, typing, draft, is_own_number),
            pinned: chat.pinned_at.is_some(),
            muted_until: chat.muted_until,
            verified: chat.channel_info.as_ref().is_some_and(|i| i.verified) || is_meta_ai,
            status_count: chat.status_count as usize,
            status_unseen: chat.status_count as usize,
        }
    }

    /// Whether the row's time and badge should read as "there is something
    /// here for you".
    pub fn has_unread(&self) -> bool {
        !matches!(self.unread, Unread::None)
    }
}

fn hierarchy_label(hierarchy: Option<&GroupHierarchy>) -> Option<&'static str> {
    match hierarchy? {
        GroupHierarchy::Community => Some(crate::tr!(Community)),
        GroupHierarchy::Subgroup { kind, .. } => Some(match kind {
            SubgroupKind::Announcement => crate::tr!(Announcement),
            SubgroupKind::General => crate::tr!(General),
            SubgroupKind::Regular | SubgroupKind::Other => crate::tr!(Subgroup),
        }),
        GroupHierarchy::Standalone => None,
    }
}

pub fn disambiguate_names(rows: &mut [ChatRow]) {
    let mut by_name: HashMap<String, Vec<usize>> = HashMap::new();
    for (index, row) in rows.iter().enumerate() {
        by_name.entry(row.name.clone()).or_default().push(index);
    }
    for indices in by_name.values_mut().filter(|indices| indices.len() > 1) {
        indices.sort_by(|left, right| rows[*left].jid.cmp(&rows[*right].jid));
        for index in indices {
            rows[*index].disambiguator = Some(stable_disambiguator(&rows[*index].jid));
        }
    }
}

fn stable_disambiguator(jid: &str) -> String {
    let mut hash = 14_695_981_039_346_656_037u64;
    for byte in jid.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    format!("{hash:016x}")
}

fn preview_for(
    chat: &Chat,
    typing: Option<TypingSummary>,
    draft: Option<&str>,
    is_own_number: bool,
) -> Preview {
    // Ordered by which fact is most worth the one line available: someone
    // typing now, then something the user started writing, then history.
    if let Some(summary) = typing {
        return Preview::Typing(summary);
    }
    if let Some(draft) = draft.map(str::trim).filter(|d| !d.is_empty()) {
        return Preview::Draft(single_line(draft));
    }

    let Some(last) = chat.messages.last() else {
        // A chat with a stored preview string but no loaded messages — the
        // list hydrates before the timeline does.
        return match chat.last_message.as_deref() {
            // The markers come out here too: this is the other way a
            // preview's text is produced, and the row that draws it takes
            // what it is given.
            Some(text) if !text.is_empty() => {
                let clean = single_line(&plain_message_text(text));
                if let Some(tone) = call_stub_tone(&clean) {
                    Preview::Stub {
                        glyph: Some(PreviewGlyph::Call),
                        text: clean,
                        tone,
                    }
                } else {
                    Preview::Message {
                        prefix: None,
                        glyph: None,
                        text: clean,
                        status: None,
                    }
                }
            }
            _ if chat.jid.ends_with("@newsletter")
                && chat
                    .channel_info
                    .as_ref()
                    .is_some_and(|info| info.role == oxidezap_core::ChannelRole::Owner) =>
            {
                Preview::Stub {
                    glyph: None,
                    text: format!("You created this channel, \"{}\"", chat.name),
                    tone: StubTone::Neutral,
                }
            }
            _ => Preview::Empty,
        };
    };

    if let Some(notice) = &last.system {
        return match notice {
            SystemNotice::Call(record) => Preview::Stub {
                glyph: Some(PreviewGlyph::Call),
                text: crate::i18n::Language::current().call_summary(record),
                tone: if record.is_missed() {
                    StubTone::Danger
                } else {
                    StubTone::Neutral
                },
            },
            SystemNotice::GroupChanged(text) => Preview::Stub {
                glyph: None,
                text: single_line(text),
                tone: StubTone::Neutral,
            },
            SystemNotice::GroupMembership(event) => Preview::Stub {
                glyph: None,
                text: single_line(&crate::i18n::Language::current().membership(event)),
                tone: StubTone::Neutral,
            },
        };
    }

    if let Some(poll) = &last.poll {
        if poll.my_voted || !poll.my_votes.is_empty() {
            return Preview::Stub {
                glyph: Some(PreviewGlyph::Poll),
                text: format!("You voted in: \"{}\"", single_line(&poll.question)),
                tone: StubTone::Neutral,
            };
        }
        return Preview::Message {
            prefix: prefix_for(chat, last),
            glyph: Some(PreviewGlyph::Poll),
            text: single_line(&poll.question),
            status: last.delivery_in(is_own_number),
        };
    }

    let is_newsletter = chat.jid.ends_with("@newsletter");
    // Only replace a channel's preview with the user's own reaction; for
    // groups and 1:1 chats keep the actual last message (and sender prefix)
    // so a reaction never hides the message preview.
    if is_newsletter
        && let Some((emoji, _)) = last
            .reactions
            .iter()
            .find(|(emoji, senders)| !emoji.is_empty() && senders.iter().any(|s| s == "me"))
    {
        let snippet = body_for(last);
        let text = if snippet.is_empty() {
            format!("You reacted {emoji}")
        } else {
            format!("You reacted {emoji} to: \"{snippet}\"")
        };
        return Preview::Message {
            prefix: None,
            glyph: None,
            text,
            status: None,
        };
    }

    if last.content.is_empty() && last.media.is_none() {
        if last.sticker_pack.is_some() {
            return Preview::Message {
                prefix: prefix_for(chat, last),
                glyph: Some(PreviewGlyph::StickerPack),
                text: "Sticker pack".to_string(),
                status: last.delivery_in(is_own_number),
            };
        }
        if let Some(contact) = last.contacts.first() {
            let label = if contact.display_name.trim().is_empty() {
                "Contact".to_string()
            } else {
                single_line(&contact.display_name)
            };
            return Preview::Message {
                prefix: prefix_for(chat, last),
                glyph: Some(PreviewGlyph::Contact),
                text: label,
                status: last.delivery_in(is_own_number),
            };
        }
        if let Some(event) = &last.event {
            let label = if event.name.trim().is_empty() {
                "Event".to_string()
            } else {
                single_line(&event.name)
            };
            return Preview::Message {
                prefix: prefix_for(chat, last),
                glyph: Some(PreviewGlyph::Event),
                text: label,
                status: last.delivery_in(is_own_number),
            };
        }
        if last.album.is_some() {
            return Preview::Message {
                prefix: prefix_for(chat, last),
                glyph: Some(PreviewGlyph::Image),
                text: "Album".to_string(),
                status: last.delivery_in(is_own_number),
            };
        }
    }

    Preview::Message {
        prefix: prefix_for(chat, last),
        glyph: last.media.as_ref().map(|m| PreviewGlyph::of(&m.media_type)),
        text: body_for(last),
        status: last.delivery_in(is_own_number),
    }
}

fn call_stub_tone(clean: &str) -> Option<StubTone> {
    if clean.contains("Group call · In call") {
        Some(StubTone::Active)
    } else if clean.starts_with("Missed ")
        && (clean.contains("voice call") || clean.contains("video call") || clean.contains("call"))
    {
        Some(StubTone::Danger)
    } else if clean.starts_with("Voice call")
        || clean.starts_with("Video call")
        || clean.starts_with("Group call")
    {
        Some(StubTone::Neutral)
    } else {
        None
    }
}

/// Who wrote the last message, when that is not obvious from the row itself.
fn prefix_for(chat: &Chat, last: &ChatMessage) -> Option<String> {
    // A call record and a group notice belong to the conversation rather than
    // to a side of it, so neither takes a "You:" or a sender name.
    if last.system.is_some() {
        return None;
    }
    if last.is_from_me {
        // The tick already says it is ours in a 1:1 chat; in a group the name
        // column is the group's, so the sender still needs saying.
        return chat.is_group.then(|| crate::tr!(You).to_string());
    }
    if !chat.is_group {
        return None;
    }
    chat.author_name(last)
        .map(|name| crate::utils::capped_name(&single_line(name)))
}

/// The preview text: a caption if there is one, otherwise the media's name.
fn body_for(last: &ChatMessage) -> String {
    if last.revoked {
        return crate::tr!(MessageDeleted).to_owned();
    }
    // A row nobody typed still happened, and a call is exactly the thing a
    // reader scans the list for. Its own sentence rather than the empty
    // string a message with no content would otherwise leave behind.
    if let Some(notice) = &last.system {
        return match notice {
            SystemNotice::Call(record) => crate::i18n::Language::current().call_summary(record),
            SystemNotice::GroupChanged(text) => single_line(text),
            SystemNotice::GroupMembership(event) => {
                single_line(&crate::i18n::Language::current().membership(event))
            }
        };
    }
    if !last.content.is_empty() {
        // The markers come out here too. A preview is one unstyled line with
        // nowhere to put emphasis, and the bubble beside it already renders
        // the effect — a row still showing `*bold*` is the only place the
        // markup leaks.
        return single_line(&plain_message_text(&last.content));
    }
    match last.media.as_ref() {
        Some(media) => {
            let label = PreviewGlyph::of(&media.media_type).label();
            // A voice note's length is the useful part of its preview — it is
            // the difference between "worth playing now" and "later".
            match media
                .duration_secs
                .filter(|_| matches!(media.media_type, MediaType::Audio | MediaType::Video))
            {
                Some(secs) => format!("{label} · {}", format_duration(secs)),
                None => label.to_string(),
            }
        }
        None => String::new(),
    }
}

/// The name as the list shows it.
///
/// WhatsApp marks the conversation with your own number "(You)", and it is
/// the one row where the name alone is ambiguous: a second number of yours is
/// saved under a person's name like any other contact, so without the suffix
/// it reads as somebody else.
pub fn display_name(name: &str, is_own_number: bool) -> String {
    let name = crate::utils::capped_name(&single_line(name));
    if is_own_number {
        crate::tr!(own_name, name)
    } else {
        name
    }
}

/// Collapse whitespace so a multi-line message cannot stretch a fixed row.
fn single_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
