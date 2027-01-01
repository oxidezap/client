use chrono::{DateTime, Utc};
use wacore_binary::{Jid, JidExt as _};
use waproto::whatsapp as wa;

/// Content class of a stored message: one label per renderable bubble type,
/// shared by every frontend (desktop, TUI, mobile) so none of them hard-codes
/// label strings. Stored as text in the database; [`Other`](Self::Other)
/// round-trips labels written by a newer crate version.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub enum MessageKind {
    Text,
    Image,
    Video,
    /// Round video note ("ptv").
    VideoNote,
    Audio,
    /// Push-to-talk voice note ("ptt").
    VoiceNote,
    Sticker,
    /// A downloadable pack archive, distinct from an individual sticker.
    StickerPack,
    Document,
    Contact,
    Location,
    Poll,
    /// Parent for a grouped album; child media rows carry their own kinds.
    Album,
    /// A group system notice describing deliberately shared history.
    HistoryNotice,
    /// A locally materialized membership notification.
    GroupMembership,
    System,
    CallLog,
    MissedCall,
    /// WhatsApp product/catalog message.
    Product,
    Event,
    GroupInvite,
    /// Hydrated business template (WABA notification).
    Template,
    /// Reply to a template button.
    TemplateReply,
    Buttons,
    ButtonsResponse,
    List,
    ListResponse,
    Interactive,
    InteractiveResponse,
    /// Placeholder for a message that could not be decrypted **yet** — a
    /// retry or a PDO placeholder-resend may still fill it in.
    Undecryptable,
    /// A view-once envelope or its phone-only unavailable placeholder.
    ViewOnce,
    /// A hosted-content fanout. Permanently unavailable to a companion, like
    /// [`ViewOnce`](Self::ViewOnce).
    Hosted,
    /// A bot-message fanout. Permanently unavailable to a companion, like
    /// [`ViewOnce`](Self::ViewOnce).
    Bot,
    /// A scheduled message's sealed envelope, waiting for the server to
    /// release its reveal key. The row keeps the envelope proto; the reveal
    /// rewrites the row as the inner message it was hiding. An own pending
    /// row also carries the inner text as a display projection and its
    /// reveal time, so the sender can see and cancel what is queued; that
    /// projection is not posted content — previews and search exclude this
    /// kind, and it never badges.
    ScheduledMessage,
    /// Real content this crate version doesn't classify.
    Unknown,
    /// A database label written by a newer crate version.
    Other(String),
}

impl MessageKind {
    /// Classify a WhatsApp message with the chat store's persisted vocabulary.
    pub fn of(message: &wa::Message) -> Self {
        Self::from_db(crate::materialize::message_kind(message).to_owned())
    }

    /// The database label. Stable: these are on-disk values.
    pub fn as_str(&self) -> &str {
        match self {
            Self::Text => "text",
            Self::Image => "image",
            Self::Video => "video",
            Self::VideoNote => "ptv",
            Self::Audio => "audio",
            Self::VoiceNote => "ptt",
            Self::Sticker => "sticker",
            Self::StickerPack => "sticker_pack",
            Self::Document => "document",
            Self::Contact => "contact",
            Self::Location => "location",
            Self::Poll => "poll",
            Self::Album => "album",
            Self::Product => "product",
            Self::Event => "event",
            Self::GroupInvite => "group_invite",
            Self::Template => "template",
            Self::TemplateReply => "template_reply",
            Self::Buttons => "buttons",
            Self::ButtonsResponse => "buttons_response",
            Self::List => "list",
            Self::ListResponse => "list_response",
            Self::Interactive => "interactive",
            Self::InteractiveResponse => "interactive_response",
            Self::Undecryptable => "undecryptable",
            Self::ViewOnce => "view_once",
            Self::Hosted => "hosted",
            Self::Bot => "bot",
            Self::ScheduledMessage => "scheduled_message",
            Self::HistoryNotice => "history_notice",
            Self::GroupMembership => "group_membership",
            Self::System => "system",
            Self::CallLog => "call",
            Self::MissedCall => "missed_call",
            Self::Unknown => "unknown",
            Self::Other(label) => label,
        }
    }

    /// The database labels whose content carries an attachment.
    ///
    /// A SQL fragment's worth of vocabulary, written beside [`Self::as_str`]
    /// so the two cannot drift: `has_media` filtering happens in the FTS
    /// query, where the rows the caller asked for are chosen before the limit
    /// applies, and a label added here without a matching `as_str` arm would
    /// be a filter that silently misses.
    pub(crate) const MEDIA_LABELS: &'static [&'static str] = &[
        "image", "video", "ptv", "audio", "ptt", "sticker", "document",
    ];

    pub fn from_db(label: String) -> Self {
        match label.as_str() {
            "text" => Self::Text,
            "image" => Self::Image,
            "video" => Self::Video,
            "ptv" => Self::VideoNote,
            "audio" => Self::Audio,
            "ptt" => Self::VoiceNote,
            "sticker" => Self::Sticker,
            "sticker_pack" => Self::StickerPack,
            "document" => Self::Document,
            "contact" => Self::Contact,
            "location" => Self::Location,
            "poll" => Self::Poll,
            "album" => Self::Album,
            "product" => Self::Product,
            "event" => Self::Event,
            "group_invite" => Self::GroupInvite,
            "template" => Self::Template,
            "template_reply" => Self::TemplateReply,
            "buttons" => Self::Buttons,
            "buttons_response" => Self::ButtonsResponse,
            "list" => Self::List,
            "list_response" => Self::ListResponse,
            "interactive" => Self::Interactive,
            "interactive_response" => Self::InteractiveResponse,
            "undecryptable" => Self::Undecryptable,
            "view_once" => Self::ViewOnce,
            "hosted" => Self::Hosted,
            "bot" => Self::Bot,
            "scheduled_message" => Self::ScheduledMessage,
            "history_notice" => Self::HistoryNotice,
            "group_membership" => Self::GroupMembership,
            "system" => Self::System,
            "call" => Self::CallLog,
            "missed_call" => Self::MissedCall,
            "unknown" => Self::Unknown,
            _ => Self::Other(label),
        }
    }
}

/// Delivery state of a stored message, on the same scale WhatsApp itself uses
/// (`WebMessageInfo.Status`), so history-sync statuses map through unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
#[repr(i32)]
pub enum MessageStatus {
    Error = 0,
    Pending = 1,
    ServerAck = 2,
    Delivered = 3,
    Read = 4,
    Played = 5,
}

impl MessageStatus {
    /// Where a status stands when two copies of one message disagree.
    ///
    /// Not the stored order, and that is the whole point: the numbers are
    /// WhatsApp's, and on that scale `Error` sits *below* `Pending`, so a
    /// plain `<` promotes a send that failed for good back to "sending" and
    /// leaves it there. What outranks what is: a failure outranks a send in
    /// flight, and any real answer from the server outranks both.
    pub fn precedence(self) -> u8 {
        match self {
            Self::Pending => 0,
            Self::Error => 1,
            Self::ServerAck => 2,
            Self::Delivered => 3,
            Self::Read => 4,
            Self::Played => 5,
        }
    }

    /// Whether `self` is the answer to keep when both describe one message.
    pub fn wins_over(self, held: Self) -> bool {
        self.precedence() > held.precedence()
    }

    /// The projection of the stored number.
    ///
    /// Anything past the scale this build knows is a state WhatsApp added
    /// beyond `Played`, so it reads as the furthest state there is rather
    /// than collapsing into the middle of the order: a message delivered and
    /// read used to render with the "sending" clock, and nothing corrected
    /// it, because the number in the row was right all along and only the
    /// projection lied.
    pub fn from_raw(raw: i32) -> Self {
        match raw {
            0 => Self::Error,
            1 => Self::Pending,
            2 => Self::ServerAck,
            3 => Self::Delivered,
            4 => Self::Read,
            raw if raw >= 5 => Self::Played,
            // Below the scale entirely: nothing to read it as, and a send is
            // at least under way.
            _ => Self::Pending,
        }
    }
}

/// One row of the chat list, ordered for display (pinned first, then most
/// recent activity).
#[derive(Debug, Clone)]
pub struct ChatEntry {
    pub jid: Jid,
    pub name: Option<String>,
    pub last_message_at: Option<DateTime<Utc>>,
    pub last_message_preview: Option<String>,
    /// Content class of the latest message, so a media preview can render as
    /// "\[photo\]"/"\[voice note\]" in whatever way (and language) the frontend
    /// chooses — the store never bakes in presentation strings.
    pub last_message_kind: Option<MessageKind>,
    /// `-1` means "manually marked unread" (WA Web convention).
    pub unread_count: i32,
    pub pinned_at: Option<DateTime<Utc>>,
    /// `Some(DateTime::MAX_UTC)` = muted forever (no expiry).
    pub muted_until: Option<DateTime<Utc>>,
    pub archived: bool,
    pub ephemeral_expiration: Option<u32>,
    /// Server-reported community relationship; `None` is unknown or unreadable.
    pub group_hierarchy: Option<oxidezap_core::GroupHierarchy>,
    /// Original database value retained so an older client can CAS-replace an
    /// unrecognized future role after fetching a fresh authoritative overview.
    pub group_hierarchy_json: Option<String>,
    /// Channel metadata for `@newsletter` chats, when known.
    pub channel_info: Option<oxidezap_core::ChannelInfo>,
    /// Whether this peer has a saved address-book contact (`full_name` or `first_name`).
    pub is_saved_contact: bool,
    /// Whether this conversation is in WhatsApp Favorites (App State).
    pub is_favorite: bool,
    /// Synced WhatsApp App State label IDs assigned to this conversation.
    pub label_ids: Vec<String>,
    /// Active pinned messages in this conversation, newest pin first.
    pub pinned_messages: Vec<oxidezap_core::PinnedMessage>,
}

/// Which chats to include in a chat-list page.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatArchiveFilter {
    /// Chats whose archived flag is false.
    Unarchived,
    /// Chats whose archived flag is true.
    Archived,
    /// Chats regardless of their archived flag.
    All,
}

impl ChatArchiveFilter {
    pub(crate) fn archived(self) -> Option<bool> {
        match self {
            Self::Unarchived => Some(false),
            Self::Archived => Some(true),
            Self::All => None,
        }
    }
}

/// The durable chat metadata a live message needs before it can alert.
///
/// `allowed` is conservative across an unmerged PN/LID pair: either side's
/// active mute or archive suppresses the notification. `name` is the best
/// stored candidate, not necessarily a displayable name; the session's name
/// resolver still decides whether it is a real subject or a placeholder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatNotificationMetadata {
    pub muted: bool,
    pub muted_until_ms: Option<i64>,
    pub archived: bool,
    pub allowed: bool,
    pub name: Option<String>,
}

/// The last store check before publishing a decrypted message to a front end.
/// A missing chat has no notification policy. A revoked row must stay hidden.
pub enum MessagePublication {
    Revoked,
    Visible {
        metadata: Option<ChatNotificationMetadata>,
        viewport_read: bool,
    },
}

pub type ReadBoundary = (i64, Vec<(String, bool, Option<String>)>);

#[derive(Default)]
pub struct ViewportRead {
    pub receipts: Vec<oxidezap_core::VisibleMessage>,
    pub sync_boundary: Option<ReadBoundary>,
}

/// A stored message. `message` is the decoded proto when the row has one and
/// it decodes cleanly; the denormalized columns (`kind`, `text`) always work
/// even when it doesn't.
#[derive(Debug, Clone)]
pub struct StoredMessage {
    pub group_membership: Option<oxidezap_core::GroupMembership>,
    pub chat_jid: Jid,
    pub id: String,
    pub sender_jid: Jid,
    pub from_me: bool,
    pub timestamp: DateTime<Utc>,
    pub kind: MessageKind,
    pub text: Option<String>,
    pub message: Option<Box<wa::Message>>,
    pub status: MessageStatus,
    pub starred: bool,
    pub edited_at: Option<DateTime<Utc>>,
    pub revoked: bool,
    /// A locally created tombstone that never contributed to unread counts.
    pub local_revoke_placeholder: bool,
    /// Shared history is read backfill and never contributes unread attention.
    pub received_as_shared_history: bool,
    /// Ordinary history for which no unread count was supplied.
    pub unread_backfill: bool,
    /// Arrival order within this store, ascending. Opaque: compare it, don't
    /// interpret it. It exists because the server's `t` is whole seconds, so
    /// two messages exchanged in the same second carry the same `timestamp`
    /// and something has to break the tie — this is the order the socket
    /// delivered them in, which is the order both ends display.
    ///
    /// The `messages.id` column (`INTEGER PRIMARY KEY`): persisted content,
    /// so a `VACUUM` or table rewrite preserves the values themselves, and
    /// the FTS index keys off them. Still `max(id) + 1` allocation, so
    /// deleting the newest message hands its number to the next arrival and
    /// clearing a chat entirely restarts at 1. A `seq` (or a
    /// [`MessageCursor`]/[`ArrivalCursor`] built from one) is good for a live
    /// paging session and must not be persisted across restarts or compared
    /// against a remembered value — a new message can legitimately land below
    /// one.
    ///
    /// It is *store* arrival, not wire arrival. Inbound rows are inserted as
    /// the socket delivers them, but an outgoing row is inserted when the host
    /// calls `record_outgoing`, which happens after its send resolves — so a
    /// peer reply that is decrypted and materialized in that gap, and that
    /// lands on the same whole second, takes the lower `seq`. That needs a full
    /// round trip to complete inside one second while a local enqueue is still
    /// pending, and it is bounded to same-second pairs; the ordering it
    /// replaced was wrong for roughly three of every four such pairs, in a
    /// fixed direction.
    pub seq: i64,
    /// Monotonic server id for posts in `@newsletter` channels.
    pub channel_server_id: Option<u64>,
    /// View count for channel posts when provided by the server.
    pub views_count: Option<u64>,
    /// Pin expiry timestamp in unix milliseconds (`i64::MAX` = no expiry) when pinned.
    pub pinned_until_ms: Option<i64>,
    /// When a pending scheduled message will reveal, unix milliseconds.
    /// Only set while `kind` is [`MessageKind::ScheduledMessage`] and the
    /// time is known (own schedules and own-device metadata); the reveal
    /// and a cancellation clear it with the pending kind.
    pub scheduled_at_ms: Option<i64>,
}

impl StoredMessage {
    pub fn is_view_once(&self) -> bool {
        self.kind == MessageKind::ViewOnce
            || self
                .message
                .as_deref()
                .is_some_and(|m| crate::view_once_kind(m).is_some())
    }

    /// Whether this page row can occupy one slot in the unread tail returned
    /// by [`crate::ChatStore::page_with_unread`]. The count determines how
    /// many eligible rows, starting at the newest, are actually unread.
    pub fn is_unread_candidate(&self) -> bool {
        !self.chat_jid.is_status_broadcast()
            && !self.from_me
            && !self.revoked
            && !self.local_revoke_placeholder
            && !self.received_as_shared_history
            && !self.unread_backfill
            && crate::store::read_state::counts_incoming(self.kind.as_str())
    }
}

/// Filter tab for `ChatStore::shared_media`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SharedMediaFilter {
    Media,
    Docs,
    Links,
}

impl From<oxidezap_core::SharedMediaTab> for SharedMediaFilter {
    fn from(tab: oxidezap_core::SharedMediaTab) -> Self {
        match tab {
            oxidezap_core::SharedMediaTab::Media => Self::Media,
            oxidezap_core::SharedMediaTab::Docs => Self::Docs,
            oxidezap_core::SharedMediaTab::Links => Self::Links,
        }
    }
}

/// Local in-chat pin/unpin write payload for [`ChatStore::record_pin_in_chat`].
#[derive(Debug, Clone)]
pub struct PinInChatWrite {
    pub chat: Jid,
    pub target_msg_id: String,
    pub pin_msg_id: String,
    pub sender: String,
    pub pinned: bool,
    pub duration_secs: Option<u32>,
    pub timestamp: DateTime<Utc>,
}

/// Synced App State label entry.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LabelEntry {
    pub id: String,
    pub name: String,
    pub color: u32,
    pub predefined_id: Option<i32>,
}

impl From<LabelEntry> for oxidezap_core::ChatLabel {
    fn from(entry: LabelEntry) -> Self {
        Self {
            id: entry.id,
            name: entry.name,
            color: entry.color,
            predefined_id: entry.predefined_id,
        }
    }
}

/// A stored encrypted poll vote envelope ready for decryption via `client.polls().aggregate_votes`.
#[derive(Debug, Clone)]
pub struct StoredPollVote {
    pub voter_jid: Jid,
    pub enc_payload: Vec<u8>,
    pub enc_iv: Vec<u8>,
    pub sender_ts_ms: i64,
}

/// A channel (newsletter) post ready to persist in `messages` + `channel_post_meta`.
#[derive(Debug, Clone)]
pub struct StoredChannelPost {
    pub message_id: String,
    pub server_id: u64,
    pub timestamp_ms: i64,
    pub is_from_me: bool,
    pub kind: String,
    pub text: Option<String>,
    pub proto: Option<Box<wa::Message>>,
    pub views_count: Option<u64>,
    pub revoked: bool,
    pub edited_at_ms: Option<i64>,
    /// Channel post reaction totals `(emoji_code, count)` when returned by the server.
    pub reactions: Vec<(String, u64)>,
}

/// Whole seconds as whole milliseconds, inside the range a `DateTime` can
/// hold.
///
/// The multiplication is the easy half. The hard half is that a stored
/// millisecond outside chrono's range reads back as `None`, and every reader
/// here turns `None` into `0` — which puts a chat at the top of the list on
/// the way in and at the bottom of the cursor on the way out. That chat is
/// then almost certainly the one a page ends on, so the cursor it writes asks
/// for rows older than the epoch and the chat list stops paginating for good.
/// A clamp keeps a nonsense timestamp nonsense rather than letting it become
/// a cursor that answers nothing.
pub(crate) fn secs_to_ms(secs: i64) -> i64 {
    clamp_ms(secs.saturating_mul(1000))
}

/// [`secs_to_ms`] for a wire field that counts seconds as a `u64`.
///
/// The cast is the half that has to happen first: `as i64` on anything above
/// `i64::MAX` wraps to a negative, so a timestamp far in the future arrives
/// as one far in the past — clamped to the wrong end of the range, and past
/// the `> 0` filters that guard pinning and muting, which read it as unset.
pub(crate) fn wire_secs_to_ms(secs: u64) -> i64 {
    secs_to_ms(i64::try_from(secs).unwrap_or(i64::MAX))
}

/// A millisecond count inside the range a `DateTime` can hold.
///
/// Applied on the way out as well as on the way in, because a row written
/// before the way in had it is still in the database.
pub(crate) fn clamp_ms(ms: i64) -> i64 {
    ms.clamp(
        DateTime::<Utc>::MIN_UTC.timestamp_millis(),
        DateTime::<Utc>::MAX_UTC.timestamp_millis(),
    )
}

/// Keyset-pagination cursor: pass the values of the oldest message you have to
/// fetch the page before it. Never an OFFSET — stable under concurrent inserts.
///
/// Stable under *inserts*, which is not the same as stable. A positive
/// message ack rewrites `messages.timestamp_ms` to the server's own send
/// clock, so the row a cursor names can move out from under it between two
/// pages and the next page then skips or repeats a few rows. Narrow in
/// practice: a cursor names the oldest row of a page and the rewrite reaches
/// only recent sends. Documented rather than designed around, because
/// ordering a timeline by anything but the timestamp both ends display costs
/// more than one refetch is worth.
#[derive(Debug, Clone)]
pub struct MessageCursor {
    pub timestamp_ms: i64,
    /// [`StoredMessage::seq`] of the same message. Must match the sort's
    /// tiebreak exactly, or a page boundary that lands inside a same-second
    /// run would skip or repeat rows.
    pub seq: i64,
}

impl From<&StoredMessage> for MessageCursor {
    fn from(m: &StoredMessage) -> Self {
        Self {
            timestamp_ms: m.timestamp.timestamp_millis(),
            seq: m.seq,
        }
    }
}

/// Keyset-pagination cursor for the session-wide arrival feed: pass the
/// [`seq`](StoredMessage::seq) of the last message on the page you have to
/// fetch the page after it, which is the next batch of older arrivals.
///
/// Separate from [`MessageCursor`] because the two order by different keys — a
/// per-chat page sorts by `(timestamp_ms, seq)` and the arrival feed sorts by
/// `seq` alone, so a cursor from one cannot page the other.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ArrivalCursor {
    /// [`StoredMessage::seq`] of the last message on the previous page.
    pub seq: i64,
}

impl From<&StoredMessage> for ArrivalCursor {
    fn from(m: &StoredMessage) -> Self {
        Self { seq: m.seq }
    }
}

/// Keyset-pagination cursor for the chat list: pass the values of the last
/// chat you have to fetch the page after it.
///
/// The list is two ordered runs — pinned chats by pin time, then the rest by
/// activity — so the cursor records which run it sits in (`pinned_at`) as well
/// as where.
#[derive(Debug, Clone)]
pub struct ChatCursor {
    /// `Some` for a cursor inside the pinned run, `None` for the activity run.
    pub pinned_at_ms: Option<i64>,
    pub last_message_ts: i64,
    pub jid: String,
}

impl From<&ChatEntry> for ChatCursor {
    fn from(c: &ChatEntry) -> Self {
        Self {
            pinned_at_ms: c.pinned_at.map(|t| t.timestamp_millis()),
            last_message_ts: c.last_message_at.map_or(0, |t| t.timestamp_millis()),
            jid: c.jid.to_string(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ReactionEntry {
    /// Only the sticker download fields. The original message can contain a quote or audio.
    pub sticker_proto: Option<Vec<u8>>,
    /// Original group author. An empty sender identifies this account.
    pub target_author: Option<String>,
    pub sender_jid: Jid,
    pub emoji: String,
    pub timestamp: DateTime<Utc>,
    /// Present for synthetic aggregate channel reaction counts (`sender_jid = "count:<N>[:<emoji>]"`).
    pub count: Option<u64>,
}

/// Per-user delivery/read state of one message (group "read by" lists).
#[derive(Debug, Clone)]
pub struct ReceiptEntry {
    pub user_jid: Jid,
    pub status: MessageStatus,
    pub timestamp: DateTime<Utc>,
}

#[derive(Debug, Clone)]
pub struct ContactEntry {
    pub jid: Jid,
    pub push_name: Option<String>,
    pub full_name: Option<String>,
    pub first_name: Option<String>,
    pub business_name: Option<String>,
    /// Device-local alias; never synced.
    pub alias: Option<String>,
    /// Device-local tags; never synced.
    pub tags: Vec<String>,
}

impl ContactEntry {
    /// Best display name available, WA Web precedence: address book (full,
    /// then first name), then push name, then business name.
    pub fn display_name(&self) -> Option<&str> {
        self.full_name
            .as_deref()
            .or(self.first_name.as_deref())
            .or(self.push_name.as_deref())
            .or(self.business_name.as_deref())
    }
}

#[derive(Debug, Clone)]
pub struct MediaRef {
    pub file_sha256: Vec<u8>,
    pub file_path: String,
    pub mime_type: Option<String>,
    pub size_bytes: Option<i64>,
    pub downloaded_at: DateTime<Utc>,
}

/// How much history the store holds: row count and time span, per chat or
/// account-wide. `None` bounds mean no rows at all, not an empty span.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageCoverage {
    pub stored_count: u64,
    pub oldest_ms: Option<i64>,
    pub newest_ms: Option<i64>,
}

/// The durable pointer from a chat to the profile picture it is showing.
///
/// Deliberately small, and deliberately not the picture itself. WhatsApp's own
/// picture id is kept so a conditional refresh can ask "has this changed"; the
/// cache key is kept so a restarted process can address bytes it fetched in an
/// earlier run without a metadata round trip. The signed CDN URL is *not* here:
/// it expires, and a credential does not belong in the store.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AvatarDescriptor {
    pub jid: Jid,
    pub picture_id: String,
    pub cache_key: String,
    pub updated_at: DateTime<Utc>,
}

/// One resolved display name and the value its lookup started from.
///
/// The pair is what makes the store write compare-and-swap: `expected` is
/// the `chats.name` the resolver observed BEFORE its network request, and
/// the write lands only when the row still holds it. A live rename that
/// commits while the request is in flight changes the row first, so the
/// older answer finds no match and is discarded rather than clobbering the
/// newer name. `None` matches only a NULL row.
///
/// Built with [`ChatNameWrite::checked`] by the resolver pass (which did
/// observe a pre-lookup value) or [`ChatNameWrite::set`] by a direct caller
/// (which holds none and wants plain "set to X" semantics, resolved live
/// inside the writer transaction).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatNameWrite {
    pub jid: Jid,
    pub expected: ChatNameExpected,
    pub name: String,
}

/// What a [`ChatNameWrite`] compares against.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ChatNameExpected {
    /// The row held this name when the lookup started. Matches only it.
    Was(String),
    /// The row held NULL when the lookup started. Matches only NULL — so a
    /// chat deleted in flight cannot match either.
    WasUnnamed,
    /// No pre-lookup observation: read the row live in the writer and set
    /// unconditionally (a same-value write is still a no-op broadcast).
    /// For direct setters, not for passes racing live renames.
    Any,
}

/// One authoritative group overview and the hierarchy observed before its
/// network request. The CAS prevents an older answer from replacing metadata
/// written by a newer lookup; no row is created by this enrichment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GroupHierarchyWrite {
    pub jid: Jid,
    /// Exact JSON read before the lookup; `None` means the SQL column was NULL.
    pub expected_json: Option<String>,
    pub hierarchy: oxidezap_core::GroupHierarchy,
}

impl GroupHierarchyWrite {
    /// A typed overview captured against the hierarchy currently in storage.
    pub fn checked(
        jid: Jid,
        expected: Option<oxidezap_core::GroupHierarchy>,
        hierarchy: oxidezap_core::GroupHierarchy,
    ) -> Self {
        Self::checked_json(
            jid,
            expected
                .map(|expected| serde_json::to_string(&expected).expect("hierarchy serializes")),
            hierarchy,
        )
    }

    /// A typed overview captured against the exact stored JSON, including a
    /// value this client cannot deserialize. The CAS can then recover rather
    /// than leaving future metadata permanently stuck in storage.
    pub fn checked_json(
        jid: Jid,
        expected_json: Option<String>,
        hierarchy: oxidezap_core::GroupHierarchy,
    ) -> Self {
        Self {
            jid,
            expected_json,
            hierarchy,
        }
    }
}

impl ChatNameWrite {
    /// A resolver answer: write `name` only if the row still holds the
    /// value the lookup started from (`None` = it held NULL).
    pub fn checked(jid: Jid, expected: Option<String>, name: String) -> Self {
        Self {
            jid,
            expected: match expected {
                Some(was) => ChatNameExpected::Was(was),
                None => ChatNameExpected::WasUnnamed,
            },
            name,
        }
    }

    /// A direct set: write `name` whatever the row holds now (still a
    /// no-op broadcast when it already holds it).
    pub fn set(jid: Jid, name: String) -> Self {
        Self {
            jid,
            expected: ChatNameExpected::Any,
            name,
        }
    }
}

/// Invalidation signal emitted after each committed write batch. Consumers
/// re-run the queries backing their visible state; the store never pushes row
/// data (query + invalidation, not cache duplication).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StoreChange {
    /// List-wide change, including deletions/archival that can require pruning.
    /// Ordering, previews and unread counts confined to one chat use `Messages`.
    Chats,
    /// One chat changed and only that chat needs rebuilding: its message set
    /// (insert/edit/revoke/reaction/status), a newly created chat, or a list-row
    /// field such as its activity timestamp or pin. The reloader answers with a
    /// scoped load that fetches the chat by JID, so it reaches one that has
    /// fallen past the first page.
    Messages { chat: Jid },
    /// One named row changed in a way a front end holding it must see even
    /// when it has fallen outside the reload's newest page — a scheduled
    /// message's outcome, which lands weeks after the row was drawn. The
    /// reloader carries that row by id alongside the page.
    Message { chat: Jid, id: String },
    /// Contact naming changed.
    Contacts,
}

/// Per-channel monotonic mute revision captured before a metadata request.
/// Missing rows have revision zero, until their first observed mute decision.
pub type ChannelMuteSnapshot = std::collections::BTreeMap<String, i64>;

/// Per-channel monotonic follow revision captured before a metadata request.
/// Missing rows have revision zero, until their first observed follow
/// decision. A metadata response applied against a snapshot only writes
/// `following` where the revision still matches, so a follow/unfollow made
/// while the request was in flight is never undone by the older answer.
pub type ChannelFollowSnapshot = std::collections::BTreeMap<String, i64>;

#[cfg(test)]
mod status_tests {
    use super::MessageStatus;

    #[test]
    fn a_status_past_the_scale_does_not_read_as_sending() {
        assert_eq!(MessageStatus::from_raw(5), MessageStatus::Played);
        assert_eq!(MessageStatus::from_raw(6), MessageStatus::Played);
        assert_eq!(MessageStatus::from_raw(99), MessageStatus::Played);
        assert_eq!(MessageStatus::from_raw(1), MessageStatus::Pending);
        assert_eq!(MessageStatus::from_raw(0), MessageStatus::Error);
    }

    #[test]
    fn a_failure_outranks_a_send_in_flight() {
        assert!(MessageStatus::Error.wins_over(MessageStatus::Pending));
        assert!(!MessageStatus::Pending.wins_over(MessageStatus::Error));
        assert!(MessageStatus::ServerAck.wins_over(MessageStatus::Error));
    }
}
