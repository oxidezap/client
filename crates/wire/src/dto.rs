//! Data Transfer Objects (DTOs) for the OxideZap wire protocol.

use serde::{Deserialize, Serialize};

/// Snapshot of the daemon's connection to WhatsApp servers.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConnectionStatusDto {
    pub state: String,
    pub phone: Option<String>,
    pub name: Option<String>,
    pub jid: Option<String>,
    pub lid: Option<String>,
    pub qr_ascii: Option<String>,
    pub pair_code: Option<String>,
    pub pair_expires_at_ms: Option<i64>,
}

/// One conversation/chat summary.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatDto {
    pub jid: String,
    pub name: String,
    pub unread_count: u32,
    pub manually_unread: bool,
    pub is_group: bool,
    pub is_pinned: bool,
    pub is_muted: bool,
    pub is_archived: bool,
    pub last_message_ts: Option<i64>,
    pub last_message_preview: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_expiration: Option<u32>,
    #[serde(default)]
    pub status_count: u32,
}

/// One message in a conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageDto {
    pub id: String,
    pub chat_jid: String,
    pub sender_jid: String,
    pub from_me: bool,
    pub timestamp_ms: i64,
    pub text: Option<String>,
    /// "text", "image", "video", "audio", "document", "sticker", "poll", "reaction", "revoked", "call", "system"
    pub kind: String,
    /// "pending", "sent", "delivered", "read", "failed"
    pub status: String,
    pub is_starred: bool,
    pub reply_to_id: Option<String>,
    pub media: Option<MediaDto>,
    pub reactions: Vec<ReactionDto>,
    /// The poll this message opens, when `kind` is `"poll"`. Tallies are
    /// not carried — see [`PollDto` as built by `poll_view_to_dto`]: votes
    /// arrive as separate updates and this task counts none of them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub poll: Option<MessagePollDto>,
    /// Server-assigned monotonic sequence ID for `@newsletter` channel posts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub channel_server_id: Option<u64>,
    /// Parsed shared vCard contacts when `kind` is `"contact"`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub contacts: Vec<SharedContactDto>,
    /// Event metadata when `kind` is `"event"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub event: Option<MessageEventDto>,
    /// Scheduled message envelope metadata when `kind` is `"scheduled_message"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled: Option<MessageScheduledDto>,
    /// Album metadata for an album header or media child belonging to an album.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub album: Option<Box<MessageAlbumDto>>,
    /// Sticker pack metadata when `kind` is `"sticker_pack"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sticker_pack: Option<Box<MessageStickerPackDto>>,
}

/// Album metadata carried on `MessageDto`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageAlbumDto {
    #[serde(default)]
    pub expected_image_count: u32,
    #[serde(default)]
    pub expected_video_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_album_id: Option<String>,
}

/// Sticker pack metadata carried on `MessageDto`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageStickerPackDto {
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

/// Structured shared contact parsed from a vCard message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct SharedContactDto {
    pub display_name: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phones: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub emails: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub organization: Option<String>,
    pub vcard: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RsvpStatus {
    Going,
    NotGoing,
    Maybe,
    Unknown,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RsvpDto {
    pub responder_jid: String,
    pub status: RsvpStatus,
    pub timestamp_ms: i64,
    pub extra_guests: i32,
}

/// Structured event metadata parsed from an `EventMessage`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageEventDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub location_name: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub rsvps: Vec<RsvpDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_rsvp: Option<RsvpStatus>,
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub start_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub end_time: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub join_link: Option<String>,
    #[serde(default)]
    pub is_canceled: bool,
    #[serde(default)]
    pub extra_guests_allowed: bool,
}

/// Metadata for a sealed scheduled message envelope.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageScheduledDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reveal_key_id: Option<String>,
    /// When WhatsApp will reveal it, unix milliseconds, when known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scheduled_at_ms: Option<i64>,
}

/// Media attachment metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MediaDto {
    pub file_sha256: String,
    pub mime_type: String,
    pub filename: Option<String>,
    pub size_bytes: u64,
    pub is_downloaded: bool,
    pub local_path: Option<String>,
}

/// Emoji reaction to a message.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReactionDto {
    /// Group message author. An empty string identifies this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target_author: Option<String>,
    pub sender_jid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    #[serde(default)]
    pub is_contact: bool,
    pub emoji: String,
    /// `None` when the source does not say when the reaction happened.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub timestamp_ms: Option<i64>,
}

/// Per-user delivery/read/played receipt for a message or group status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageReceiptDto {
    pub user_jid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub status: String,
    pub timestamp_ms: i64,
}

/// Address book / WhatsApp contact entry.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ContactDto {
    /// Identity shared with chat search when a contact has a known alias.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub canonical_jid: Option<String>,
    pub jid: String,
    pub name: Option<String>,
    pub push_name: Option<String>,
    pub phone: Option<String>,
    pub is_business: bool,
    pub alias: Option<String>,
    pub tags: Vec<String>,
}

/// WhatsApp group summary and metadata.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupDto {
    pub jid: String,
    pub subject: String,
    pub description: Option<String>,
    pub owner_jid: Option<String>,
    pub participant_count: usize,
    /// Restricted chat: only admins may send messages.
    pub announce_only: bool,
    /// Only admins may edit group info.
    pub locked: bool,
    pub participants: Vec<GroupParticipantDto>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub creation_time_secs: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub picture_url: Option<String>,
    /// `superadmin`, `admin` or `member` for this account.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_role: Option<String>,
    /// `None` when the participant list is partial and a role split
    /// derived from it would misstate the roster.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub admin_count: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub non_admin_count: Option<usize>,
    #[serde(default)]
    pub membership_approval: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_add_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_link_mode: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ephemeral_seconds: Option<u32>,
    #[serde(default)]
    pub no_frequently_forwarded: bool,
    #[serde(default)]
    pub is_community: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_community_jid: Option<String>,
    #[serde(default)]
    pub is_announcement_group: bool,
    #[serde(default)]
    pub is_general_chat: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stats: Option<GroupStatsDto>,
    /// Names of App State lists (Favorites, custom lists) holding this group.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lists: Vec<String>,
    /// Recent membership changes, newest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub member_changes: Vec<String>,
}

/// Media, document, link and starred counts for a chat.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupStatsDto {
    pub media: u32,
    pub docs: u32,
    pub links: u32,
    pub audio: u32,
    pub starred: u32,
}

/// One subgroup of a community.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommunitySubgroupDto {
    pub jid: String,
    pub subject: String,
    pub participant_count: u32,
    pub is_announcement: bool,
    pub is_general_chat: bool,
    pub is_hidden: bool,
}

/// One participant in a group.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupParticipantDto {
    pub jid: String,
    pub is_admin: bool,
    pub is_superadmin: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default)]
    pub is_self: bool,
    /// Whether this person is in our address book.
    #[serde(default)]
    pub is_contact: bool,
    /// Their active 24h status posts.
    #[serde(default)]
    pub status_count: u32,
}

/// Action to perform on a group participant.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum GroupParticipantAction {
    Add,
    Remove,
    Promote,
    Demote,
}

/// A poll within a conversation.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollDto {
    pub id: String,
    pub chat_jid: String,
    pub question: String,
    pub options: Vec<PollOptionDto>,
    pub selectable_count: u32,
    #[serde(default)]
    pub is_quiz: bool,
}

/// One option within a poll.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PollOptionDto {
    pub index: u32,
    pub name: String,
    /// `None` when tallies could not be read: unavailable is not zero.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vote_count: Option<u32>,
    pub voters: Vec<String>,
    /// `None` when the unnamed remainder is unknown, not anonymous.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub anonymous_votes: Option<u32>,
}

/// A poll carried on a message, as the creation describes it.
///
/// Separate from [`PollDto`] on purpose: that one names a stored poll by
/// id and chat for the poll endpoints, while this one travels on the
/// message that opens it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessagePollDto {
    pub question: String,
    pub options: Vec<String>,
    pub selectable_count: u32,
    #[serde(default)]
    pub is_quiz: bool,
}

/// User presence status.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PresenceState {
    Available,
    Unavailable,
    Composing,
    Paused,
    Recording,
}

/// WhatsApp profile details.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ProfileDto {
    pub jid: String,
    pub name: Option<String>,
    pub about: Option<String>,
    pub picture_url: Option<String>,
    /// Lookup outcome; absent for daemons predating this field.
    #[serde(default)]
    pub picture_status: Option<String>,
    #[serde(default)]
    pub pn_jid: Option<String>,
    #[serde(default)]
    pub lid: Option<String>,
    /// Where each identity was learned: request, session, protocol, or local_mapping.
    #[serde(default)]
    pub pn_source: Option<String>,
    #[serde(default)]
    pub lid_source: Option<String>,
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub verified_name: Option<String>,
    #[serde(default)]
    pub is_business: Option<bool>,
}

/// Call event metadata in chat history.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallEventDto {
    pub id: String,
    pub chat_jid: String,
    pub caller_jid: String,
    pub timestamp_ms: i64,
    pub is_video: bool,
    pub is_group: bool,
    pub duration_seconds: Option<u32>,
    pub outcome: String, // "connected", "missed", "declined", "cancelled"
}

/// Live status of the ongoing/incoming call in the daemon.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActiveCallDto {
    /// "idle", "incoming", "outgoing", "active"
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peer_jid: Option<String>,
    #[serde(default)]
    pub is_video: bool,
    #[serde(default)]
    pub is_group: bool,
    #[serde(default)]
    pub muted: bool,
    #[serde(default)]
    pub on_hold: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub waiting_call_id: Option<String>,
}

/// A broadcast channel.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChannelDto {
    pub jid: String,
    /// Viewer update mute setting; absent means unknown, not unmuted.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub is_muted: Option<bool>,
    pub name: String,
    pub description: Option<String>,
    pub subscriber_count: u64,
    pub picture_url: Option<String>,
    /// Viewer role: `"owner"`, `"admin"`, `"subscriber"`, or `"guest"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub role: Option<String>,
    #[serde(default)]
    pub verified: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invite_code: Option<String>,
    #[serde(default)]
    pub following: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub category: Option<String>,
    /// Allowed reaction mode for followers/visitors: `"ALL"`, `"BASIC"`, `"NONE"`, `"BLOCKLIST"`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reaction_codes: Option<String>,
}

/// One pending group membership request.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GroupJoinRequestDto {
    pub jid: String,
    pub request_time_secs: Option<u64>,
}

/// One locally known account profile: a daemon socket with a session.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountDto {
    pub id: String,
    pub socket_path: String,
    pub active: bool,
}

/// Local storage usage diagnostics.
///
/// `database_bytes` is the *shared* store: every local account lives in one
/// file keyed by `device_id`, and SQLite has no per-account size without the
/// `dbstat` module this build trims. It is reported as what it is — the whole
/// store — rather than as one account's share. `media_bytes`/`media_files` are
/// account-scoped: the media directory is shared but every key carries its
/// account's prefix.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageDto {
    pub database_bytes: u64,
    pub media_bytes: u64,
    pub media_files: u64,
}

/// One WhatsApp chat list / label from App State (`regular` collection).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatListLabelDto {
    pub id: String,
    pub name: String,
    pub list_type: String,
    pub is_custom: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub color: Option<i32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub order_index: Option<i32>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub chat_jids: Vec<String>,
}

/// Account privacy and advanced privacy settings (WhatsApp privacy IQ + App State).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrivacySettingsDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_seen: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub online: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_photo: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub groups: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub read_receipts: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub call_add: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub defense: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub disable_link_previews: Option<bool>,
}

/// One custom status privacy audience list (such as Close friends).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPrivacyCustomListDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub list_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub emoji: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_jids: Vec<String>,
    #[serde(default)]
    pub is_selected: bool,
}

/// WhatsApp status privacy audience synced through App State (`status_privacy`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusPrivacyDto {
    /// One of `"contacts"`, `"blacklist"`, `"allowlist"`, or `"unknown"`.
    pub mode: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub user_jids: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub custom_lists: Vec<StatusPrivacyCustomListDto>,
}

/// Embedded music metadata attached to a status update.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusMusicDto {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artist_attribution: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song_id: Option<String>,
}

/// One active status update (personal `status@broadcast`, group status, or channel status).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StatusItemDto {
    pub id: String,
    pub origin_jid: String,
    pub sender_jid: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sender_name: Option<String>,
    pub from_me: bool,
    pub timestamp_ms: i64,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    #[serde(default)]
    pub is_reshared: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<StatusMusicDto>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mentioned_jids: Vec<String>,
    #[serde(default)]
    pub reaction_count: u32,
    #[serde(default)]
    pub viewer_count: u32,
    #[serde(default)]
    pub viewed: bool,
}

/// One AI bot entry from WhatsApp's bot directory (`client.bots().list()`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct BotEntryDto {
    pub jid: String,
    pub persona_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub card_title: Option<String>,
    #[serde(default)]
    pub is_default: bool,
}

/// Doctor / health-check diagnostics.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DoctorDto {
    pub daemon_running: bool,
    pub socket_path: String,
    pub connection_state: String,
    pub database_ok: bool,
    pub database_bytes: u64,
    pub media_cache_dir: String,
    pub media_cache_bytes: u64,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unknown_counts_stay_absent_on_the_wire() {
        // Unknown is not zero: absent fields decode as None, and None
        // serializes back to absent rather than a fabricated count.
        let poll: PollOptionDto =
            serde_json::from_str(r#"{"index":0,"name":"a","voters":[]}"#).expect("decode");
        assert_eq!(poll.vote_count, None);
        assert_eq!(poll.anonymous_votes, None);
        let json = serde_json::to_string(&poll).expect("encode");
        assert!(!json.contains("vote_count"), "{json}");
        assert!(!json.contains("anonymous_votes"), "{json}");

        let group: GroupDto = serde_json::from_str(
            r#"{"jid":"1@g.us","subject":"s","description":null,"owner_jid":null,"participant_count":3,"announce_only":false,"locked":false,"participants":[]}"#,
        )
        .expect("decode");
        assert_eq!(group.admin_count, None);
        assert_eq!(group.non_admin_count, None);

        let reaction: ReactionDto =
            serde_json::from_str(r#"{"sender_jid":"1@s.whatsapp.net","emoji":"x"}"#)
                .expect("decode");
        assert_eq!(reaction.timestamp_ms, None);
        assert_eq!(reaction.target_author, None);
        let scoped = ReactionDto {
            target_author: Some("author@lid".into()),
            ..reaction
        };
        let encoded = serde_json::to_string(&scoped).unwrap();
        assert_eq!(
            serde_json::from_str::<ReactionDto>(&encoded).unwrap(),
            scoped
        );
        // A known zero still round-trips as zero, distinct from unknown.
        let zero = PollOptionDto {
            vote_count: Some(0),
            anonymous_votes: Some(0),
            ..poll
        };
        let json = serde_json::to_string(&zero).expect("encode");
        assert!(json.contains(r#""vote_count":0"#), "{json}");
    }
}
