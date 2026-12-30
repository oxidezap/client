//! Client requests for the OxideZap wire protocol.

use serde::{Deserialize, Serialize};

use crate::dto::{GroupParticipantAction, PresenceState};

/// What a request does to the account or to local state.
///
/// Declared per variant rather than inferred from a list of mutating ones,
/// because an inferred list is permissive by default: a new request that
/// forgets to register itself is silently allowed through a read-only
/// connection. The exhaustive `match` in [`ClientRequest::access`] makes the
/// compiler refuse to build until the author answers the question.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Access {
    /// Reads state and changes nothing.
    Read,
    /// Writes account or local state; refused on a read-only connection.
    Write,
}

/// Domain-oriented requests sent by frontends (CLI, GUI, scripts) to the daemon.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "action", content = "params", rename_all = "snake_case")]
pub enum ClientRequest {
    /// Handshake initiating connection, declaring client capabilities and read-only mode.
    Hello {
        protocol: u32,
        client_name: String,
        /// Local SQLite account within this daemon, independent of its profile/socket.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        local_account: Option<i32>,
        /// Require account-selection acknowledgement before any business request.
        #[serde(default)]
        account_selection: bool,
        read_only: bool,
        session_events: bool,
    },
    /// Query current connection state and credentials.
    GetStatus,

    // --- Messages ---
    ListMessages {
        chat_jid: String,
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        after: Option<String>,
    },
    GetMessage {
        chat_jid: String,
        message_id: String,
    },
    GetMessageContext {
        chat_jid: String,
        message_id: String,
        #[serde(default = "default_context_limit")]
        limit: usize,
    },
    SearchMessages {
        query: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
        #[serde(default)]
        has_media: bool,
        #[serde(default = "default_limit")]
        limit: usize,
    },
    ListStarredMessages {
        #[serde(default = "default_limit")]
        limit: usize,
        /// Pagination cursor (`next_cursor` from the previous page).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before: Option<String>,
    },
    StarMessage {
        chat_jid: String,
        message_id: String,
        starred: bool,
    },
    ClearChat {
        chat_jid: String,
        #[serde(default)]
        delete_starred: bool,
    },
    DeleteChat {
        chat_jid: String,
    },
    EditMessage {
        chat_jid: String,
        message_id: String,
        new_text: String,
    },
    RevokeMessage {
        chat_jid: String,
        message_id: String,
        for_everyone: bool,
    },
    ForwardMessage {
        source_chat_jid: String,
        message_id: String,
        target_chat_jid: String,
    },

    // --- Sends ---
    SendText {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        view_once: bool,
        to: String,
        message: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<String>,
        #[serde(default)]
        enqueue_only: bool,
    },
    SendMedia {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        view_once: bool,
        to: String,
        file_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mime_type: Option<String>,
        #[serde(default)]
        as_document: bool,
    },
    SendAudio {
        #[serde(default, skip_serializing_if = "std::ops::Not::not")]
        view_once: bool,
        to: String,
        file_path: String,
        #[serde(default)]
        ptt: bool,
    },
    SendReaction {
        chat_jid: String,
        message_id: String,
        emoji: String,
    },
    SendButtons {
        to: String,
        body: String,
        buttons: Vec<String>,
    },
    SendList {
        to: String,
        body: String,
        sections: Vec<crate::business::BusinessListSection>,
    },
    SendInteractive {
        to: String,
        body: String,
        content: crate::business::InteractiveContent,
    },
    SendForm {
        to: String,
        body: String,
        form: crate::business::BusinessFormSpec,
    },
    SendQuestion {
        to: String,
        question: String,
    },
    SendButtonReply {
        chat_jid: String,
        message_id: String,
        id: String,
    },
    SendInteractiveResponse {
        chat_jid: String,
        message_id: String,
        response: crate::business::NativeResponse,
    },
    SendQuestionResponse {
        chat_jid: String,
        message_id: String,
        text: String,
    },
    SendPoll {
        to: String,
        question: String,
        options: Vec<String>,
        #[serde(default = "default_poll_selectable")]
        selectable_count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        correct_index: Option<usize>,
    },
    /// Post a native WhatsApp Channel Question (`QuestionMessage`) to an owned channel.
    SendChannelQuestion {
        channel_jid: String,
        question: String,
    },
    /// Send a WebP sticker reaction (`STICKER_ANNOTATION`) attached to a message.
    SendStickerReaction {
        chat_jid: String,
        message_id: String,
        file_path: String,
    },
    VotePoll {
        chat_jid: String,
        poll_id: String,
        selected_option_indices: Vec<u32>,
    },
    SendLocation {
        to: String,
        latitude: f64,
        longitude: f64,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
    },
    /// Send a vCard contact message.
    SendContact {
        to: String,
        name: String,
        phone: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        org: Option<String>,
    },
    /// Create and send an E2E event message.
    SendEvent {
        to: String,
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        start_time: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        end_time: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        join_link: Option<String>,
        #[serde(default)]
        extra_guests_allowed: bool,
    },
    /// RSVP to an existing event message.
    RespondEvent {
        chat_jid: String,
        event_id: String,
        response: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        extra_guests: Option<i32>,
    },
    /// Schedule a text message for later delivery (Unix timestamp in seconds).
    ScheduleMessage {
        to: String,
        text: String,
        send_at: u64,
    },
    /// Cancel a previously scheduled message before its reveal.
    UnscheduleMessage {
        chat_jid: String,
        message_id: String,
        reveal_key_id: String,
    },
    SendStatus {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_jid: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        media_path: Option<String>,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        mentions: Vec<String>,
    },
    /// List active 24h status updates (personal, group, and channel statuses).
    ListStatuses {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        origin_jid: Option<String>,
        #[serde(default)]
        reshared_only: bool,
    },
    /// Reshare an existing status (personal, group, or channel status) to your own status.
    ReshareStatus {
        origin_jid: String,
        status_id: String,
    },
    /// Delete (revoke) one of your own status updates.
    DeleteStatus {
        status_id: String,
    },
    /// Mark a status update as viewed and send a read receipt.
    ViewStatus {
        origin_jid: String,
        status_id: String,
    },
    SendSticker {
        to: String,
        file_path: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        audio_path: Option<String>,
    },
    SendChannelForward {
        to: String,
        channel_jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        channel_name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        server_message_id: Option<i32>,
        message: String,
    },
    /// Send a grouped media album (2+ photos/videos).
    SendAlbum {
        to: String,
        file_paths: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// Send a bundled WebP sticker pack message.
    SendStickerPack {
        to: String,
        name: String,
        publisher: String,
        files: Vec<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// Answer an interactive list message by selecting one of its rows.
    SendListResponse {
        to: String,
        title: String,
        row_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reply_to: Option<String>,
    },

    // --- Chats ---
    ListChats {
        #[serde(default = "default_limit")]
        limit: usize,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        offset: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default)]
        archived: bool,
    },
    GetChat {
        jid: String,
    },
    MarkRead {
        chat_jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        through_message_id: Option<String>,
    },
    MarkUnread {
        chat_jid: String,
    },
    PinChat {
        chat_jid: String,
        pin: bool,
    },
    MuteChat {
        chat_jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        mute_duration_seconds: Option<u64>,
    },
    ArchiveChat {
        chat_jid: String,
        archive: bool,
    },
    /// Fetch per-user delivery/read receipts and reactions for a message or status.
    GetMessageReceipts {
        chat_jid: String,
        message_id: String,
    },
    /// Pin or unpin a message inside a chat (`PinInChatMessage`).
    PinMessage {
        chat_jid: String,
        message_id: String,
        pin: bool,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        duration_seconds: Option<u32>,
    },
    /// Set a chat's disappearing messages timer (seconds; 0 disables).
    SetChatDisappearing {
        chat_jid: String,
        duration_seconds: u32,
    },

    /// List WhatsApp AI bots from the server's bot directory.
    ListBots,
    // --- Lists (App State: Favourites & Custom Lists / Labels) ---
    ListChatLists,
    CreateChatList {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        color: Option<i32>,
    },
    DeleteChatList {
        label_id: String,
    },
    SetChatListMember {
        label_id: String,
        chat_jid: String,
        member: bool,
    },

    // --- Privacy & Advanced Privacy ---
    GetPrivacySettings,
    SetPrivacySetting {
        category: String,
        value: String,
    },
    GetStatusPrivacy,
    SetStatusPrivacy {
        /// `"contacts"`, `"blacklist"`, `"allowlist"`, or `"close_friends"`.
        mode: String,
        #[serde(default)]
        user_jids: Vec<String>,
    },

    // --- Media ---
    DownloadMedia {
        chat_jid: String,
        message_id: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        destination: Option<String>,
    },
    RetryMedia {
        chat_jid: String,
        message_id: String,
    },

    // --- Contacts ---
    ListContacts {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
    },
    CheckContact {
        phone: String,
    },
    GetContact {
        jid: String,
    },
    RefreshContacts {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jid: Option<String>,
    },
    SetContactAlias {
        jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        alias: Option<String>,
    },
    TagContact {
        jid: String,
        tag: String,
    },
    UntagContact {
        jid: String,
        tag: String,
    },

    // --- Groups ---
    ListGroups,
    GetGroupInfo {
        group_jid: String,
    },
    CreateGroup {
        subject: String,
        participants: Vec<String>,
    },
    SetGroupTopic {
        group_jid: String,
        topic: String,
    },
    SetGroupDescription {
        group_jid: String,
        description: String,
    },
    ManageGroupParticipant {
        group_jid: String,
        participant_jid: String,
        action: GroupParticipantAction,
    },
    GetGroupInviteLink {
        group_jid: String,
        #[serde(default)]
        reset: bool,
    },
    JoinGroup {
        invite_code: String,
    },
    LeaveGroup {
        group_jid: String,
    },

    // --- Profile & Presence ---
    GetProfile {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        jid: Option<String>,
    },
    SetProfileAbout {
        about: String,
    },
    SetProfileName {
        name: String,
    },
    SetProfilePicture {
        file_path: String,
    },
    RemoveProfilePicture,
    SetPresence {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
        state: PresenceState,
    },

    // --- Polls ---
    ListPolls {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
    },
    GetPoll {
        chat_jid: String,
        poll_id: String,
    },

    // --- Channels ---
    ListChannels,
    GetChannelInfo {
        channel_jid: String,
    },
    DiscoverChannels {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        query: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        view: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        limit: Option<u32>,
    },
    GetChannelByInvite {
        invite_code: String,
    },
    JoinChannel {
        channel_jid: String,
    },
    LeaveChannel {
        channel_jid: String,
    },
    CreateChannel {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        /// Optional base64-encoded image bytes to upload as the channel picture right after creation.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        picture: Option<String>,
    },
    UpdateChannel {
        channel_jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        name: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        reaction_codes: Option<String>,
    },
    DeleteChannel {
        channel_jid: String,
    },
    /// Create a channel admin invite via MEX and send a `NewsletterAdminInviteMessage` to `user_jid`.
    InviteChannelAdmin {
        channel_jid: String,
        user_jid: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        caption: Option<String>,
    },
    /// Revoke a pending channel admin invite for `user_jid`.
    RevokeChannelAdminInvite {
        channel_jid: String,
        user_jid: String,
    },
    /// Inspect a channel's admin count, current owners/admins, and pending invites.
    GetChannelAdminInfo {
        channel_jid: String,
    },
    SetChannelMute {
        channel_jid: String,
        muted: bool,
    },
    LoadChannelMessages {
        channel_jid: String,
        #[serde(default = "default_backfill_count")]
        count: u32,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        before_server_id: Option<u64>,
    },

    // --- Calls & History ---
    ListCalls {
        #[serde(default = "default_limit")]
        limit: usize,
    },
    /// Inspect the live ongoing/incoming call state in the daemon.
    GetCallStatus,
    HistoryCoverage {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
    },
    HistoryBackfill {
        chat_jid: String,
        #[serde(default = "default_backfill_count")]
        count: u32,
    },

    // --- Media & Store maintenance ---
    BackfillMedia {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
        #[serde(default = "default_limit")]
        limit: usize,
    },
    CleanupChats,
    PurgeMessages {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
    },

    // --- Profile extra ---
    GetBusinessProfile {
        jid: String,
    },

    // --- Groups extra ---
    /// Edit one group property: announce, locked, approval, add-mode, link-mode,
    /// ephemeral, no-forwarded.
    SetGroupSetting {
        group_jid: String,
        setting: String,
        value: String,
    },
    /// Create a community (parent group).
    CreateCommunity {
        name: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        description: Option<String>,
    },
    /// List subgroups of a community.
    ListCommunitySubgroups {
        community_jid: String,
    },
    /// Link (or unlink) an existing group to a community.
    LinkCommunityGroup {
        community_jid: String,
        group_jid: String,
        unlink: bool,
    },
    /// Set a group's or community's profile picture from a local image file.
    SetGroupPicture {
        group_jid: String,
        file_path: String,
    },
    /// Remove a group's or community's profile picture.
    RemoveGroupPicture {
        group_jid: String,
    },
    /// Fetch group metadata from an invite URL or code without joining.
    GetGroupInviteInfo {
        invite_code: String,
    },
    /// Accept a Group Invite V4 message (either from stored message lookup or explicit fields).
    AcceptGroupInviteV4 {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        chat_jid: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        message_id: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        group_jid: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        invite_code: Option<String>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        expiration: Option<i64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        admin_jid: Option<String>,
    },
    /// Allow or disallow non-admin members from suggesting new subgroups in a community.
    SetCommunityAllowSuggestions {
        community_jid: String,
        enabled: bool,
    },
    /// Transfer community ownership (superadmin role) to another member.
    TransferCommunityOwnership {
        community_jid: String,
        new_owner_jid: String,
    },
    /// Exit (leave) a community.
    LeaveCommunity {
        community_jid: String,
    },
    /// Deactivate (delete) a community; subgroups are unlinked but not deleted.
    DeactivateCommunity {
        community_jid: String,
    },
    /// Post a text message to the community's announcement group.
    SendCommunityAnnouncement {
        community_jid: String,
        text: String,
    },
    SetGroupPermissions {
        group_jid: String,
        announce_only: bool,
        locked: bool,
    },
    ListGroupJoinRequests {
        group_jid: String,
    },
    ManageGroupJoinRequest {
        group_jid: String,
        participant_jid: String,
        approve: bool,
    },

    // --- Auth ---
    /// Ask the primary device for a phone-number pairing code.
    RequestPairCode {
        phone: String,
    },

    // --- Accounts ---
    ListAccounts,

    // --- Diagnostics & Storage ---
    GetStorageUsage,
    ClearMediaCache,
    DoctorCheck,
    ForgetSession,
    Shutdown,
}

impl ClientRequest {
    /// What this request does, per variant and without a catch-all.
    ///
    /// The counterpart to the old `matches!` list, which was permissive by
    /// default and had quietly left `RefreshContacts`, `BackfillMedia`,
    /// `HistoryBackfill`, `DownloadMedia` and `GetGroupInviteLink { reset: true }`
    /// out. A variant added here fails to compile until it declares itself.
    pub fn access(&self) -> Access {
        match self {
            // Reads: no account or local state is changed. `RequestPairCode`
            // mints credentials on the server, so it is a write.
            Self::Hello { .. }
            | Self::GetStatus
            | Self::ListMessages { .. }
            | Self::GetMessage { .. }
            | Self::GetMessageContext { .. }
            | Self::SearchMessages { .. }
            | Self::ListStarredMessages { .. }
            | Self::ListChats { .. }
            | Self::GetChat { .. }
            | Self::ListContacts { .. }
            | Self::CheckContact { .. }
            | Self::GetContact { .. }
            | Self::GetGroupInfo { .. }
            | Self::GetGroupInviteInfo { .. }
            | Self::ListGroupJoinRequests { .. }
            | Self::GetProfile { .. }
            | Self::GetBusinessProfile { .. }
            | Self::ListPolls { .. }
            | Self::GetPoll { .. }
            | Self::GetChannelAdminInfo { .. }
            | Self::DiscoverChannels { .. }
            | Self::GetChannelByInvite { .. }
            | Self::ListCalls { .. }
            | Self::GetCallStatus
            | Self::HistoryCoverage { .. }
            | Self::GetMessageReceipts { .. }
            | Self::ListStatuses { .. }
            | Self::ListCommunitySubgroups { .. }
            | Self::ListBots
            | Self::ListChatLists
            | Self::GetPrivacySettings
            | Self::GetStatusPrivacy
            | Self::GetStorageUsage
            | Self::DoctorCheck
            | Self::ListAccounts => Access::Read,

            // Listing groups reaches the server for the participating query,
            // but writes nothing: a read-only connection may still list them.
            Self::ListGroups => Access::Read,

            // `reset: true` mints a new link on the server; showing one only
            // reads it.
            Self::GetGroupInviteLink { reset: false, .. } => Access::Read,

            Self::GetGroupInviteLink { reset: true, .. }
            // Listing subscribed channels and fetching one channel's info
            // both reconcile the local store (follow state, mute, metadata)
            // from the server answer, so a read-only connection must not
            // be able to change which channels appear locally.
            | Self::ListChannels
            | Self::GetChannelInfo { .. }
            | Self::LoadChannelMessages { .. }
            | Self::RequestPairCode { .. }
            | Self::EditMessage { .. }
            | Self::RevokeMessage { .. }
            | Self::ForwardMessage { .. }
            | Self::SendText { .. }
            | Self::SendMedia { .. }
            | Self::SendAudio { .. }
            | Self::SendReaction { .. }
            | Self::SendButtons { .. }
            | Self::SendList { .. }
            | Self::SendInteractive { .. }
            | Self::SendForm { .. }
            | Self::SendQuestion { .. }
            | Self::SendButtonReply { .. }
            | Self::SendInteractiveResponse { .. }
            | Self::SendQuestionResponse { .. }
            | Self::SendPoll { .. }
            | Self::SendChannelQuestion { .. }
            | Self::SendStickerReaction { .. }
            | Self::VotePoll { .. }
            | Self::SendLocation { .. }
            | Self::SendContact { .. }
            | Self::SendEvent { .. }
            | Self::RespondEvent { .. }
            | Self::ScheduleMessage { .. }
            | Self::UnscheduleMessage { .. }
            | Self::SendStatus { .. }
            | Self::ReshareStatus { .. }
            | Self::DeleteStatus { .. }
            | Self::ViewStatus { .. }
            | Self::SendSticker { .. }
            | Self::SendChannelForward { .. }
            | Self::SendAlbum { .. }
            | Self::SendStickerPack { .. }
            | Self::InviteChannelAdmin { .. }
            | Self::RevokeChannelAdminInvite { .. }
            | Self::SendListResponse { .. }
            | Self::SetContactAlias { .. }
            | Self::TagContact { .. }
            | Self::UntagContact { .. }
            | Self::RefreshContacts { .. }
            | Self::SetGroupPermissions { .. }
            | Self::SetGroupSetting { .. }
            | Self::SetGroupPicture { .. }
            | Self::RemoveGroupPicture { .. }
            | Self::AcceptGroupInviteV4 { .. }
            | Self::CreateCommunity { .. }
            | Self::LinkCommunityGroup { .. }
            | Self::SetCommunityAllowSuggestions { .. }
            | Self::TransferCommunityOwnership { .. }
            | Self::LeaveCommunity { .. }
            | Self::DeactivateCommunity { .. }
            | Self::SendCommunityAnnouncement { .. }
            | Self::ManageGroupJoinRequest { .. }
            | Self::JoinChannel { .. }
            | Self::LeaveChannel { .. }
            | Self::CreateChannel { .. }
            | Self::UpdateChannel { .. }
            | Self::DeleteChannel { .. }
            | Self::SetChannelMute { .. }
            | Self::StarMessage { .. }
            | Self::PinMessage { .. }
            | Self::SetChatDisappearing { .. }
            | Self::CreateChatList { .. }
            | Self::DeleteChatList { .. }
            | Self::SetChatListMember { .. }
            | Self::SetPrivacySetting { .. }
            | Self::SetStatusPrivacy { .. }
            | Self::ClearChat { .. }
            | Self::DeleteChat { .. }
            | Self::CleanupChats
            | Self::PurgeMessages { .. }
            | Self::MarkRead { .. }
            | Self::MarkUnread { .. }
            | Self::PinChat { .. }
            | Self::MuteChat { .. }
            | Self::ArchiveChat { .. }
            | Self::DownloadMedia { .. }
            | Self::RetryMedia { .. }
            | Self::BackfillMedia { .. }
            | Self::HistoryBackfill { .. }
            | Self::CreateGroup { .. }
            | Self::SetGroupTopic { .. }
            | Self::SetGroupDescription { .. }
            | Self::ManageGroupParticipant { .. }
            | Self::JoinGroup { .. }
            | Self::LeaveGroup { .. }
            | Self::SetProfileAbout { .. }
            | Self::SetProfileName { .. }
            | Self::SetProfilePicture { .. }
            | Self::RemoveProfilePicture
            | Self::SetPresence { .. }
            | Self::ClearMediaCache
            | Self::ForgetSession
            | Self::Shutdown => Access::Write,
        }
    }

    /// Whether this request mutates account or local state.
    pub fn is_mutation(&self) -> bool {
        self.access() == Access::Write
    }
}

fn default_limit() -> usize {
    50
}

fn default_context_limit() -> usize {
    5
}

fn default_poll_selectable() -> u32 {
    1
}

fn default_backfill_count() -> u32 {
    50
}

#[cfg(test)]
mod tests {
    use super::{Access, ClientRequest as R};

    #[test]
    fn channel_forward_requires_write_access_and_keeps_the_post_id() {
        let json = serde_json::json!({
            "action": "send_channel_forward",
            "params": {
                "to": "1@s.whatsapp.net",
                "channel_jid": "2@newsletter",
                "channel_name": "News",
                "server_message_id": 42,
                "message": "Today"
            }
        });
        let request: R = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(request.access(), Access::Write);
        assert_eq!(serde_json::to_value(request).unwrap(), json);
    }

    /// The requests the old `matches!` list left out. Each one changes account
    /// or local state, so a read-only connection must refuse it.
    #[test]
    fn previously_unlisted_mutations_are_writes() {
        for request in [
            R::RefreshContacts { jid: None },
            R::BackfillMedia {
                chat_jid: None,
                limit: 50,
            },
            R::HistoryBackfill {
                chat_jid: "x@s.whatsapp.net".into(),
                count: 50,
            },
            R::DownloadMedia {
                chat_jid: "x@s.whatsapp.net".into(),
                message_id: "m".into(),
                destination: None,
            },
            R::GetGroupInviteLink {
                group_jid: "g@g.us".into(),
                reset: true,
            },
            R::RequestPairCode {
                phone: "5511999999999".into(),
            },
            R::SendListResponse {
                to: "x@s.whatsapp.net".into(),
                title: "menu".into(),
                row_id: "row-1".into(),
                reply_to: None,
            },
        ] {
            assert_eq!(request.access(), Access::Write, "{request:?}");
        }
    }

    /// Channel listing/info reconcile local follow state from the server
    /// answer; they are writes despite their names.
    #[test]
    fn channel_listing_and_info_are_writes() {
        for request in [
            R::ListChannels,
            R::GetChannelInfo {
                channel_jid: "120363000000000001@newsletter".into(),
            },
        ] {
            assert_eq!(request.access(), Access::Write, "{request:?}");
            assert!(request.is_mutation(), "{request:?}");
        }
        // The genuinely read-only channel lookups stay reads.
        for request in [
            R::DiscoverChannels {
                query: None,
                view: None,
                limit: None,
            },
            R::GetChannelByInvite {
                invite_code: "abc".into(),
            },
            R::GetChannelAdminInfo {
                channel_jid: "120363000000000001@newsletter".into(),
            },
        ] {
            assert_eq!(request.access(), Access::Read, "{request:?}");
        }
    }

    /// Showing an invite link reads it; only a reset writes one.
    #[test]
    fn showing_an_invite_link_is_a_read() {
        assert_eq!(
            R::GetGroupInviteLink {
                group_jid: "g@g.us".into(),
                reset: false,
            }
            .access(),
            Access::Read
        );
        assert!(
            !R::GetGroupInviteLink {
                group_jid: "g@g.us".into(),
                reset: false,
            }
            .is_mutation()
        );
    }

    /// Reads stay reads, so a read-only agent keeps working.
    #[test]
    fn listing_and_looking_up_do_not_mutate() {
        for request in [
            R::GetStatus,
            R::ListMessages {
                chat_jid: "x@s.whatsapp.net".into(),
                limit: 50,
                before: None,
                after: None,
            },
            R::SearchMessages {
                query: "oi".into(),
                chat_jid: None,
                has_media: false,
                limit: 50,
            },
            R::ListGroups,
            R::ListChats {
                limit: 50,
                offset: None,
                query: None,
                archived: false,
            },
            R::HistoryCoverage { chat_jid: None },
            R::ListCalls { limit: 50 },
            R::ListAccounts,
        ] {
            assert_eq!(request.access(), Access::Read, "{request:?}");
        }
    }
}
