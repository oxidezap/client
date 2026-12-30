//! CLI arguments and command definitions powered by `usage-rs`.

use usage_rs::{Args, Cli, Subcommands};

/// Lightweight, scriptable WhatsApp CLI for OxideZap
#[derive(Cli)]
#[usage(bin = "oxidezap-cli", version = "0.1.0", completion)]
pub struct OxidezapCli {
    /// Format output as JSON
    #[usage(long, global)]
    pub json: bool,

    /// Stream lifecycle events in NDJSON format
    #[usage(long, global)]
    pub events: bool,

    /// Refuse any mutating actions (read-only mode)
    #[usage(long, global, env = "OXIDEZAP_READONLY")]
    pub read_only: bool,

    /// Specify named account profile
    #[usage(long, global, env = "OXIDEZAP_ACCOUNT")]
    pub account: Option<String>,

    /// Select a local account inside the daemon, independently of --account
    #[usage(long, global, env = "OXIDEZAP_LOCAL_ACCOUNT")]
    pub local_account: Option<String>,

    /// Override daemon socket path
    #[usage(long, global, env = "OXIDEZAP_SOCKET")]
    pub socket: Option<String>,

    #[usage(subcommand)]
    pub command: Option<Commands>,
}

#[derive(Subcommands)]
pub enum Commands {
    /// Check authentication status or authenticate with WhatsApp
    Auth(AuthArgs),
    /// Display connection status and account identity
    Status(StatusArgs),
    /// List, inspect, and manage chats
    Chats(ChatsArgs),
    /// Search, read, and inspect messages
    Messages(MessagesArgs),
    /// Send text, media, reactions, polls, and locations
    Send(SendArgs),
    /// Search and inspect contacts
    Contacts(ContactsArgs),
    /// Group management and administration
    Groups(GroupsArgs),
    /// Inspect and vote on polls
    Poll(PollArgs),
    /// Respond (RSVP) to event messages
    Events(EventsArgs),
    /// Manage profile picture, name, and about text
    Profile(ProfileArgs),
    /// Manage WhatsApp App State chat lists (Favorites, custom lists)
    Lists(ListsArgs),
    /// Inspect and update privacy and advanced privacy settings
    Privacy(PrivacyArgs),
    /// List active statuses (personal, group, channel) and reshare statuses
    Statuses(StatusesArgs),
    /// List WhatsApp AI bots (including Meta AI)
    Bots(BotsArgs),
    /// Create and manage WhatsApp Communities
    Communities(CommunitiesArgs),
    /// Send presence indicators (composing, recording, paused)
    Presence(PresenceArgs),
    /// List call events history
    Calls(CallsArgs),
    /// Inspect local history coverage or backfill it
    History(HistoryArgs),
    /// Follow and manage broadcast channels
    Channels(ChannelsArgs),
    /// List daemon account profiles
    Accounts(AccountsArgs),
    /// Download or manage media attachments
    Media(MediaArgs),
    /// Inspect storage stats or clean cache
    Store(StoreArgs),
    /// Run diagnostics on daemon, database, and socket
    Doctor(DoctorArgs),
    /// Stream real-time events and sync notifications
    Sync(SyncArgs),
    /// Generate shell completion script
    Completion(CompletionArgs),
    /// Output Usage spec or launch MCP interface
    Mcp(McpArgs),
}

#[derive(Args)]
pub struct AuthArgs {
    /// Request phone number pairing code instead of QR code
    #[usage(long)]
    pub phone: Option<String>,
    /// Log out and invalidate local session credentials
    #[usage(long)]
    pub logout: bool,
}

#[derive(Args)]
pub struct StatusArgs {}

#[derive(Args)]
pub struct ChatsArgs {
    /// Subcommand to execute on chats
    #[usage(subcommand)]
    pub command: Option<ChatsSubcommand>,
}

#[derive(Subcommands)]
pub enum ChatsSubcommand {
    /// List conversations
    List(ChatsListArgs),
    /// Show metadata for a specific chat
    Show(ChatShowArgs),
    /// Mark a conversation as read
    MarkRead(ChatJidArg),
    /// Mark a conversation as unread
    MarkUnread(ChatJidArg),
    /// Pin a conversation to the top
    Pin(ChatJidArg),
    /// Unpin a conversation
    Unpin(ChatJidArg),
    /// Mute a conversation
    Mute(ChatJidArg),
    /// Unmute a conversation
    Unmute(ChatJidArg),
    /// Archive a conversation
    Archive(ChatJidArg),
    /// Unarchive a conversation
    Unarchive(ChatJidArg),
    /// Delete empty chat rows left behind
    Cleanup(ChatsCleanupArgs),
    /// Clear all messages in a conversation
    Clear(ChatJidArg),
    /// Delete a conversation
    Delete(ChatJidArg),
    /// Set disappearing messages timer for a conversation (0 to disable)
    Disappearing(ChatDisappearingArgs),
}

#[derive(Args)]
pub struct ChatDisappearingArgs {
    /// Chat JID
    pub jid: String,
    /// Expiration duration in seconds (0, 86400, 604800, 7776000)
    pub seconds: u32,
}

#[derive(Args)]
pub struct ChatsCleanupArgs {}

#[derive(Args)]
pub struct ChatsListArgs {
    /// Maximum number of chats to return
    #[usage(long, default = "50")]
    pub limit: usize,
    /// Include archived conversations
    #[usage(long)]
    pub archived: bool,
    /// Filter chats by name or JID
    #[usage(long)]
    pub query: Option<String>,
}

#[derive(Args)]
pub struct ChatShowArgs {
    /// Chat JID (e.g. 5511999999999@s.whatsapp.net or group JID)
    pub jid: String,
}

#[derive(Args)]
pub struct ChatJidArg {
    /// Chat JID
    pub jid: String,
}

#[derive(Args)]
pub struct MessagesArgs {
    #[usage(subcommand)]
    pub command: Option<MessagesSubcommand>,
}

#[derive(Subcommands)]
pub enum MessagesSubcommand {
    /// List messages in a chat
    List(MessagesListArgs),
    /// Show a message by ID
    Show(MessageShowArgs),
    /// Show messages surrounding a message ID
    Context(MessageContextArgs),
    /// Search messages using full-text search (FTS5)
    Search(MessagesSearchArgs),
    /// List starred messages
    Starred(MessagesStarredArgs),
    /// Star a message
    Star(MessageStarArgs),
    /// Unstar a message
    Unstar(MessageStarArgs),
    /// Pin a message inside a chat
    Pin(MessagePinArgs),
    /// Unpin a message inside a chat
    Unpin(MessageStarArgs),
    /// List per-user delivery/read receipts (viewers) and reactions for a message or status
    Receipts(MessageStarArgs),
    /// Edit a sent text message
    Edit(MessageEditArgs),
    /// Revoke/delete a sent message
    Revoke(MessageRevokeArgs),
    /// Forward a message to another chat
    Forward(MessageForwardArgs),
    /// Export a chat's history as JSON
    Export(MessagesExportArgs),
    /// Cancel a previously scheduled message before reveal
    Unschedule(MessageUnscheduleArgs),
    /// Drop stored payload of revoked messages, keeping tombstones
    Purge(MessagesPurgeArgs),
}

#[derive(Args)]
pub struct MessagesExportArgs {
    /// Chat JID to export
    pub chat: String,
    /// Maximum number of messages to export
    #[usage(long, default = "1000")]
    pub limit: usize,
    /// Output file (default: stdout)
    #[usage(long)]
    pub output: Option<String>,
}

#[derive(Args)]
pub struct MessagesPurgeArgs {
    /// Restrict purge to a chat (default: every chat)
    #[usage(long)]
    pub chat: Option<String>,
}

#[derive(Args)]
pub struct MessagesListArgs {
    /// Chat JID to list messages from
    pub chat: String,
    /// Maximum number of messages to return
    #[usage(long, default = "50")]
    pub limit: usize,
    /// Pagination cursor (next_cursor from the previous page)
    #[usage(long)]
    pub before: Option<String>,
    /// Pagination cursor (next_cursor from the previous page)
    #[usage(long)]
    pub after: Option<String>,
}

#[derive(Args)]
pub struct MessageShowArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID
    pub id: String,
}

#[derive(Args)]
pub struct MessageContextArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Center message ID
    pub id: String,
    /// Number of messages before and after
    #[usage(long, default = "5")]
    pub limit: usize,
}

#[derive(Args)]
pub struct MessagesSearchArgs {
    /// Search query string
    pub query: String,
    /// Restrict search to a specific chat
    #[usage(long)]
    pub chat: Option<String>,
    /// Only return messages with media attachments
    #[usage(long)]
    pub has_media: bool,
    /// Maximum number of search results
    #[usage(long, default = "50")]
    pub limit: usize,
}

#[derive(Args)]
pub struct MessagesStarredArgs {
    /// Maximum number of results
    #[usage(long, default = "50")]
    pub limit: usize,
    /// Pagination cursor (next_cursor from the previous page)
    #[usage(long)]
    pub before: Option<String>,
}

#[derive(Args)]
pub struct MessageStarArgs {
    /// Chat JID
    pub chat: String,
    /// Message ID
    pub id: String,
}

#[derive(Args)]
pub struct MessageEditArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID to edit
    #[usage(long)]
    pub id: String,
    /// New message text
    pub text: String,
}

#[derive(Args)]
pub struct MessageRevokeArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID to revoke
    pub id: String,
    /// Delete for everyone instead of just locally
    #[usage(long)]
    pub for_everyone: bool,
}

#[derive(Args)]
pub struct MessageForwardArgs {
    /// Source chat JID
    #[usage(long)]
    pub from: String,
    /// Message ID to forward
    #[usage(long)]
    pub id: String,
    /// Destination chat JID
    #[usage(long)]
    pub to: String,
}

#[derive(Args)]
pub struct SendArgs {
    #[usage(subcommand)]
    pub command: Option<SendSubcommand>,
}

#[derive(Subcommands)]
pub enum SendSubcommand {
    /// Send a text message
    Text(SendTextArgs),
    /// Send a media file (image, video, document)
    File(SendFileArgs),
    /// Send a voice note (PTT audio)
    Voice(SendVoiceArgs),
    /// React to a message with an emoji
    React(SendReactArgs),
    /// Send quick replies
    Buttons(SendButtonsArgs),
    /// Send a list grouped by section
    List(SendListArgs),
    /// Send native buttons or a carousel
    Interactive(SendInteractiveArgs),
    /// Send an OxideZap form
    Form(SendFormArgs),
    /// Ask a question
    Question(SendQuestionArgs),
    /// Answer a button, question or native interaction
    Answer(SendAnswerArgs),
    /// Send a poll (or quiz with --correct)
    Poll(SendPollArgs),
    /// Send a WebP sticker reaction attached to a message
    StickerReact(SendStickerReactArgs),
    /// Send a location pin
    Location(SendLocationArgs),
    /// Send a shared contact card (vCard)
    Contact(SendContactArgs),
    /// Create and send an event message
    Event(SendEventArgs),
    /// Schedule a text message for later delivery
    Scheduled(SendScheduledArgs),
    /// Send a status update (broadcast)
    Status(SendStatusArgs),
    /// Send a WebP sticker
    Sticker(SendStickerArgs),
    /// Forward a text post with its source channel
    ChannelForward(SendChannelForwardArgs),
    /// Send a grouped media album (2+ photos/videos)
    Album(SendAlbumArgs),
    /// Send a bundled WebP sticker pack
    StickerPack(SendStickerPackArgs),
    /// Answer an interactive list message by selecting a row
    Select(SendSelectArgs),
}

#[derive(Args)]
pub struct SendChannelForwardArgs {
    /// Recipient phone number, JID or chat name
    #[usage(long)]
    pub to: String,
    /// Source channel JID ending in @newsletter
    #[usage(long)]
    pub channel: String,
    /// Channel display name
    #[usage(long)]
    pub name: Option<String>,
    /// Original channel post ID
    #[usage(long)]
    pub server_message_id: Option<i32>,
    /// Text of the forwarded post
    pub message: String,
}

#[derive(Args)]
pub struct SendAlbumArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Optional caption attached to the first item
    #[usage(long)]
    pub caption: Option<String>,
    /// Media file paths (at least 2: jpg, png, webp, mp4)
    pub files: Vec<String>,
}

#[derive(Args)]
pub struct SendStickerPackArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Pack display name
    #[usage(long)]
    pub name: String,
    /// Pack publisher name
    #[usage(long)]
    pub publisher: String,
    /// Optional pack description
    #[usage(long)]
    pub description: Option<String>,
    /// Optional message caption
    #[usage(long)]
    pub caption: Option<String>,
    /// WebP sticker file paths (at least 1)
    pub files: Vec<String>,
}

#[derive(Args)]
pub struct SendSelectArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Row id from the list message being answered
    #[usage(long)]
    pub row_id: String,
    /// Title of the list being answered
    #[usage(long, default = "")]
    pub title: String,
    /// Quoted message ID to reply to
    #[usage(long)]
    pub reply_to: Option<String>,
}

#[derive(Args)]
pub struct SendStickerArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Path to an optional Ogg Opus soundtrack
    #[usage(long)]
    pub audio: Option<String>,
    /// Path to WebP sticker file
    pub file: String,
}

#[derive(Args)]
pub struct SendTextArgs {
    /// Mark this message as view once
    #[usage(long)]
    pub view_once: bool,
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Message text content
    pub message: String,
    /// Quoted message ID to reply to
    #[usage(long)]
    pub reply_to: Option<String>,
    /// Senders to mention in the message
    #[usage(long)]
    pub mentions: Vec<String>,
    /// Return immediately once daemon enqueues message without waiting for network ACK
    #[usage(long)]
    pub enqueue: bool,
}

#[derive(Args)]
pub struct SendFileArgs {
    /// Mark this message as view once
    #[usage(long)]
    pub view_once: bool,
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Path to file on local filesystem
    pub file: String,
    /// Optional caption for image/video/document
    #[usage(long)]
    pub caption: Option<String>,
    /// Force sending as document attachment
    #[usage(long)]
    pub as_document: bool,
}

#[derive(Args)]
pub struct SendVoiceArgs {
    /// Mark this message as view once
    #[usage(long)]
    pub view_once: bool,
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Path to audio file
    pub file: String,
}

#[derive(Args)]
pub struct SendReactArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID to react to
    #[usage(long)]
    pub id: String,
    /// Emoji reaction (or empty string to remove reaction)
    pub emoji: String,
}

#[derive(Args)]
pub struct SendButtonsArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    pub body: String,
    /// Repeat once per reply label
    #[usage(long = "button")]
    pub buttons: Vec<String>,
}

#[derive(Args)]
pub struct SendListArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    pub body: String,
    /// JSON array of sections with title and rows containing id, title and optional description
    #[usage(long)]
    pub sections: String,
}

#[derive(Args)]
pub struct SendInteractiveArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    pub body: String,
    /// JSON object with a buttons or carousel array
    #[usage(long)]
    pub content: String,
}

#[derive(Args)]
pub struct SendFormArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    pub body: String,
    /// JSON object with title and fields containing id, label, input and optional required
    #[usage(long)]
    pub form: String,
}

#[derive(Args)]
pub struct SendQuestionArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    pub question: String,
}

#[derive(Args)]
pub struct SendAnswerArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Original message ID
    #[usage(long)]
    pub reply_to: String,
    /// Button or template reply ID
    #[usage(long)]
    pub button: Option<String>,
    /// Answer to a question
    #[usage(long)]
    pub text: Option<String>,
    /// Native reply JSON with quick_reply, selection or form
    #[usage(long)]
    pub response: Option<String>,
}

#[derive(Args)]
pub struct SendPollArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Question title
    pub question: String,
    /// Poll option choices (at least 2)
    #[usage(long = "option")]
    pub options: Vec<String>,
    /// Number of selectable choices (default: 1)
    #[usage(long, default = "1")]
    pub selectable: u32,
    /// Optional 0-based index of the correct answer to make this a Quiz
    #[usage(long)]
    pub correct: Option<usize>,
}

#[derive(Args)]
pub struct SendStickerReactArgs {
    /// Chat JID
    pub chat: String,
    /// Target message ID
    pub id: String,
    /// Path to .webp sticker file
    pub file: String,
}

#[derive(Args)]
pub struct SendLocationArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Latitude
    #[usage(long)]
    pub lat: f64,
    /// Longitude
    #[usage(long)]
    pub lng: f64,
    /// Location name or address
    #[usage(long)]
    pub name: Option<String>,
}

#[derive(Args)]
pub struct SendStatusArgs {
    /// Status update text content or media caption
    #[usage(default = "")]
    pub text: String,
    /// Optional group JID (@g.us) or owned channel JID (@newsletter) to post a Group/Channel Status to
    #[usage(long)]
    pub group: Option<String>,
    /// Optional owned channel JID (@newsletter) to post a Channel Status to
    #[usage(long)]
    pub channel: Option<String>,
    /// Optional local photo/video file path to post as a media status
    #[usage(long)]
    pub media: Option<String>,
    /// Mention a group (@g.us) or contact JID in this status (repeatable)
    #[usage(long)]
    pub mention: Vec<String>,
}

#[derive(Args)]
pub struct ContactsArgs {
    #[usage(subcommand)]
    pub command: Option<ContactsSubcommand>,
}

#[derive(Subcommands)]
pub enum ContactsSubcommand {
    /// Search contacts in local address book
    Search(ContactsSearchArgs),
    /// Show one contact by JID
    Show(ContactShowArgs),
    /// Check live if phone number is registered on WhatsApp
    Check(ContactCheckArgs),
    /// Refresh contacts from the network
    Refresh(ContactRefreshArgs),
    /// Set or clear a contact's local alias
    Alias(ContactAliasArgs),
    /// Tag a contact locally
    Tag(ContactTagArgs),
    /// Remove a local tag from a contact
    Untag(ContactTagArgs),
}

#[derive(Args)]
pub struct ContactShowArgs {
    /// Contact JID
    pub jid: String,
}

#[derive(Args)]
pub struct ContactRefreshArgs {
    /// Refresh a single JID (default: the whole address book)
    #[usage(long)]
    pub jid: Option<String>,
}

#[derive(Args)]
pub struct ContactAliasArgs {
    /// Contact JID
    #[usage(long)]
    pub jid: String,
    /// Alias text (omit to clear)
    pub alias: Option<String>,
}

#[derive(Args)]
pub struct ContactTagArgs {
    /// Contact JID
    #[usage(long)]
    pub jid: String,
    /// Tag text
    pub tag: String,
}

#[derive(Args)]
pub struct ContactsSearchArgs {
    /// Search query
    pub query: Option<String>,
    /// Limit results
    #[usage(long, default = "50")]
    pub limit: usize,
}

#[derive(Args)]
pub struct ContactCheckArgs {
    /// Phone number with country code (e.g. +5511999999999)
    pub phone: String,
}

#[derive(Args)]
pub struct GroupsArgs {
    #[usage(subcommand)]
    pub command: Option<GroupsSubcommand>,
}

#[derive(Subcommands)]
pub enum GroupsSubcommand {
    /// List joined groups
    List(GroupsListArgs),
    /// Show group details and members
    Info(GroupInfoArgs),
    /// Create a new group
    Create(GroupCreateArgs),
    /// Change group topic / title
    Rename(GroupRenameArgs),
    /// Change group description
    Description(GroupDescriptionArgs),
    /// Add participants to group
    Add(GroupParticipantArgs),
    /// Remove participant from group
    Remove(GroupParticipantArgs),
    /// Promote participant to admin
    Promote(GroupParticipantArgs),
    /// Demote admin to regular participant
    Demote(GroupParticipantArgs),
    /// Leave a group
    Leave(GroupJidArg),
    /// Show or reset the invite link
    Invite(GroupInviteArgs),
    /// Inspect group metadata from an invite URL or code without joining
    InviteInfo(GroupJoinArgs),
    /// Join a group through its invite code
    Join(GroupJoinArgs),
    /// Accept a Group Invite V4 message (from stored message or explicit fields)
    AcceptInviteV4(GroupAcceptInviteV4Args),
    /// Set a group or community's profile picture from a local image file
    SetPicture(GroupSetPictureArgs),
    /// Remove a group or community's profile picture
    RemovePicture(GroupJidArg),
    /// Set announce-only and locked modes
    Permissions(GroupPermissionsArgs),
    /// Edit one group setting (announce, locked, approval, add_mode, link_mode, ephemeral, no_forwarded)
    Setting(GroupSettingArgs),
    /// List pending membership requests
    Requests(GroupJidArg),
    /// Approve a membership request
    Approve(GroupParticipantArgs),
    /// Reject a membership request
    Reject(GroupParticipantArgs),
    /// Remove empty chat rows left behind (left groups included)
    Prune(GroupsPruneArgs),
}

#[derive(Args)]
pub struct GroupInviteArgs {
    /// Group JID
    pub jid: String,
    /// Reset the link instead of showing it
    #[usage(long)]
    pub reset: bool,
}

#[derive(Args)]
pub struct GroupJoinArgs {
    /// Invite code or chat.whatsapp.com URL
    pub code: String,
}

#[derive(Args)]
pub struct GroupSetPictureArgs {
    /// Group or community JID (@g.us)
    pub jid: String,
    /// Path to image file (JPEG, PNG, WebP or GIF; converted to JPEG)
    pub file: String,
}

#[derive(Args)]
pub struct GroupAcceptInviteV4Args {
    /// Chat JID containing the stored Group Invite V4 message
    #[usage(long)]
    pub chat: Option<String>,
    /// Stored Group Invite V4 message ID
    #[usage(long)]
    pub id: Option<String>,
    /// Group JID (when passing explicit V4 fields)
    #[usage(long)]
    pub group: Option<String>,
    /// V4 invite code (when passing explicit V4 fields)
    #[usage(long)]
    pub code: Option<String>,
    /// Invite expiration timestamp in unix seconds
    #[usage(long)]
    pub expiration: Option<i64>,
    /// Admin JID or phone number who sent the V4 invite
    #[usage(long)]
    pub admin: Option<String>,
}

#[derive(Args)]
pub struct GroupPermissionsArgs {
    /// Group JID
    #[usage(long)]
    pub jid: String,
    /// Only admins can send messages
    #[usage(long)]
    pub announce_only: bool,
    /// Only admins can edit group info
    #[usage(long)]
    pub locked: bool,
}

#[derive(Args)]
pub struct GroupsPruneArgs {}

#[derive(Args)]
pub struct GroupsListArgs {}

#[derive(Args)]
pub struct GroupInfoArgs {
    /// Group JID
    pub jid: String,
}

#[derive(Args)]
pub struct GroupCreateArgs {
    /// Subject/title of group
    pub subject: String,
    /// Initial participant JIDs or phone numbers
    #[usage(long = "participant")]
    pub participants: Vec<String>,
}

#[derive(Args)]
pub struct GroupRenameArgs {
    /// Group JID
    #[usage(long)]
    pub jid: String,
    /// New group topic/title
    pub title: String,
}

#[derive(Args)]
pub struct GroupDescriptionArgs {
    /// Group JID
    #[usage(long)]
    pub jid: String,
    /// New group description
    pub description: String,
}

#[derive(Args)]
pub struct GroupParticipantArgs {
    /// Group JID
    #[usage(long)]
    pub group: String,
    /// Participant JID or phone number
    pub participant: String,
}

#[derive(Args)]
pub struct GroupJidArg {
    /// Group JID
    pub jid: String,
}

#[derive(Args)]
pub struct PollArgs {
    #[usage(subcommand)]
    pub command: Option<PollSubcommand>,
}

#[derive(Subcommands)]
pub enum PollSubcommand {
    /// List polls as their creation messages describe them
    List(PollListArgs),
    /// Show one poll by message ID
    Show(PollShowArgs),
    /// Vote on a poll option
    Vote(PollVoteArgs),
}

#[derive(Args)]
pub struct PollListArgs {
    /// Restrict to a chat (default: every chat)
    #[usage(long)]
    pub chat: Option<String>,
    /// Maximum number of polls
    #[usage(long, default = "50")]
    pub limit: usize,
}

#[derive(Args)]
pub struct PollShowArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Poll message ID
    pub poll: String,
}

#[derive(Args)]
pub struct PollVoteArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Poll message ID
    #[usage(long)]
    pub poll: String,
    /// Option indexes to select (0-based)
    pub options: Vec<u32>,
}

#[derive(Args)]
pub struct ProfileArgs {
    #[usage(subcommand)]
    pub command: Option<ProfileSubcommand>,
}

#[derive(Subcommands)]
pub enum ProfileSubcommand {
    /// Get profile about text or details
    Get(ProfileGetArgs),
    /// Get a business profile (verified name, about, picture)
    Business(ProfileGetArgs),
    /// Set profile About status text
    SetAbout(ProfileSetAboutArgs),
    /// Set profile display name
    SetName(ProfileSetNameArgs),
    /// Set profile picture from file
    SetPicture(ProfileSetPictureArgs),
    /// Remove profile picture
    RemovePicture(ProfileRemovePictureArgs),
}

#[derive(Args)]
pub struct ProfileGetArgs {
    /// Contact JID (default: self)
    pub jid: Option<String>,
}

#[derive(Args)]
pub struct ProfileSetAboutArgs {
    /// About text
    pub text: String,
}

#[derive(Args)]
pub struct ProfileSetNameArgs {
    /// Push display name
    pub name: String,
}

#[derive(Args)]
pub struct ProfileSetPictureArgs {
    /// Path to image file (JPEG, PNG, WebP or GIF; converted to JPEG)
    pub file: String,
}

#[derive(Args)]
pub struct ProfileRemovePictureArgs {}

#[derive(Args)]
pub struct PresenceArgs {
    #[usage(subcommand)]
    pub command: Option<PresenceSubcommand>,
}

#[derive(Subcommands)]
pub enum PresenceSubcommand {
    /// Send typing indicator
    Typing(PresenceChatArgs),
    /// Send paused indicator (stopped typing)
    Paused(PresenceChatArgs),
    /// Send recording audio indicator
    Recording(PresenceChatArgs),
    /// Appear online to everyone
    Online(PresenceGlobalArgs),
    /// Appear offline to everyone
    Offline(PresenceGlobalArgs),
}

#[derive(Args)]
pub struct PresenceGlobalArgs {}

#[derive(Args)]
pub struct PresenceChatArgs {
    /// Chat JID (optional; omit for global availability)
    pub chat: Option<String>,
}

#[derive(Args)]
pub struct CallsArgs {
    /// Maximum calls to list (when no subcommand is given)
    #[usage(long, default = "50")]
    pub limit: usize,
    #[usage(subcommand)]
    pub command: Option<CallsSubcommand>,
}

#[derive(Subcommands)]
pub enum CallsSubcommand {
    /// List call event history
    List(CallsListArgs),
    /// Show the current live call status
    Status,
    /// Alias for `calls status` (ongoing/incoming call)
    Active,
}

#[derive(Args)]
pub struct CallsListArgs {
    /// Maximum calls to list
    #[usage(long, default = "50")]
    pub limit: usize,
}

#[derive(Args)]
pub struct EventsArgs {
    #[usage(subcommand)]
    pub command: Option<EventsSubcommand>,
}

#[derive(Subcommands)]
pub enum EventsSubcommand {
    /// RSVP to an event message (going, not-going, maybe)
    Rsvp(EventRsvpArgs),
}

#[derive(Args)]
pub struct EventRsvpArgs {
    /// Chat JID containing the event
    pub chat: String,
    /// Event message ID
    pub event_id: String,
    /// Response: going, not-going, or maybe
    pub response: String,
    /// Optional number of extra guests
    #[usage(long)]
    pub extra_guests: Option<i32>,
}

#[derive(Args)]
pub struct SendContactArgs {
    /// Unique chat or contact name, phone number or JID
    #[usage(long)]
    pub to: String,
    /// Contact display name
    #[usage(long)]
    pub name: String,
    /// Contact phone number
    #[usage(long)]
    pub phone: String,
    /// Optional organization name
    #[usage(long)]
    pub org: Option<String>,
}

#[derive(Args)]
pub struct SendEventArgs {
    /// Recipient name, phone number or JID
    #[usage(long)]
    pub to: Option<String>,
    /// Event title, or the recipient in the legacy positional form
    pub title: String,
    /// Event title when the recipient is positional
    pub legacy_title: Option<String>,
    /// Event description
    #[usage(long)]
    pub description: Option<String>,
    /// Start time (Unix seconds)
    #[usage(long)]
    pub start_time: Option<i64>,
    /// End time (Unix seconds)
    #[usage(long)]
    pub end_time: Option<i64>,
    /// Call or meeting join link
    #[usage(long)]
    pub join_link: Option<String>,
    /// Allow extra guests on RSVPs
    #[usage(long)]
    pub extra_guests: bool,
}

#[derive(Args)]
pub struct SendScheduledArgs {
    /// Unique chat or contact name, phone number or JID
    pub to: String,
    /// Unix timestamp in seconds when the message should reveal
    #[usage(long)]
    pub at: u64,
    /// Message text content
    pub text: String,
}

#[derive(Args)]
pub struct MessageUnscheduleArgs {
    /// Chat JID containing the scheduled message
    pub chat: String,
    /// Scheduled message ID
    pub id: String,
    /// Reveal key ID returned when the message was scheduled
    #[usage(long)]
    pub reveal_key_id: String,
}

#[derive(Args)]
pub struct HistoryArgs {
    #[usage(subcommand)]
    pub command: Option<HistorySubcommand>,
}

#[derive(Subcommands)]
pub enum HistorySubcommand {
    /// Show how much history the store holds
    Coverage(HistoryCoverageArgs),
    /// Backfill history and report the resulting coverage
    Backfill(HistoryBackfillArgs),
}

#[derive(Args)]
pub struct HistoryCoverageArgs {
    /// Restrict to a chat (default: the whole account)
    #[usage(long)]
    pub chat: Option<String>,
}

#[derive(Args)]
pub struct HistoryBackfillArgs {
    /// Chat JID to backfill
    pub chat: String,
    /// How deep the warm reads go
    #[usage(long, default = "100")]
    pub count: u32,
}

#[derive(Args)]
pub struct ChannelsArgs {
    #[usage(subcommand)]
    pub command: Option<ChannelsSubcommand>,
}

#[derive(Subcommands)]
pub enum ChannelsSubcommand {
    /// List subscribed channels
    List(ChannelsListArgs),
    /// Discover recommended/trending channels you do not follow
    Discover(ChannelsDiscoverArgs),
    /// Show one channel
    Show(ChannelShowArgs),
    /// Follow a channel
    Join(ChannelShowArgs),
    /// Unfollow a channel
    Leave(ChannelShowArgs),
    /// Pin a channel (App State pin_v1)
    Pin(ChannelShowArgs),
    /// Unpin a channel (App State pin_v1)
    Unpin(ChannelShowArgs),
    /// Post a native QuestionMessage to an owned channel
    Question(ChannelQuestionArgs),
    /// Create a new channel
    Create(ChannelCreateArgs),
    /// Edit an owned channel's name and/or description
    Edit(ChannelEditArgs),
    /// Delete an owned channel
    Delete(ChannelShowArgs),
    /// Create a channel admin invite and send a NewsletterAdminInviteMessage to a user
    InviteAdmin(ChannelInviteAdminArgs),
    /// Revoke a pending channel admin invite for a user
    RevokeAdminInvite(ChannelRevokeAdminInviteArgs),
    /// Show a channel's admin count, owners/admins, and pending invites
    Admins(ChannelShowArgs),
    /// Mute notifications for a channel
    Mute(ChannelShowArgs),
    /// Unmute notifications for a channel
    Unmute(ChannelShowArgs),
    /// Fetch and display messages from a channel
    Messages(ChannelMessagesArgs),
}

#[derive(Args)]
pub struct ChannelCreateArgs {
    /// Channel name
    pub name: String,
    /// Optional channel description
    #[usage(long)]
    pub description: Option<String>,
}

#[derive(Args)]
pub struct ChannelEditArgs {
    /// Owned channel JID (@newsletter)
    pub jid: String,
    /// New channel name
    #[usage(long)]
    pub name: Option<String>,
    /// New channel description
    #[usage(long)]
    pub description: Option<String>,
    /// Allowed follower/visitor reactions: all, basic, or none
    #[usage(long)]
    pub reactions: Option<String>,
}

#[derive(Args)]
pub struct ChannelMessagesArgs {
    /// Channel JID (@newsletter)
    pub jid: String,
    /// Maximum number of messages to fetch (1-50)
    #[usage(long, default = "25")]
    pub limit: u32,
    /// Fetch messages older than this server ID
    #[usage(long)]
    pub before: Option<u64>,
}

#[derive(Args)]
pub struct ChannelQuestionArgs {
    /// Owned channel JID (@newsletter)
    pub jid: String,
    /// Question prompt text
    pub question: String,
}

#[derive(Args)]
pub struct ChannelInviteAdminArgs {
    /// Owned channel JID (@newsletter)
    pub channel: String,
    /// Target user JID
    pub user: String,
    /// Optional invite message caption
    #[usage(long)]
    pub caption: Option<String>,
}

#[derive(Args)]
pub struct ChannelRevokeAdminInviteArgs {
    /// Owned channel JID (@newsletter)
    pub channel: String,
    /// Target user JID
    pub user: String,
}

#[derive(Args)]
pub struct ChannelsDiscoverArgs {
    /// Optional search query
    #[usage(long)]
    pub query: Option<String>,
    /// Directory view (recommended, trending, popular, new)
    #[usage(long)]
    pub view: Option<String>,
    /// Maximum channels to return
    #[usage(long, default = "20")]
    pub limit: usize,
}

#[derive(Args)]
pub struct ChannelsListArgs {}

#[derive(Args)]
pub struct ChannelShowArgs {
    /// Channel JID
    pub jid: String,
}

#[derive(Args)]
pub struct AccountsArgs {
    #[usage(subcommand)]
    pub command: Option<AccountsSubcommand>,
}

#[derive(Subcommands)]
pub enum AccountsSubcommand {
    /// List known account profiles and their sockets
    List(AccountsListArgs),
    /// Print the export line selecting an account (eval it)
    Use(AccountsUseArgs),
    /// Register a new account profile and spawn its daemon
    Add(AccountsAddArgs),
    /// Stop a profile's daemon and delete its store
    Remove(AccountsRemoveArgs),
}

#[derive(Args)]
pub struct AccountsListArgs {}

#[derive(Args)]
pub struct AccountsUseArgs {
    /// Account profile id (or "default")
    pub id: String,
}

#[derive(Args)]
pub struct AccountsAddArgs {
    /// Account profile id (must match [A-Za-z0-9][A-Za-z0-9_-]*)
    pub id: String,
}

#[derive(Args)]
pub struct AccountsRemoveArgs {
    /// Account profile id (must match [A-Za-z0-9][A-Za-z0-9_-]*)
    pub id: String,
}

#[derive(Args)]
pub struct MediaArgs {
    #[usage(subcommand)]
    pub command: Option<MediaSubcommand>,
}

#[derive(Subcommands)]
pub enum MediaSubcommand {
    /// Download media attachment for a message
    Download(MediaDownloadArgs),
    /// Request re-upload from primary phone for expired media
    Retry(MediaRetryArgs),
    /// Fetch missing media into the cache
    Backfill(MediaBackfillArgs),
}

#[derive(Args)]
pub struct MediaBackfillArgs {
    /// Restrict to a chat (default: every chat)
    #[usage(long)]
    pub chat: Option<String>,
    /// Maximum number of messages to consider
    #[usage(long, default = "50")]
    pub limit: usize,
}

#[derive(Args)]
pub struct MediaDownloadArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID with attachment
    pub id: String,
    /// Destination file path on local filesystem
    #[usage(long)]
    pub output: Option<String>,
}

#[derive(Args)]
pub struct MediaRetryArgs {
    /// Chat JID
    #[usage(long)]
    pub chat: String,
    /// Message ID
    pub id: String,
}

#[derive(Args)]
pub struct StoreArgs {
    #[usage(subcommand)]
    pub command: Option<StoreSubcommand>,
}

#[derive(Subcommands)]
pub enum StoreSubcommand {
    /// Display storage statistics (database bytes, media cache)
    Stats(StoreStatsArgs),
    /// Clean up cached media files
    Cleanup(StoreCleanupArgs),
}

#[derive(Args)]
pub struct StoreStatsArgs {}

#[derive(Args)]
pub struct StoreCleanupArgs {}

#[derive(Args)]
pub struct DoctorArgs {}

#[derive(Args)]
pub struct SyncArgs {
    /// Follow events continuously
    #[usage(long)]
    pub follow: bool,
}

#[derive(Args)]
pub struct CompletionArgs {
    /// Target shell to generate completion script for
    #[usage(long, choices("bash", "zsh", "fish"))]
    pub shell: String,
}

#[derive(Args)]
pub struct MessagePinArgs {
    /// Chat JID
    pub chat: String,
    /// Message ID to pin
    pub id: String,
    /// Pin duration (24h, 7d, 30d, always; default: 7d)
    #[usage(long)]
    pub duration: Option<String>,
}

#[derive(Args)]
pub struct ListsArgs {
    #[usage(subcommand)]
    pub command: Option<ListsSubcommand>,
}

#[derive(Subcommands)]
pub enum ListsSubcommand {
    /// List all WhatsApp App State chat lists (Unread, Favorites, Groups, Communities, Custom)
    List(ListsListArgs),
    /// Create a new custom chat list in WhatsApp App State
    Create(ListsCreateArgs),
    /// Delete a custom chat list from WhatsApp App State
    Delete(ListsDeleteArgs),
    /// Add a chat to a list (use label ID or "favorites")
    Add(ListsMemberArgs),
    /// Remove a chat from a list (use label ID or "favorites")
    Remove(ListsMemberArgs),
}

#[derive(Args)]
pub struct ListsListArgs {}

#[derive(Args)]
pub struct ListsCreateArgs {
    /// Name of the custom list
    pub name: String,
    /// Optional color palette index (0..21)
    #[usage(long)]
    pub color: Option<i32>,
}

#[derive(Args)]
pub struct ListsDeleteArgs {
    /// Label ID of the custom list to delete
    pub id: String,
}

#[derive(Args)]
pub struct ListsMemberArgs {
    /// Label ID (or "favorites")
    pub label: String,
    /// Chat JID
    pub chat: String,
}

#[derive(Args)]
pub struct PrivacyArgs {
    #[usage(subcommand)]
    pub command: Option<PrivacySubcommand>,
}

#[derive(Subcommands)]
pub enum PrivacySubcommand {
    /// Fetch standard and advanced privacy settings
    Get(PrivacyGetArgs),
    /// Update a privacy or advanced privacy setting
    Set(PrivacySetArgs),
}

#[derive(Args)]
pub struct PrivacyGetArgs {}

#[derive(Args)]
pub struct PrivacySetArgs {
    /// Category: last, online, profile, status, groupadd, readreceipts, calladd, messages, defense, disable_link_previews, keep_chats_archived, default_disappearing
    pub category: String,
    /// Value (e.g. all, contacts, none, match_last_seen, known, off, on_standard, true, false, 86400)
    pub value: String,
}

#[derive(Args)]
pub struct StatusesArgs {
    #[usage(subcommand)]
    pub command: Option<StatusesSubcommand>,
}

#[derive(Subcommands)]
pub enum StatusesSubcommand {
    /// List active 24h status updates (personal, group, and channel)
    List(StatusesListArgs),
    /// Reshare a status (personal, group, or channel) to your own status
    Reshare(StatusReshareArgs),
    /// Delete (revoke) one of your own status updates
    Delete(StatusDeleteArgs),
    /// Mark a status update as viewed and send a read receipt
    View(StatusReshareArgs),
    /// Show the account's status privacy audience
    Privacy(StatusPrivacyArgs),
    /// Update the account's status privacy audience
    SetPrivacy(StatusSetPrivacyArgs),
}

#[derive(Args)]
pub struct StatusPrivacyArgs {}

#[derive(Args)]
pub struct StatusSetPrivacyArgs {
    /// Mode: contacts, blacklist, allowlist, or close_friends
    pub mode: String,
    /// Comma-separated JIDs (for blacklist, allowlist, or close_friends)
    #[usage(long)]
    pub jids: Option<String>,
}

#[derive(Args)]
pub struct StatusDeleteArgs {
    /// Status message ID to delete
    pub id: String,
}

#[derive(Args)]
pub struct StatusesListArgs {
    /// Filter by origin JID (status@broadcast, <group>@g.us, or <channel>@newsletter)
    #[usage(long)]
    pub origin: Option<String>,
    /// Show only reshared statuses
    #[usage(long)]
    pub reshared: bool,
}

#[derive(Args)]
pub struct StatusReshareArgs {
    /// Origin JID (status@broadcast, <group>@g.us, or <channel>@newsletter)
    pub origin: String,
    /// Status message ID to reshare
    pub id: String,
}

#[derive(Args)]
pub struct BotsArgs {
    #[usage(subcommand)]
    pub command: Option<BotsSubcommand>,
}

#[derive(Subcommands)]
pub enum BotsSubcommand {
    /// List available WhatsApp AI bots from the server directory
    List(BotsListArgs),
}

#[derive(Args)]
pub struct BotsListArgs {}

#[derive(Args)]
pub struct GroupSettingArgs {
    /// Group JID
    pub jid: String,
    /// Setting name: announce, locked, approval, add_mode, link_mode, ephemeral, no_forwarded
    pub setting: String,
    /// Setting value (on/off, admins/all, or seconds for ephemeral)
    pub value: String,
}

#[derive(Args)]
pub struct CommunitiesArgs {
    #[usage(subcommand)]
    pub command: Option<CommunitiesSubcommand>,
}

#[derive(Subcommands)]
pub enum CommunitiesSubcommand {
    /// Create a new WhatsApp Community
    Create(CommunityCreateArgs),
    /// List subgroups of a community
    Subgroups(CommunityJidArgs),
    /// Link an existing group to a community (or --unlink to remove)
    Link(CommunityLinkArgs),
    /// Send a text message to a community's announcement group
    Announce(CommunityAnnounceArgs),
    /// Allow or disallow non-admin members from suggesting new subgroups (on/off)
    AllowSuggestions(CommunityAllowSuggestionsArgs),
    /// Transfer community ownership (superadmin role) to another member
    TransferOwner(CommunityTransferOwnerArgs),
    /// Leave (exit) a community
    Leave(CommunityJidArgs),
    /// Show or reset a community's invite link
    Invite(CommunityInviteArgs),
    /// Deactivate (delete) a community; subgroups are unlinked but not deleted
    Deactivate(CommunityJidArgs),
}

#[derive(Args)]
pub struct CommunityInviteArgs {
    /// Community JID (@g.us)
    pub jid: String,
    /// Reset the invite link instead of showing it
    #[usage(long)]
    pub reset: bool,
}

#[derive(Args)]
pub struct CommunityAllowSuggestionsArgs {
    /// Community JID (@g.us)
    pub jid: String,
    /// on/off (or true/false)
    pub enabled: String,
}

#[derive(Args)]
pub struct CommunityTransferOwnerArgs {
    /// Community JID (@g.us)
    pub community: String,
    /// New owner JID or phone number
    pub new_owner: String,
}

#[derive(Args)]
pub struct CommunityCreateArgs {
    /// Community name
    pub name: String,
    /// Optional community description
    #[usage(long)]
    pub description: Option<String>,
}

#[derive(Args)]
pub struct CommunityJidArgs {
    /// Community JID (@g.us)
    pub jid: String,
}

#[derive(Args)]
pub struct CommunityLinkArgs {
    /// Community JID (@g.us)
    pub community: String,
    /// Group JID (@g.us) to link or unlink
    pub group: String,
    /// Unlink the group instead of linking it
    #[usage(long)]
    pub unlink: bool,
}

#[derive(Args)]
pub struct CommunityAnnounceArgs {
    /// Community JID (@g.us)
    pub community: String,
    /// Announcement text message
    pub text: String,
}

#[derive(Args)]
pub struct McpArgs {
    /// Output raw usage specification JSON
    #[usage(long)]
    pub spec: bool,
}
