//! Daemon responses for the OxideZap wire protocol.

use serde::{Deserialize, Serialize};

use crate::dto::{
    AccountDto, ActiveCallDto, BotEntryDto, CallEventDto, ChannelDto, ChatDto, ChatListLabelDto,
    CommunitySubgroupDto, ConnectionStatusDto, ContactDto, DoctorDto, GroupDto,
    GroupJoinRequestDto, MessageDto, MessageReceiptDto, PollDto, PrivacySettingsDto, ProfileDto,
    ReactionDto, StatusItemDto, StatusPrivacyDto, StorageDto,
};
use crate::envelope::PageCursor;

/// Successful response payloads returned by the daemon.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", content = "data", rename_all = "snake_case")]
pub enum DaemonResponse {
    /// Generic confirmation of an acknowledged action.
    Ack,
    /// The immutable local account selected for this connection.
    AccountSelected {
        local_account: i32,
    },
    /// Connection and account status.
    Status(ConnectionStatusDto),

    // --- Messages ---
    Messages {
        messages: Vec<MessageDto>,
        next_cursor: Option<PageCursor>,
    },
    Message(Box<MessageDto>),
    MessageReceipts {
        receipts: Vec<MessageReceiptDto>,
        reactions: Vec<ReactionDto>,
    },
    MessageSent {
        id: String,
        timestamp_ms: i64,
        enqueued: bool,
    },

    // --- Chats ---
    Chats {
        chats: Vec<ChatDto>,
        next_cursor: Option<PageCursor>,
    },
    Chat(ChatDto),

    // --- Media ---
    MediaDownloaded {
        message_id: String,
        local_path: String,
        size_bytes: u64,
    },
    MediaRetryRequested {
        message_id: String,
    },

    // --- Contacts ---
    Contacts {
        contacts: Vec<ContactDto>,
    },
    Contact(ContactDto),
    ContactCheck {
        phone: String,
        is_registered: bool,
        jid: Option<String>,
    },

    // --- Groups ---
    Groups {
        groups: Vec<GroupDto>,
    },
    Group(GroupDto),
    GroupInviteLink {
        link: String,
    },
    GroupCreated {
        jid: String,
    },
    GroupJoined {
        jid: String,
        pending_approval: bool,
    },
    GroupJoinRequests {
        requests: Vec<GroupJoinRequestDto>,
    },

    // --- Polls ---
    Polls {
        polls: Vec<PollDto>,
    },
    Poll(PollDto),

    // --- Channels ---
    Channels {
        channels: Vec<ChannelDto>,
    },
    Channel(ChannelDto),

    // --- Maintenance ---
    MediaBackfilled {
        requested: u64,
        downloaded: u64,
    },
    ChatsCleaned {
        removed: u64,
    },
    MessagesPurged {
        purged: u64,
    },

    // --- Accounts ---
    Accounts {
        accounts: Vec<AccountDto>,
    },

    // --- Auth ---
    /// A phone-number pairing code, with the deadline the server gave it.
    PairCode {
        code: String,
        expires_at_ms: i64,
    },

    // --- Profile ---
    Profile(ProfileDto),

    // --- Calls & History ---
    Calls {
        calls: Vec<CallEventDto>,
    },
    CallStatus(ActiveCallDto),
    ScheduledMessage {
        id: String,
        chat_jid: String,
        scheduled_at: u64,
        reveal_key_id: String,
        acknowledgement: String,
    },
    ChannelAdminInvite {
        channel_jid: String,
        user_jid: String,
        message_id: String,
        invite_expiration: Option<i64>,
    },
    ChannelAdminInfo {
        channel_jid: String,
        admin_count: Option<u32>,
        admin_profiles_enabled: Option<bool>,
        admins: Vec<String>,
        pending_invites: Vec<String>,
    },
    HistoryCoverage {
        chat_jid: String,
        oldest_ts: Option<i64>,
        newest_ts: Option<i64>,
        stored_count: u64,
    },

    // --- Lists & Privacy ---
    ChatLists {
        lists: Vec<ChatListLabelDto>,
    },
    ChatList(ChatListLabelDto),
    PrivacySettings(PrivacySettingsDto),
    StatusPrivacy(StatusPrivacyDto),
    Statuses {
        statuses: Vec<StatusItemDto>,
    },
    Bots {
        bots: Vec<BotEntryDto>,
    },
    CommunitySubgroups {
        subgroups: Vec<CommunitySubgroupDto>,
    },

    // --- Diagnostics & Storage ---
    Storage(StorageDto),
    Doctor(DoctorDto),
}
