//! Decoupled application state, caches, and daemon IPC controllers.
//!
//! `state` depends on `crate::ui`, `crate::session`, `crate::platform`,
//! `crate::theme`, `crate::i18n`, `crate::video`, `crate::retained_image`,
//! `crate::utils`, and `crate::emoji`. It never depends on `crate::features`,
//! keeping the layering strictly acyclic (`ui <- state <- features`).

pub mod attaching;
pub mod call_card;
mod call_devices;
pub mod calls_ctl;
pub mod chat_row;
pub mod chats;
mod commands;
pub(crate) mod editing;
pub mod events;
pub mod forward;
pub mod media;
pub mod media_ctl;
mod media_materialization;
pub mod message_actions;
pub mod messages;
pub mod notices;
mod open_chat;
pub mod paging;
pub mod plugins_ctl;
pub mod recording;
pub mod recovery;
pub mod search;
pub mod settings;
pub mod status;
mod timeline_ctl;
pub mod viewer;

pub use attaching::PreviewFile;
pub use call_card::CallCard;
#[cfg(all(test, unix))]
pub(crate) use calls_ctl::exercise_call_frame_adoption;
#[allow(unused_imports)]
pub use calls_ctl::{CallPictures, Calls};
#[allow(unused_imports)]
pub use chat_row::{ChatKind, ChatRow, Preview, PreviewGlyph, Unread, display_name};
#[allow(unused_imports)]
pub use chats::{
    ChatFilter, ChatListCache, Survival, survives_archived_scan, survives_complete_load,
};
pub use editing::{EditDraft, EditMessage, can_edit_text};
#[allow(unused_imports)]
pub use events::generate_qr_png;
#[allow(unused_imports)]
pub use forward::ForwardPick;
pub use media::RecordingState;
#[allow(unused_imports)]
pub use media_ctl::{AUDIO_SPEEDS, sticker_payload_is_valid};
pub use message_actions::{DeleteConfirmation, can_delete_sent};
pub use messages::{BubbleIds, MessageListCache, TimelineItem, new_timeline_state};
#[allow(unused_imports)]
pub use notices::{Notice, Notices, Tone, what_went_wrong};
#[allow(unused_imports)]
pub use paging::{LOOKAHEAD_ROWS, Pages, Paging, nearing_end};
#[allow(unused_imports)]
pub use plugins_ctl::{FieldKey, Plugins};
#[allow(unused_imports)]
pub use recording::Recorder;
#[allow(unused_imports)]
pub use recovery::Recovering;
#[allow(unused_imports)]
pub use search::{ConversationSearch, Search};
#[allow(unused_imports)]
pub use settings::{Settings, SettingsSection, SettingsState};
#[allow(unused_imports)]
pub use status::{Destination, StatusMediaDraft, StatusPane, StatusPost};
#[allow(unused_imports)]
pub use viewer::{MediaViewer, Viewer};

use std::cell::RefCell;
use std::collections::{HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;

use indexmap::IndexMap;

use gpui::{
    AnyView, App, AppContext as _, Context, Entity, FocusHandle, Focusable, Image, KeyBinding,
    ListState, Pixels, ScrollStrategy, SystemNotification, Task, WeakEntity, Window, actions,
};
use gpui_component::VirtualListScrollHandle;
use gpui_component::input::InputState;

use crate::retained_image::RetainedImage;
use crate::session::{Failure, FromDaemon, Session};
use crate::theme::ActiveProductTheme as _;
use crate::ui::{
    MediaRevealTracker, MobilePanel, ResponsiveLayout, TransitionTracker,
    active_selection_message_snapshots, forget_window_selection_registry,
};
use crate::utils::{contains_ignore_case, mime_to_image_format};
use crate::video::{VideoPlayer, VideoPlayerState};
use log::{debug, error, info, warn};
use oxidezap_audio::{AudioPlayer, AudioRecorder, encode_to_opus_ogg};
use oxidezap_core::{
    AppState, Availability, CachedQrCode, CallOutcome, CallRecord, CallState, Chat, ChatMessage,
    ComposingKind, DownloadableMedia, Ending, Issued, MediaContent, MediaType, MessageStatus,
    OutgoingCall, PresenceRegistry, QuotedMessage, ReceiptType, Resend, Stage, SystemNotice,
    TypingSummary, UiEvent,
};
use wacore_binary::jid::{Jid, JidExt, observe_str};

/// The linked-device row at the foot of the sidebar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSummary {
    pub name: String,
    pub status: String,
    pub is_healthy: bool,
}

// ============================================================================
// Composer decoupling types & control port (acyclic `state` <-> `features`)
// ============================================================================

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PickerTab {
    #[default]
    Emoji,
    Stickers,
    Favorites,
    Gifs,
}

impl PickerTab {
    pub fn matches(self, media: &MediaContent) -> bool {
        match self {
            Self::Emoji | Self::Favorites => false,
            Self::Stickers => media.media_type == MediaType::Sticker,
            Self::Gifs => media.media_type == MediaType::Video && media.is_animated,
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Emoji => "picker-tab-emoji",
            Self::Stickers => "picker-tab-stickers",
            Self::Favorites => "picker-tab-favorites",
            Self::Gifs => "picker-tab-gifs",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Emoji => crate::tr!(Emoji),
            Self::Stickers => crate::tr!(Stickers),
            Self::Favorites => crate::tr!(StickerFavorites),
            Self::Gifs => crate::tr!(Gifs),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickerRequest {
    pub source: Option<String>,
    pub message_id: String,
    pub target: String,
    pub generation: u64,
}

#[derive(Clone)]
pub struct PickerItem {
    pub request: PickerRequest,
    pub preview: Option<RetainedImage>,
    pub decode_as_sticker: bool,
    pub description: String,
}

/// The message being replied to, while it is being composed.
#[derive(Clone, Debug)]
pub struct ReplyDraft {
    pub message_id: String,
    pub sender: String,
    pub sender_name: String,
    /// A display role, never a translated name stored in the outgoing quote.
    pub sender_is_self: bool,
    pub preview: String,
    pub kind: Option<oxidezap_core::QuotedKind>,
}

impl ReplyDraft {
    pub fn sender_label(&self, language: crate::i18n::Language) -> &str {
        if self.sender_is_self {
            language.text(crate::i18n::TextKey::You)
        } else {
            &self.sender_name
        }
    }
}

impl From<ReplyDraft> for oxidezap_core::QuotedMessage {
    fn from(draft: ReplyDraft) -> Self {
        Self {
            remote_jid: None,
            message_id: draft.message_id,
            sender: draft.sender,
            sender_name: draft.sender_name,
            preview: draft.preview,
            kind: draft.kind,
        }
    }
}

/// Events emitted by the isolated composer view to communicate with `WhatsAppApp`.
#[derive(Clone, Debug)]
pub enum InputAreaEvent {
    SendMessage(String),
    LoadPickerMedia(PickerTab),
    SendPickerMedia(PickerRequest),
    AttachFiles(crate::platform::picker::AttachmentCategory),
    PasteMedia,
    StartRecording,
    StopRecording,
    StartedTyping,
    StoppedTyping,
    CancelRecording,
    CancelReply,
    CancelEdit,
}

/// Weak handle to an isolated composer view, avoiding strong retention across async tasks.
pub trait WeakComposerControl: 'static {
    fn upgrade(&self) -> Option<Rc<dyn ComposerControl>>;
}

/// Acyclic control handle to the isolated composer view (`features::composer::InputAreaView`).
pub trait ComposerControl: 'static {
    fn as_any_view(&self) -> AnyView;
    fn downgrade(&self) -> Box<dyn WeakComposerControl>;
    fn focus_handle(&self, cx: &App) -> FocusHandle;
    fn reset_typing(&self, cx: &mut App);
    fn swap_text(&self, new_text: &str, window: &mut Window, cx: &mut App) -> String;
    fn set_edit_state(&self, editing: bool, pending: bool, cx: &mut App);
    fn set_reply(&self, reply: Option<ReplyDraft>, cx: &mut App);
    fn set_recording(&self, is_recording: bool, cx: &mut App);
    fn set_level(&self, level: f32, cx: &mut App);
    fn set_picker_items(&self, tab: PickerTab, items: Vec<PickerItem>, cx: &mut App);
    fn set_picker_status(&self, tab: PickerTab, status: Option<String>, cx: &mut App);
    fn has_picker_item(&self, request: &PickerRequest, cx: &App) -> bool;
    fn drop_picker_item(&self, request: &PickerRequest, cx: &mut App);
    fn set_picker_preview(&self, request: &PickerRequest, preview: RetainedImage, cx: &mut App);
}

/// Factory creating and subscribing an isolated composer view for `WhatsAppApp`.
pub type ComposerFactory =
    Rc<dyn Fn(&mut Window, &mut Context<WhatsAppApp>) -> Rc<dyn ComposerControl>>;

#[derive(Clone)]
struct GlobalComposerFactory(ComposerFactory);

impl gpui::Global for GlobalComposerFactory {}

// ============================================================================
// Actions & Key Contexts
// ============================================================================

actions!(chat_list, [SelectUp, SelectDown, ToggleSelectedCommunity]);
actions!(
    oxidezap,
    [
        FocusSearch,
        ToggleConversationSearch,
        PageChatHistoryUp,
        PageChatHistoryDown,
        OpenSettings,
        CloseOverlay,
        ToggleMute,
        ReturnToCall,
        ViewerPrev,
        ViewerNext,
    ]
);
actions!(calls, [AcceptCall, DeclineCall]);
actions!(app, [Quit]);
actions!(mobile_nav, [NavigateBack]);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct ReplyToMessage {
    pub id: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct ForwardMessage {
    pub id: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct SelectMessage {
    pub id: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct CopyMessage {
    pub text: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct OpenMessageLink {
    pub url: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct RetryMessage {
    pub id: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct ReactToMessage {
    pub id: gpui::SharedString,
    pub emoji: gpui::SharedString,
}

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = message, no_json)]
pub struct DeleteSentMessage {
    pub jid: gpui::SharedString,
    pub id: gpui::SharedString,
    pub for_everyone: bool,
}

/// Key context for chat list keyboard navigation.
pub const CHAT_LIST_CONTEXT: &str = "ChatList";

/// Key context for the call card.
pub const CALL_CONTEXT: &str = "Call";

/// Key context for the fullscreen viewer.
pub const VIEWER_CONTEXT: &str = "MediaViewer";

/// Maximum number of video players to keep cached.
const MAX_VIDEO_PLAYERS: usize = 10;

/// How many bytes of decoded images to keep cached.
const DECODED_IMAGE_BUDGET: usize = oxidezap_core::DECODED_IMAGE_BUDGET_BYTES as usize;

/// The fewest decoded images the byte budget may leave in the cache.
const MIN_DECODED_IMAGES: usize = 16;

/// How many decoded images to keep cached, whatever they weigh.
const MAX_DECODED_IMAGES: usize = 50;

const _: () = assert!(MIN_DECODED_IMAGES < MAX_DECODED_IMAGES);

/// How many conversations keep their built timeline.
const MAX_CACHED_TIMELINES: usize = 8;

/// Download timeout in seconds (for audio/video downloads).
pub(crate) const DOWNLOAD_TIMEOUT_SECS: u64 = 60;

async fn download_with_timeout(
    download_rx: tokio::sync::oneshot::Receiver<Result<std::sync::Arc<Vec<u8>>, Failure>>,
) -> Result<std::sync::Arc<Vec<u8>>, Failure> {
    let download = async {
        download_rx
            .await
            .unwrap_or_else(|_| Err(Failure::worth_retrying("the download was cancelled")))
    };

    crate::platform::with_timeout(
        download,
        std::time::Duration::from_secs(DOWNLOAD_TIMEOUT_SECS),
    )
    .await
    .ok_or_else(|| Failure::worth_retrying("the download timed out"))?
}

fn default_media_name(message_id: &str, mime_type: &str) -> String {
    let extension = match mime_type.split(';').next().unwrap_or("").trim() {
        "image/jpeg" => "jpg",
        "image/png" => "png",
        "image/webp" => "webp",
        "image/gif" => "gif",
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => "bin",
    };
    let suffix: String = message_id
        .chars()
        .rev()
        .take(8)
        .collect::<Vec<_>>()
        .iter()
        .rev()
        .collect();
    format!("oxidezap-{suffix}.{extension}")
}

#[derive(Clone, Debug, Default)]
enum ActiveMedia {
    #[default]
    None,
    Audio {
        message_id: String,
    },
    Video {
        message_id: String,
    },
}

impl ActiveMedia {
    fn is_audio(&self) -> bool {
        matches!(self, Self::Audio { .. })
    }

    fn message_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Audio { message_id } | Self::Video { message_id } => Some(message_id),
        }
    }

    fn is_playing(&self, id: &str) -> bool {
        self.message_id() == Some(id)
    }
}

/// Initialize chat list, composer, viewer, and call popup key bindings.
pub fn init_app_bindings(cx: &mut gpui::App) {
    // Only the composer textarea treats Control+Enter as a newline.
    cx.bind_keys([KeyBinding::new(
        "ctrl-enter",
        gpui_component::input::Enter {
            secondary: false,
            shift: true,
        },
        Some("MessageComposer > Input"),
    )]);

    fn window_binding<A: gpui::Action>(
        keys: &'static str,
        action: A,
        cx: &gpui::App,
    ) -> KeyBinding {
        KeyBinding::load(keys, Box::new(action), None, false, None, cx)
            .expect("valid application shortcut")
    }
    let bindings = [
        KeyBinding::new("up", SelectUp, Some(CHAT_LIST_CONTEXT)),
        KeyBinding::new("down", SelectDown, Some(CHAT_LIST_CONTEXT)),
        KeyBinding::new("space", ToggleSelectedCommunity, Some("ChatList && !Input")),
        window_binding("secondary-k", FocusSearch, cx),
        window_binding(
            crate::platform::keyboard::conversation_search_key(),
            ToggleConversationSearch,
            cx,
        ),
        KeyBinding::new(
            crate::platform::keyboard::chat_history_page_keys().0,
            PageChatHistoryUp,
            None,
        ),
        KeyBinding::new(
            crate::platform::keyboard::chat_history_page_keys().1,
            PageChatHistoryDown,
            None,
        ),
        window_binding("secondary-,", OpenSettings, cx),
        KeyBinding::new("enter", AcceptCall, Some(CALL_CONTEXT)),
        KeyBinding::new("escape", DeclineCall, Some(CALL_CONTEXT)),
        window_binding("secondary-shift-m", ToggleMute, cx),
        window_binding("secondary-shift-c", ReturnToCall, cx),
        KeyBinding::new("left", ViewerPrev, Some(VIEWER_CONTEXT)),
        KeyBinding::new("right", ViewerNext, Some(VIEWER_CONTEXT)),
        KeyBinding::new("escape", CloseOverlay, None),
    ];
    cx.bind_keys(bindings);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatOpen {
    ToCompose,
    ToPreview,
    Restore,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OfflineRecovery {
    Reconnect,
    PairAgain,
}

#[derive(Default)]
enum AudioHolder {
    #[default]
    None,
    Note {
        message_id: String,
        source: Arc<Vec<u8>>,
    },
    VideoTrack {
        message_id: String,
    },
}

impl AudioHolder {
    fn message_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Note { message_id, .. } | Self::VideoTrack { message_id } => Some(message_id),
        }
    }

    fn note_source(&self, message_id: &str) -> Option<Arc<Vec<u8>>> {
        match self {
            Self::Note {
                message_id: id,
                source,
            } if id == message_id => Some(Arc::clone(source)),
            _ => None,
        }
    }
}

struct RecordingTarget {
    jid: String,
    reply: Option<ReplyDraft>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum KeyboardOwner {
    Composer,
    ChatList,
    Root,
    RingingCall(String),
    MessageEdit,
    MessageDelete,
    PastePreview,
    ForwardPicker,
    ForwardSelection,
    Viewer,
    Screen,
}

/// Which keyboard surfaces a frame drew.
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct KeyboardSurfaces {
    pub chat_list: bool,
    pub composer: bool,
    pub viewer: bool,
    pub paste_preview: bool,
    pub forward_picker: bool,
    pub forward_selection: bool,
    pub message_edit: bool,
    pub message_delete: bool,
    pub call_card: bool,
}

/// Files waiting in the send-confirmation modal.
pub struct PendingPastePreview {
    pub jid: String,
    pub reply: Option<ReplyDraft>,
    pub files: Vec<PreviewFile>,
    pub caption: Option<Entity<InputState>>,
    pub list_scroll: gpui::ScrollHandle,
    pub chat_was_visible: bool,
}

#[derive(Clone, Copy, PartialEq)]
struct MeasuredAgainst {
    language: crate::i18n::Language,
    rem: f32,
    width: f32,
}

struct TimelineAnchor {
    jid: String,
    measured: MeasuredAgainst,
    rows: MessageListCache,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TimelineSync {
    Spliced {
        at: usize,
        removed: usize,
        added: usize,
    },
    Remeasure,
    Reset,
    Nothing,
}

fn timeline_sync(
    previous: Option<&TimelineAnchor>,
    jid: &str,
    rows: &MessageListCache,
    measured: MeasuredAgainst,
) -> TimelineSync {
    let Some(anchor) = previous.filter(|anchor| anchor.jid == jid) else {
        return TimelineSync::Reset;
    };
    let moved = anchor.measured != measured;

    if anchor.rows.build == rows.build {
        return if moved {
            TimelineSync::Remeasure
        } else {
            TimelineSync::Nothing
        };
    }

    let at = anchor.rows.common_prefix(rows);
    let kept = anchor.rows.common_suffix(rows, at);
    let removed = anchor.rows.items.len() - at - kept;
    let added = rows.items.len() - at - kept;

    if removed + added > 0 {
        return TimelineSync::Spliced { at, removed, added };
    }
    TimelineSync::Remeasure
}

/// Main application state and controllers.
pub struct WhatsAppApp {
    /// Cached screen body view populated by `features::root::WhatsAppApp::render`.
    pub body: Option<AnyView>,
    app_state: AppState,
    chats: Vec<Arc<Chat>>,
    selected_chat: Option<String>,
    client: Option<Session>,
    account_selection: recovery::AccountSelection,
    control: Option<Session>,
    incoming_file_epoch: u64,
    incoming_file_reading: bool,
    paste_preview: Option<PendingPastePreview>,
    chat_list_scroll: VirtualListScrollHandle,
    status_list_scroll: gpui::ScrollHandle,
    chat_list_focus: FocusHandle,
    call_focus: FocusHandle,
    paste_preview_focus: FocusHandle,
    message_delete_focus: FocusHandle,
    root_focus: FocusHandle,
    keyboard_owner: Option<KeyboardOwner>,
    window_focused: bool,
    window_activation: Option<gpui::Subscription>,
    notified_messages: IndexMap<(String, String, String), ()>,
    notification_window: Option<gpui::AnyWindowHandle>,
    account_window: Option<gpui::AnyWindowHandle>,
    modal_window: Option<gpui::AnyWindowHandle>,
    pending_notification_tags: VecDeque<String>,
    pending_open_chat: Option<open_chat::PendingOpenChat>,
    chat_list_hydrated: bool,
    latest_notification_tag: Option<String>,
    #[allow(dead_code)]
    notification_retry_task: Option<Task<()>>,
    notification_retry_backoff: std::time::Duration,
    keyboard_intent: ChatOpen,
    keyboard_surfaces: KeyboardSurfaces,
    playback_epoch: usize,
    audio_preparation: Option<media_ctl::PendingAudioPreparation>,
    status_tick_at: Option<chrono::DateTime<chrono::Utc>>,
    visible_chat: Option<String>,
    retained_chat: Option<String>,
    departed_chats: HashSet<String>,
    archived_scan: HashSet<String>,
    owed_reads: HashSet<String>,
    attempted_poll_votes: HashMap<(String, String), u32>,
    pages: Entity<paging::Pages>,
    watched_status: HashSet<String>,
    viewer: Entity<viewer::Viewer>,
    search: Entity<search::Search>,
    message_list: ListState,
    timeline_anchor: Option<TimelineAnchor>,
    input_area: Option<Rc<dyn ComposerControl>>,
    composer_factory: Option<ComposerFactory>,
    file_drop_listener: Option<crate::platform::drop::Listener>,
    composing_chat: Option<String>,
    drafts: HashMap<String, String>,
    #[allow(dead_code)]
    event_task: Option<Task<()>>,
    #[allow(dead_code)]
    reconnect_task: Option<Task<()>>,
    #[allow(dead_code)]
    control_event_task: Option<Task<()>>,
    recorder: Entity<recording::Recorder>,
    audio_player: AudioPlayer,
    playback_speed: f32,
    #[allow(dead_code)]
    playback_tick: Option<Task<()>>,
    audio: AudioHolder,
    active_media: ActiveMedia,
    pending_media_request: Option<String>,
    recovery: Entity<recovery::Recovering>,
    notices: Entity<notices::Notices>,
    downloads_in_flight: HashSet<String>,
    media_materialization: media_materialization::Materialization,
    channel_preview_attempts: HashMap<(String, String), bool>,
    image_downloads_in_flight: HashSet<String>,
    saved_documents: HashMap<media_ctl::DocumentScope, std::path::PathBuf>,
    document_downloads_in_flight: HashSet<media_ctl::DocumentScope>,
    document_state_generation: u64,
    calls: Entity<calls_ctl::Calls>,
    name_cache: HashMap<String, String>,
    group_rosters: HashMap<String, oxidezap_core::GroupRoster>,
    rosters_in_flight: HashSet<String>,
    pending_notices: HashMap<String, Vec<(String, chrono::DateTime<chrono::Utc>, SystemNotice)>>,
    video_players: HashMap<String, VideoPlayer>,
    #[allow(dead_code)]
    video_update_task: Option<Task<()>>,
    decoded_images: RefCell<IndexMap<String, (Cached, RetainedImage)>>,
    sticker_validation: RefCell<IndexMap<String, StickerValidation>>,
    message_list_cache: RefCell<HashMap<String, MessageListCache>>,
    chat_list_cache: RefCell<Option<ChatListCache>>,
    chat_cache_version: std::cell::Cell<u64>,
    mobile_panel: MobilePanel,
    chat_filter: ChatFilter,
    collapsed_communities: HashSet<String>,
    reply_to: Option<ReplyDraft>,
    edit_draft: Option<editing::EditDraft>,
    edit_revision: u64,
    edit_generation: u64,
    pending_edits: HashSet<(String, String)>,
    reaction_picker_for: Option<String>,
    delete_confirmation: Option<message_actions::DeleteConfirmation>,
    pending_message_actions: HashSet<(String, String)>,
    presence: PresenceRegistry,
    account_name: Option<String>,
    account_jid: Option<String>,
    account_lid: Option<String>,
    plugins: Entity<plugins_ctl::Plugins>,
    settings: Entity<settings::Settings>,
    destination: Destination,
    channel_info_open: bool,
    new_community_open: bool,
    destination_selections: HashMap<&'static str, Option<String>>,
    status_pane: StatusPane,
    status_reply: Option<status::StatusReply>,
    status_post: Option<status::StatusPost>,
    status_muted: HashSet<String>,
    forward_selection: Option<std::collections::BTreeSet<String>>,
    forward_selection_source: Option<String>,
    forward_selection_focus: FocusHandle,
    forward_pick: Option<forward::ForwardPick>,
    status_feed_cache: RefCell<Option<(usize, oxidezap_core::StatusFeed)>>,
    status_tick: Option<Task<()>>,
    heartbeat: Option<Task<()>>,
    avatar_manager: crate::session::avatar::AvatarManager,
    last_avatar_window_fingerprint: Option<u64>,
    destination_transition: RefCell<TransitionTracker<Destination>>,
    panel_transition: RefCell<TransitionTracker<MobilePanel>>,
    chat_transition: RefCell<TransitionTracker<Option<String>>>,
    settings_transition: RefCell<TransitionTracker<bool>>,
    media_reveal: RefCell<MediaRevealTracker>,
}

struct IncomingMessageMetadata {
    allowed: bool,
    muted_until_ms: Option<i64>,
    title: Option<String>,
    archived: Option<bool>,
    chat_name: Option<String>,
}

const NOTIFICATION_PAGE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_millis(150);
const MAX_NOTIFICATION_PAGE_RETRY_DELAY: std::time::Duration = std::time::Duration::from_secs(30);

fn next_notification_retry_delay(current: std::time::Duration) -> std::time::Duration {
    current
        .checked_mul(2)
        .unwrap_or(MAX_NOTIFICATION_PAGE_RETRY_DELAY)
        .min(MAX_NOTIFICATION_PAGE_RETRY_DELAY)
}

fn enqueue_pending_notification(queue: &mut VecDeque<String>, tag: &str) {
    if let Some(index) = queue.iter().position(|queued| queued == tag) {
        queue.remove(index);
    }
    queue.push_back(tag.to_string());
}

fn remove_pending_notification(queue: &mut VecDeque<String>, tag: &str) -> bool {
    let Some(index) = queue.iter().position(|queued| queued == tag) else {
        return false;
    };
    queue.remove(index).is_some()
}

impl IncomingMessageMetadata {
    fn with_mute(mut self, until: Option<i64>) -> Self {
        self.muted_until_ms = until;
        self
    }

    fn new(
        allowed: bool,
        title: Option<String>,
        archived: Option<bool>,
        chat_name: Option<String>,
    ) -> Self {
        Self {
            allowed,
            muted_until_ms: None,
            title,
            archived,
            chat_name,
        }
    }
}

pub fn clear_window_message_selection(window: &mut Window, cx: &mut App) {
    gpui_base::TextSelection::clear(window, cx);
    forget_window_selection_registry(window.window_handle().window_id(), cx);
}

impl WhatsAppApp {
    /// Register a global composer factory so `ensure_input_area` works across
    /// windows and tests without introducing a `state -> features` dependency.
    pub fn register_composer_factory(cx: &mut App, factory: ComposerFactory) {
        cx.set_global(GlobalComposerFactory(factory));
    }

    pub fn set_composer_factory(&mut self, factory: ComposerFactory) {
        self.composer_factory = Some(factory);
    }

    #[allow(dead_code)]
    pub fn install_input_area(&mut self, composer: Rc<dyn ComposerControl>) {
        self.input_area = Some(composer);
    }

    pub fn media_cache(&self) -> Option<Arc<dyn crate::session::MediaCache>> {
        self.client.as_ref().map(Session::media_cache)
    }

    pub fn app_state(&self) -> &AppState {
        &self.app_state
    }

    pub fn pages_entity(&self) -> &Entity<paging::Pages> {
        &self.pages
    }

    pub fn viewer_entity(&self) -> &Entity<viewer::Viewer> {
        &self.viewer
    }

    pub fn search_entity(&self) -> &Entity<search::Search> {
        &self.search
    }

    pub fn recorder_entity(&self) -> &Entity<recording::Recorder> {
        &self.recorder
    }

    pub fn recovery_entity(&self) -> &Entity<recovery::Recovering> {
        &self.recovery
    }

    pub fn plugins_entity(&self) -> &Entity<plugins_ctl::Plugins> {
        &self.plugins
    }

    pub fn settings_entity(&self) -> &Entity<settings::Settings> {
        &self.settings
    }

    pub fn calls_entity(&self) -> &Entity<calls_ctl::Calls> {
        &self.calls
    }

    #[allow(dead_code)]
    pub fn notices_entity(&self) -> &Entity<notices::Notices> {
        &self.notices
    }

    pub fn root_focus(&self) -> &FocusHandle {
        &self.root_focus
    }

    pub fn paste_preview(&self) -> Option<&PendingPastePreview> {
        self.paste_preview.as_ref()
    }

    pub fn paste_preview_focus(&self) -> &FocusHandle {
        &self.paste_preview_focus
    }

    #[allow(dead_code)]
    pub fn edit_draft(&self) -> Option<&EditDraft> {
        self.edit_draft.as_ref()
    }

    #[allow(dead_code)]
    pub fn reply_to(&self) -> Option<&ReplyDraft> {
        self.reply_to.as_ref()
    }

    pub fn destination_transition(&self) -> (u64, i8) {
        self.destination_transition
            .borrow_mut()
            .advance_ordered(self.destination, self.destination.order())
    }

    pub fn panel_transition(&self) -> (u64, i8) {
        let panel = self.visible_panel();
        let order = if panel.is_chat_list() { 0 } else { 1 };
        self.panel_transition
            .borrow_mut()
            .advance_ordered(panel, order)
    }

    pub fn chat_transition(&self) -> (u64, i8) {
        self.chat_transition
            .borrow_mut()
            .advance(self.selected_destination_jid(), 1)
    }

    pub fn settings_transition(&self, cx: &App) -> (u64, i8) {
        self.settings_transition
            .borrow_mut()
            .advance(self.showing_settings(cx), 1)
    }

    /// Returns `true` if `key` has already settled, or marks it as revealed and
    /// returns `false` on its first presentation across virtual-list remounts.
    pub fn media_reveal_settled(&self, key: &str) -> bool {
        !self.media_reveal.borrow_mut().mark_revealed(key)
    }

    #[cfg(test)]
    pub(crate) fn push_test_event(&mut self, event: UiEvent, cx: &mut Context<Self>) {
        self.handle_event(event, cx);
    }

    #[cfg(test)]
    pub(crate) fn set_test_refused(&mut self, reason: impl Into<String>, cx: &mut Context<Self>) {
        self.app_state = AppState::Refused {
            reason: reason.into(),
        };
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_test_fault(&mut self, fault: crate::session::Fault, cx: &mut Context<Self>) {
        self.connection_ended(fault, cx);
    }

    #[cfg(test)]
    pub(crate) fn install_test_chats(&mut self, chats: Vec<Chat>, cx: &mut Context<Self>) {
        self.install_chats(chats, &HashSet::new(), cx);
    }

    #[cfg(test)]
    pub(crate) fn adopt_test_calls(&mut self, calls: CallState, cx: &mut Context<Self>) {
        self.adopt_calls(calls, cx);
    }

    #[cfg(test)]
    pub(crate) fn adopt_test_plugins(
        &mut self,
        surfaces: Vec<oxidezap_core::PluginSurface>,
        cx: &mut Context<Self>,
    ) {
        self.adopt_plugins(surfaces, cx);
    }

    #[cfg(test)]
    pub(crate) fn draw_test_call_frame(
        &mut self,
        frame: crate::video::CallFrame,
        cx: &mut Context<Self>,
    ) {
        self.calls
            .update(cx, |calls, cx| calls.draw_frame(frame, cx));
    }

    #[allow(dead_code)]
    pub fn media_reveal_tracker(&self) -> &RefCell<MediaRevealTracker> {
        &self.media_reveal
    }

    pub fn prepare_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search
            .update(cx, |search, cx| search.refresh_language(window, cx));
        self.reconcile_media_owner(cx);
        self.observe_window_activation(window, cx);
    }

    pub fn note_root_surfaces(
        &mut self,
        call_card: bool,
        paste_preview: bool,
        message_delete: bool,
    ) {
        self.keyboard_surfaces.call_card = call_card;
        self.keyboard_surfaces.paste_preview = paste_preview;
        self.keyboard_surfaces.message_delete = message_delete;
    }

    pub fn demand_avatars_for_visible_range(
        &mut self,
        rows: &[ChatRow],
        visible_range: std::ops::Range<usize>,
        _cx: &mut App,
    ) {
        if rows.is_empty() {
            return;
        }
        let start = visible_range.start.saturating_sub(10);
        let end = (visible_range.end + 10).min(rows.len());
        if start >= end || start >= rows.len() {
            return;
        }

        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        self.avatar_manager.demand_epoch().hash(&mut hasher);
        visible_range.hash(&mut hasher);
        for row in &rows[start..end] {
            row.jid.hash(&mut hasher);
            row.avatar_key.hash(&mut hasher);
        }
        let fingerprint = hasher.finish();
        if self.last_avatar_window_fingerprint == Some(fingerprint) {
            return;
        }
        self.last_avatar_window_fingerprint = Some(fingerprint);

        let vis_start = visible_range.start.min(rows.len());
        let vis_end = visible_range.end.min(rows.len());
        let to_demand = |row: &ChatRow| {
            let picture_id = self
                .find_chat(&row.jid)
                .and_then(|c| c.avatar_picture_id.clone());
            crate::session::avatar::ChatDemand {
                jid: row.jid.clone(),
                picture_id,
                cache_key: row.avatar_key.clone(),
            }
        };
        let visible_demands: Vec<crate::session::avatar::ChatDemand> =
            rows[vis_start..vis_end].iter().map(&to_demand).collect();

        let mut overscan_demands = Vec::new();
        if start < vis_start {
            overscan_demands.extend(rows[start..vis_start].iter().map(&to_demand));
        }
        if vis_end < end {
            overscan_demands.extend(rows[vis_end..end].iter().map(&to_demand));
        }

        self.avatar_manager
            .demand_chats_windowed(&visible_demands, &overscan_demands);
        if let Some(session) = &self.client {
            self.avatar_manager.flush_demands(session);
        }
    }

    pub fn demand_avatar_for_chat(&mut self, chat: &Chat) {
        self.avatar_manager
            .demand_chat(&crate::session::avatar::ChatDemand {
                jid: chat.jid.clone(),
                picture_id: chat.avatar_picture_id.clone(),
                cache_key: chat.avatar_cache_key.clone(),
            });
        if let Some(session) = &self.client {
            self.avatar_manager.flush_demands(session);
        }
    }

    fn spawn_control_reader(mut ui_rx: crate::session::Events, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            while let Some(event) = ui_rx.recv().await {
                if let FromDaemon::AccountRetired { account, successor } = event
                    && entity
                        .update(cx, |app, cx| app.account_retired(account, successor, cx))
                        .is_err()
                {
                    break;
                }
            }
        })
    }

    fn control(&self) -> Option<&Session> {
        self.control.as_ref()
    }

    fn spawn_event_task(mut ui_rx: crate::session::Events, cx: &mut Context<Self>) -> Task<()> {
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            while let Some(message) = ui_rx.recv().await {
                let result = match message {
                    FromDaemon::AccountRetired { account, successor } => {
                        entity.update(cx, |app, cx| app.account_retired(account, successor, cx))
                    }
                    FromDaemon::AccountUnavailable { account, available } => entity
                        .update(cx, |app, cx| {
                            app.account_unavailable(account, &available, cx)
                        }),
                    FromDaemon::Session(event) => entity.update(cx, |app, cx| {
                        let bearing = matches!(
                            &*event,
                            UiEvent::MessageReceived { .. } | UiEvent::HistoryLoaded { .. }
                        );
                        let hydration = matches!(&*event, UiEvent::HistoryLoaded { .. });
                        app.handle_event(*event, cx);
                        if hydration {
                            app.reset_notification_retry_backoff();
                        }
                        app.retry_pending_notification(cx);
                        app.retry_pending_open_chat(cx);
                        if bearing {
                            app.sweep_retained_media(cx);
                        }
                    }),
                    FromDaemon::Calls(calls) => entity.update(cx, |app, cx| {
                        app.adopt_calls(*calls, cx);
                    }),
                    FromDaemon::Plugins(plugins) => entity.update(cx, |app, cx| {
                        app.adopt_plugins(plugins, cx);
                    }),
                    FromDaemon::Account(account) => entity.update(cx, |app, cx| {
                        let jid = account.as_ref().and_then(|a| a.jid.clone());
                        let lid = account.as_ref().and_then(|a| a.lid.clone());
                        if (app.account_jid != jid || app.account_lid != lid)
                            && let Some(window) = app.modal_window
                        {
                            let _ = window.update(cx, |_, window, cx| {
                                clear_window_message_selection(window, cx);
                            });
                        }
                        app.account_name = account.as_ref().and_then(|a| a.name.clone());
                        app.account_jid = jid;
                        app.account_lid = lid;
                        cx.notify();
                    }),
                    FromDaemon::Avatar { jid, key } => entity.update(cx, |app, cx| {
                        app.last_avatar_window_fingerprint = None;
                        app.avatar_manager.on_avatar_ready(&jid, &key);
                        if let Some(chat) = app.find_chat_mut(&jid) {
                            chat.ready_avatar(key);
                            app.invalidate_chat_cache();
                            cx.notify();
                        }
                    }),
                    FromDaemon::AvatarLoaded => entity.update(cx, |_app, cx| cx.notify()),
                    FromDaemon::AvatarFailed { jid, retryable } => entity.update(cx, |app, _cx| {
                        app.last_avatar_window_fingerprint = None;
                        app.avatar_manager.on_avatar_failed(&jid, retryable);
                    }),
                    FromDaemon::Messages {
                        jid,
                        messages,
                        next,
                    } => entity.update(cx, |app, cx| {
                        app.apply_message_page(jid, messages, next, cx);
                    }),
                    FromDaemon::Chats {
                        chats,
                        next,
                        archived,
                    } => entity.update(cx, |app, cx| {
                        app.apply_chat_page(chats, next, archived, cx);
                        app.reset_notification_retry_backoff();
                        app.retry_pending_notification(cx);
                    }),
                    FromDaemon::Members(roster) => entity.update(cx, |app, cx| {
                        app.rosters_in_flight.remove(&roster.jid);
                        app.group_rosters.insert(roster.jid.clone(), roster);
                        cx.notify();
                    }),
                    FromDaemon::MembersLost { jid } => entity.update(cx, |app, _cx| {
                        app.rosters_in_flight.remove(&jid);
                    }),
                    FromDaemon::CallFrames => entity.update(cx, |app, cx| {
                        app.draw_waiting_call_frames(cx);
                    }),
                    FromDaemon::PageLost { jid, archived } => entity.update(cx, |app, cx| {
                        let chat_list_page = jid.is_none();
                        app.page_lost(jid, archived, cx);
                        if chat_list_page {
                            app.retry_pending_notification_after_page_loss(cx);
                        }
                    }),
                    FromDaemon::StatusViewLost(message_ids) => entity.update(cx, |app, cx| {
                        app.forget_status_views(&message_ids, cx);
                    }),
                    FromDaemon::Ended(fault) => entity.update(cx, |app, cx| {
                        app.connection_ended(fault, cx);
                    }),
                    FromDaemon::OpenChat { phone, text } => entity.update(cx, |app, cx| {
                        app.queue_open_chat(oxidezap_core::SendIntent { phone, text });
                        if let Some(window) = app.modal_window {
                            let _ = window.update(cx, |_, window, _| {
                                window.activate_window();
                            });
                        }
                        app.retry_pending_open_chat(cx);
                    }),
                    FromDaemon::ShowWindow => {
                        cx.update(|cx| {
                            for window in cx.windows() {
                                if window
                                    .update(cx, |_, window, _| window.activate_window())
                                    .is_err()
                                {
                                    log::debug!("a window went away while being raised");
                                }
                            }
                        });
                        Ok(())
                    }
                    FromDaemon::HideWindow => {
                        cx.update(crate::platform::leave);
                        Ok(())
                    }
                };
                if result.is_err() {
                    break;
                }
            }
        })
    }

    pub fn new(cx: &mut Context<Self>) -> Self {
        let account_selection = recovery::AccountSelection::load();
        crate::session::avatar::set_active_account(Some(account_selection.active));
        let composer_factory = cx
            .try_global::<GlobalComposerFactory>()
            .map(|global| Rc::clone(&global.0));
        Self {
            body: None,
            app_state: AppState::Loading,
            chats: Vec::new(),
            selected_chat: None,
            client: None,
            account_selection,
            control: None,
            incoming_file_epoch: 0,
            incoming_file_reading: false,
            paste_preview: None,
            chat_list_scroll: VirtualListScrollHandle::new(),
            status_list_scroll: gpui::ScrollHandle::new(),
            chat_list_focus: cx.focus_handle(),
            call_focus: cx.focus_handle(),
            paste_preview_focus: cx.focus_handle(),
            message_delete_focus: cx.focus_handle(),
            root_focus: cx.focus_handle(),
            keyboard_owner: None,
            window_focused: false,
            window_activation: None,
            notified_messages: IndexMap::new(),
            notification_window: None,
            account_window: None,
            modal_window: None,
            pending_notification_tags: VecDeque::new(),
            pending_open_chat: None,
            chat_list_hydrated: false,
            latest_notification_tag: None,
            notification_retry_task: None,
            notification_retry_backoff: NOTIFICATION_PAGE_RETRY_DELAY,
            keyboard_intent: ChatOpen::ToPreview,
            keyboard_surfaces: KeyboardSurfaces::default(),
            playback_epoch: 0,
            audio_preparation: None,
            status_tick_at: None,
            visible_chat: None,
            retained_chat: None,
            departed_chats: HashSet::new(),
            archived_scan: HashSet::new(),
            owed_reads: HashSet::new(),
            attempted_poll_votes: HashMap::new(),
            pages: cx.new(|_| paging::Pages::new()),
            watched_status: HashSet::new(),
            viewer: cx.new(viewer::Viewer::new),
            search: cx.new(|_| search::Search::new()),
            message_list: new_timeline_state(0, cx.product().metrics),
            timeline_anchor: None,
            input_area: None,
            composer_factory,
            file_drop_listener: None,
            composing_chat: None,
            drafts: HashMap::new(),
            event_task: None,
            reconnect_task: None,
            control_event_task: None,
            recorder: cx.new(|_| recording::Recorder::new()),
            audio_player: AudioPlayer::new(),
            playback_speed: 1.0,
            playback_tick: None,
            audio: AudioHolder::None,
            active_media: ActiveMedia::None,
            pending_media_request: None,
            recovery: cx.new(|_| recovery::Recovering::new()),
            notices: cx.new(|_| notices::Notices::new()),
            downloads_in_flight: HashSet::new(),
            media_materialization: media_materialization::Materialization::default(),
            channel_preview_attempts: HashMap::new(),
            image_downloads_in_flight: HashSet::new(),
            saved_documents: HashMap::new(),
            document_downloads_in_flight: HashSet::new(),
            document_state_generation: 0,
            calls: cx.new(|_| calls_ctl::Calls::new()),
            name_cache: HashMap::new(),
            group_rosters: HashMap::new(),
            rosters_in_flight: HashSet::new(),
            pending_notices: HashMap::new(),
            video_players: HashMap::new(),
            video_update_task: None,
            decoded_images: RefCell::new(IndexMap::new()),
            sticker_validation: RefCell::new(IndexMap::new()),
            message_list_cache: RefCell::new(HashMap::new()),
            chat_list_cache: RefCell::new(None),
            chat_cache_version: std::cell::Cell::new(0),
            mobile_panel: MobilePanel::default(),
            chat_filter: ChatFilter::default(),
            collapsed_communities: HashSet::new(),
            reply_to: None,
            edit_draft: None,
            edit_revision: 0,
            edit_generation: 0,
            pending_edits: HashSet::new(),
            reaction_picker_for: None,
            delete_confirmation: None,
            pending_message_actions: HashSet::new(),
            presence: PresenceRegistry::new(),
            account_name: None,
            account_jid: None,
            account_lid: None,
            plugins: cx.new(|_| plugins_ctl::Plugins::new()),
            settings: cx.new(|_| settings::Settings::new()),
            destination: Destination::default(),
            channel_info_open: false,
            new_community_open: false,
            destination_selections: HashMap::new(),
            status_pane: StatusPane::default(),
            status_reply: None,
            status_post: None,
            status_muted: HashSet::new(),
            forward_selection: None,
            forward_selection_source: None,
            forward_selection_focus: cx.focus_handle(),
            forward_pick: None,
            status_feed_cache: RefCell::new(None),
            status_tick: None,
            heartbeat: None,
            avatar_manager: crate::session::avatar::AvatarManager::new(),
            last_avatar_window_fingerprint: None,
            destination_transition: RefCell::new(TransitionTracker::new()),
            panel_transition: RefCell::new(TransitionTracker::new()),
            chat_transition: RefCell::new(TransitionTracker::new()),
            settings_transition: RefCell::new(TransitionTracker::new()),
            media_reveal: RefCell::new(MediaRevealTracker::new()),
        }
    }

    pub fn start(&mut self, cx: &mut Context<Self>) {
        self.retry_connection(cx);
        self.pump_notification_activations(cx);
    }

    fn pump_notification_activations(&mut self, cx: &mut Context<Self>) {
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            loop {
                let tag = crate::platform::next_notification_activation().await;
                let alive = cx.update(|cx| {
                    let window = entity
                        .update(cx, |app, _| app.notification_window)
                        .unwrap_or(None);
                    let Some(window) = window else {
                        return false;
                    };
                    let _ = window.update(cx, |_, window, cx| {
                        window.activate_window();
                        let _ = entity.update(cx, |app, cx| {
                            app.open_system_notification(&tag, window, cx);
                        });
                    });
                    true
                });
                if !alive {
                    break;
                }
            }
        })
        .detach();
    }

    pub fn responsive_layout(&self, window: &Window, cx: &App) -> ResponsiveLayout {
        ResponsiveLayout::new(
            window.viewport_size(),
            self.visible_panel(),
            cx.product().metrics,
        )
    }

    fn visible_panel(&self) -> MobilePanel {
        match self.mobile_panel {
            MobilePanel::Chat if !self.has_something_to_show() => MobilePanel::ChatList,
            panel => panel,
        }
    }

    fn has_something_to_show(&self) -> bool {
        match self.destination {
            Destination::Chats
            | Destination::Channels
            | Destination::Communities
            | Destination::Archived => self.selected_destination_jid().is_some(),
            Destination::Status => self.status_pane.is_open() || self.status_post.is_some(),
            Destination::Calls | Destination::Media => true,
        }
    }

    pub fn all_chats(&self) -> &[Arc<Chat>] {
        &self.chats
    }

    pub fn is_community_expanded(&self, parent_jid: &str) -> bool {
        !self.collapsed_communities.contains(parent_jid)
    }

    pub fn is_new_community_open(&self) -> bool {
        self.new_community_open
    }

    pub fn open_new_community(&mut self, cx: &mut Context<Self>) {
        self.new_community_open = true;
        cx.notify();
    }

    pub fn close_new_community(&mut self, cx: &mut Context<Self>) {
        self.new_community_open = false;
        cx.notify();
    }

    pub fn has_archived_chats(&self) -> bool {
        self.chats
            .iter()
            .any(|chat| chat.archived && !chat.is_status && !chat.jid.ends_with("@newsletter"))
    }

    pub fn loaded_media_count(&self, kind: oxidezap_core::MediaType) -> usize {
        self.chats
            .iter()
            .flat_map(|chat| chat.messages.iter())
            .filter(|msg| msg.media.as_ref().is_some_and(|m| m.media_type == kind))
            .count()
    }

    pub fn loaded_photo_tiles(&self) -> Vec<(String, String, String, Option<String>)> {
        let mut tiles = Vec::new();
        for chat in &self.chats {
            for msg in chat.messages.iter().rev() {
                if msg
                    .media
                    .as_ref()
                    .is_some_and(|m| m.media_type == oxidezap_core::MediaType::Image)
                {
                    let caption = (!msg.content.trim().is_empty()).then(|| msg.content.clone());
                    tiles.push((chat.jid.clone(), chat.name.clone(), msg.id.clone(), caption));
                    if tiles.len() >= 120 {
                        return tiles;
                    }
                }
            }
        }
        tiles
    }

    pub fn navigate_back(&mut self, cx: &mut Context<Self>) {
        self.mobile_panel = MobilePanel::ChatList;
        self.cancel_hidden_media_autoplay();
        self.cancel_status_post(cx);
        self.leave_shown_status();
        self.status_pane.close();
        cx.notify();
    }

    fn navigate_to_chat(&mut self) {
        self.mobile_panel = MobilePanel::Chat;
    }

    pub fn get_chat_list_cache(&self, cx: &App) -> ChatListCache {
        let mut cache = self.chat_list_cache.borrow_mut();

        let version = self.chat_cache_version.get();
        if let Some(cached) = cache.as_ref()
            && cached.language == crate::i18n::Language::current()
            && cached.version == version
            && cached.chats_len == self.chats.len()
        {
            return cached.clone();
        }

        let query = self.search.read(cx).list_query();
        let filtered: Vec<&Chat> = self
            .conversations()
            .filter(|chat| {
                self.destination.matches(chat)
                    && (if self.destination == Destination::Chats {
                        self.chat_filter.matches(chat)
                    } else {
                        !chat.archived
                    })
            })
            .collect();

        let mut rows: Vec<ChatRow> = filtered
            .into_iter()
            .map(|chat| {
                ChatRow::new(
                    chat,
                    self.presence.typing(&chat.jid),
                    (self.selected_chat.as_deref() != Some(chat.jid.as_str()))
                        .then(|| self.drafts.get(&chat.jid).map(String::as_str))
                        .flatten(),
                    self.is_own_number(&chat.jid),
                )
            })
            .collect();
        let mut rows = if self.destination == Destination::Communities {
            chats::hierarchical_group_rows(&rows, query, &self.collapsed_communities)
        } else {
            let own_alias = Self::is_own_alias(query);
            rows.retain(|row| {
                contains_ignore_case(&row.name, query)
                    || contains_ignore_case(&row.jid, query)
                    || (own_alias && self.is_own_number(&row.jid))
            });
            if own_alias {
                rows.sort_by_key(|row| !self.is_own_number(&row.jid));
            }
            rows
        };
        chat_row::disambiguate_names(&mut rows);
        let rows: Arc<[ChatRow]> = rows.into();

        let new_cache = ChatListCache {
            version,
            language: crate::i18n::Language::current(),
            chats_len: self.chats.len(),
            rows,
        };

        *cache = Some(new_cache.clone());
        new_cache
    }

    pub(crate) fn is_own_alias(query: &str) -> bool {
        matches!(query.trim(), "me" | "you" | "myself")
    }

    pub fn unread_chat_count(&self) -> usize {
        self.unread_destination_count(Destination::Chats)
    }

    pub fn unread_destination_count(&self, destination: Destination) -> usize {
        self.conversations()
            .filter(|chat| destination.matches(chat) && ChatFilter::Unread.matches(chat))
            .count()
    }

    fn conversations(&self) -> impl Iterator<Item = &Chat> {
        self.chats
            .iter()
            .map(Arc::as_ref)
            .filter(|chat| !chat.is_status)
    }

    pub fn selected_destination_jid(&self) -> Option<String> {
        self.selected_chat
            .as_ref()
            .filter(|jid| {
                self.chat_named(jid)
                    .is_some_and(|chat| self.destination.matches(chat))
                    && self
                        .destination_selections
                        .get(self.destination.id())
                        .is_none_or(|selected| selected.as_ref() == Some(jid))
            })
            .cloned()
    }

    pub fn chat_filter(&self) -> ChatFilter {
        self.chat_filter
    }

    pub fn set_chat_filter(&mut self, filter: ChatFilter, cx: &mut Context<Self>) {
        if self.chat_filter == filter {
            return;
        }
        self.chat_filter = filter;
        self.invalidate_chat_cache();
        cx.notify();
    }

    pub fn toggle_selected_community(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let search_input = self.search.read(cx).list_input().cloned();
        if search_input.is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window)) {
            return;
        }
        let jid = {
            let cache = self.chat_list_cache.borrow();
            let Some(cache) = cache.as_ref() else {
                return;
            };
            let Some(selected) = self.chat_list_selection_jid(cache) else {
                return;
            };
            let Some(jid) = chats::selected_community_toggle(&cache.rows, &selected) else {
                return;
            };
            jid
        };
        self.toggle_community(&jid, cx);
    }

    pub fn toggle_community(&mut self, jid: &str, cx: &mut Context<Self>) {
        if !self.collapsed_communities.remove(jid) {
            self.collapsed_communities.insert(jid.to_string());
        }
        self.invalidate_chat_cache();
        cx.notify();
    }

    pub fn is_searching(&self, cx: &App) -> bool {
        self.search.read(cx).narrowing_the_list()
    }

    pub fn account_summary(&self) -> Option<AccountSummary> {
        if !self.is_linked() {
            return None;
        }
        let connected = matches!(self.app_state, AppState::Connected);
        Some(AccountSummary {
            name: self
                .account_name
                .clone()
                .or_else(|| self.account_jid.clone())
                .unwrap_or_else(|| crate::tr!(ThisDevice).to_string()),
            status: match self.app_state {
                AppState::Connected => crate::tr!(LinkedSynced).to_string(),
                AppState::Offline | AppState::OfflineLoggedOut { .. } => {
                    crate::tr!(LocalOffline).to_string()
                }
                _ => crate::tr!(LinkedReconnecting).to_string(),
            },
            is_healthy: connected,
        })
    }

    pub fn account_jid(&self) -> Option<&str> {
        self.account_jid.as_deref()
    }

    pub fn is_own_number(&self, jid: &str) -> bool {
        let Ok(other) = jid.parse::<Jid>() else {
            return false;
        };
        [self.account_jid.as_deref(), self.account_lid.as_deref()]
            .into_iter()
            .flatten()
            .filter_map(|own| own.parse::<Jid>().ok())
            .any(|own| own.user_base() == other.user_base())
    }

    fn is_linked(&self) -> bool {
        !matches!(
            self.app_state,
            AppState::WaitingForPairing { .. } | AppState::LoggedOut { .. }
        )
    }

    fn invalidate_chat_cache(&self) {
        self.chat_cache_version
            .set(self.chat_cache_version.get().wrapping_add(1));
        *self.chat_list_cache.borrow_mut() = None;
        *self.status_feed_cache.borrow_mut() = None;
    }

    pub fn get_message_list_cache(
        &mut self,
        chat_jid: &str,
        typing: Option<TypingSummary>,
        layout: ResponsiveLayout,
        cx: &mut App,
    ) -> MessageListCache {
        let rows = {
            let Some(chat) = self.find_chat(chat_jid) else {
                return MessageListCache::new(&[], false, typing);
            };
            let (messages, is_group) = (chat.messages.as_slice(), chat.is_group);
            let cached = {
                let cache = self.message_list_cache.borrow();
                cache
                    .get(chat_jid)
                    .filter(|cached| cached.is_valid_for(messages.len(), is_group, typing.as_ref()))
                    .cloned()
            };
            cached.unwrap_or_else(|| {
                let built = MessageListCache::new(messages, is_group, typing);
                let mut cache = self.message_list_cache.borrow_mut();
                cache.insert(chat_jid.to_string(), built.clone());
                evict_stale_timelines(&mut cache, chat_jid);
                built
            })
        };

        if timeline_may_page(
            self.visible_chat.as_deref(),
            self.timeline_anchor
                .as_ref()
                .map(|anchor| anchor.jid.as_str()),
            chat_jid,
        ) && self.timeline_nearing_start()
        {
            self.want_older_messages(chat_jid, cx);
        }

        self.sync_timeline(
            chat_jid,
            &rows,
            MeasuredAgainst {
                language: crate::i18n::Language::current(),
                rem: layout.metrics().rem_size(),
                width: layout.message_list_width(),
            },
        );
        rows
    }

    fn timeline_nearing_start(&self) -> bool {
        paging::timeline_nearing_start(
            self.message_list.logical_scroll_top().item_ix,
            self.message_list.item_count(),
            self.message_list.max_offset_for_scrollbar().y > Pixels::ZERO,
        )
    }

    fn sync_timeline(
        &mut self,
        chat_jid: &str,
        rows: &MessageListCache,
        measured: MeasuredAgainst,
    ) {
        let count = rows.items.len();
        let previous = self.timeline_anchor.take();

        match timeline_sync(previous.as_ref(), chat_jid, rows, measured) {
            TimelineSync::Spliced { at, removed, added } => {
                let scrolled_to = self.message_list.logical_scroll_top();
                let survivor = (at + added < count).then_some(at + added);
                let anchor = survivor.filter(|_| (at..at + removed).contains(&scrolled_to.item_ix));
                self.message_list.splice(at..at + removed, added);
                if let Some(item_ix) = anchor {
                    self.message_list.scroll_to(gpui::ListOffset {
                        item_ix,
                        offset_in_item: Pixels::ZERO,
                    });
                }
                if previous.as_ref().is_some_and(|a| a.measured != measured) {
                    self.message_list.remeasure();
                }
            }
            TimelineSync::Remeasure => self.message_list.remeasure(),
            TimelineSync::Reset => self.message_list.reset(count),
            TimelineSync::Nothing => {}
        }

        self.timeline_anchor = Some(TimelineAnchor {
            jid: chat_jid.to_string(),
            measured,
            rows: rows.clone(),
        });
    }

    fn invalidate_message_cache(&mut self, chat_jid: &str, cx: &mut App) {
        if self.selected_chat.as_deref() == Some(chat_jid)
            && let Some(window) = self.modal_window
        {
            let selected_messages = active_selection_message_snapshots(window.window_id(), cx);
            let selection_is_stale = if selected_messages.is_empty() {
                false
            } else {
                let cache = self.message_list_cache.borrow();
                match self.find_chat(chat_jid) {
                    Some(current) => {
                        let current_by_id: HashMap<&str, (usize, &ChatMessage)> = current
                            .messages
                            .iter()
                            .enumerate()
                            .map(|(index, message)| (message.id.as_str(), (index, message)))
                            .collect();
                        let previous_by_id: Option<HashMap<&str, &ChatMessage>> =
                            cache.get(chat_jid).map(|previous| {
                                previous
                                    .messages
                                    .iter()
                                    .map(|message| (message.id.as_str(), message.as_ref()))
                                    .collect()
                            });
                        selected_messages.iter().any(
                            |(selection, selected_text, selected_order)| {
                                let Some((current_order, message)) =
                                    current_by_id.get(selection.message_id.as_ref())
                                else {
                                    return true;
                                };
                                let Some(source) = selection.source_text(message) else {
                                    return true;
                                };
                                selection.document_order(*current_order) != *selected_order
                                    || crate::ui::BubbleText::of(source).text()
                                        != selected_text.as_ref()
                                    || previous_by_id.as_ref().is_some_and(|previous| {
                                        previous.get(selection.message_id.as_ref()).is_none_or(
                                            |old| selection.source_text(old) != Some(source),
                                        )
                                    })
                            },
                        )
                    }
                    None => true,
                }
            };
            if selection_is_stale {
                let _ = window.update(cx, |_, window, cx| {
                    clear_window_message_selection(window, cx);
                });
            }
        }
        self.message_list_cache.borrow_mut().remove(chat_jid);
        self.refresh_conversation_search(chat_jid, cx);
        self.refresh_media_viewer(chat_jid, cx);
        if Self::is_status_jid(chat_jid) {
            *self.status_feed_cache.borrow_mut() = None;
        }
    }

    pub fn note_visible_conversation(
        &mut self,
        jid: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self
            .retained_chat
            .as_deref()
            .is_some_and(|previous| jid.as_deref() != Some(previous))
            && gpui_base::TextSelection::has_selection(window, cx)
        {
            clear_window_message_selection(window, cx);
        }
        if let Some(jid) = &jid {
            self.ensure_timeline_page(jid, cx);
        }
        let moved = jid.is_some() && self.retained_chat != jid;
        if jid.is_some() {
            self.retained_chat.clone_from(&jid);
        }
        self.visible_chat = jid;
        self.resume_visible_read(cx);
        if moved {
            self.sweep_retained_media(cx);
        }
    }

    fn observe_window_activation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.account_window = Some(window.window_handle());
        if self.window_activation.is_some() {
            return;
        }
        self.window_focused = window.is_window_active();
        self.window_activation = Some(cx.observe_window_activation(window, |app, window, cx| {
            let focused = window.is_window_active();
            if app.window_focused == focused {
                return;
            }
            app.window_focused = focused;
            if focused {
                app.resume_visible_read(cx);
            }
            cx.notify();
        }));
    }

    fn resume_visible_read(&mut self, cx: &mut Context<Self>) {
        if !chat_read_can_be_committed(
            self.window_focused,
            crate::platform::application_is_active(),
            self.client.is_some(),
        ) {
            return;
        }
        let Some(client) = self.client.as_ref() else {
            return;
        };
        let Some(jid) = self.visible_chat.clone() else {
            return;
        };
        let owed = self.owed_reads.contains(&jid);
        let Some(chat) = self
            .find_chat(&jid)
            .filter(|chat| chat_read_needs_resume(chat, owed))
        else {
            return;
        };
        let ReadBound::Now(newest) = read_bound(chat) else {
            self.owed_reads.insert(jid);
            return;
        };
        client.mark_chat_read(&jid, newest);
        self.owed_reads.remove(&jid);
        if let Some(chat) = self.find_chat_mut(&jid) {
            chat.mark_as_read();
        }
        self.invalidate_chat_cache();
        self.invalidate_message_cache(&jid, cx);
    }

    pub fn chat_list_is_empty(&self, cx: &App) -> bool {
        self.get_chat_list_cache(cx).rows.is_empty()
    }

    pub fn note_keyboard_surfaces(&mut self, surfaces: KeyboardSurfaces) {
        self.keyboard_surfaces = surfaces;
    }

    fn clear_account_view(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.leave_connected_view(Some(window), cx);
        self.status_muted.clear();
        self.incoming_file_epoch = self.incoming_file_epoch.wrapping_add(1);
        self.incoming_file_reading = false;
        self.paste_preview = None;
        self.forward_pick = None;
        self.forward_selection = None;
        self.forward_selection_source = None;
        self.delete_confirmation = None;
        self.notified_messages.clear();
        crate::platform::clear_notifications();
        self.pending_notification_tags.clear();
        self.pending_open_chat = None;
        self.chat_list_hydrated = false;
        self.latest_notification_tag = None;
        self.notification_retry_task = None;
        self.notification_retry_backoff = NOTIFICATION_PAGE_RETRY_DELAY;
        self.calls.update(cx, |calls, cx| calls.forget(cx));
        self.notices.update(cx, |notices, _| notices.forget());
        self.settings.update(cx, |settings, cx| settings.forget(cx));
        self.plugins.update(cx, |plugins, cx| plugins.forget(cx));
        self.chats.clear();
        self.collapsed_communities.clear();
        self.selected_chat = None;
        self.visible_chat = None;
        self.retained_chat = None;
        self.departed_chats.clear();
        self.archived_scan.clear();
        self.forget_paging(cx);
        self.owed_reads.clear();
        self.attempted_poll_votes.clear();
        self.status_pane.close();
        self.status_reply = None;
        self.status_post = None;
        self.destination = Destination::default();
        self.destination_selections.clear();
        self.message_list_cache.borrow_mut().clear();
        self.chat_list_cache.borrow_mut().take();
        self.status_feed_cache.borrow_mut().take();
        self.decoded_images.borrow_mut().clear();
        self.avatar_manager.clear();
        self.avatar_manager.set_session(None);
        self.last_avatar_window_fingerprint = None;
        let _ = crate::session::avatar::rotate_account_scope();
        self.sticker_validation.borrow_mut().clear();
        self.timeline_anchor = None;
        self.edit_generation = self.edit_generation.wrapping_add(1);
        self.edit_draft = None;
        self.pending_edits.clear();
        self.drafts.clear();
        self.reply_to = None;
        if let Some(input) = self.input_area.clone() {
            input.set_reply(None, cx);
            input.set_edit_state(false, false, cx);
            input.swap_text("", window, cx);
        }
        self.name_cache.clear();
        self.group_rosters.clear();
        self.rosters_in_flight.clear();
        self.watched_status.clear();
        self.pending_notices.clear();
        self.video_players.clear();
        self.downloads_in_flight.clear();
        self.channel_preview_attempts.clear();
        self.image_downloads_in_flight.clear();
        self.saved_documents.clear();
        self.document_downloads_in_flight.clear();
        self.document_state_generation = self.document_state_generation.wrapping_add(1);
        self.viewer.update(cx, |viewer, cx| {
            viewer.close(cx);
        });
        self.search.update(cx, |search, cx| search.forget(cx));
        *self.destination_transition.borrow_mut() = TransitionTracker::new();
        *self.panel_transition.borrow_mut() = TransitionTracker::new();
        *self.chat_transition.borrow_mut() = TransitionTracker::new();
        *self.settings_transition.borrow_mut() = TransitionTracker::new();
        *self.media_reveal.borrow_mut() = MediaRevealTracker::new();
    }

    fn leave_connected_view(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        self.calls.update(cx, |calls, cx| calls.silence_alerts(cx));
        if let Some(window) = window {
            clear_window_message_selection(window, cx);
        } else if let Some(window) = self.modal_window {
            let _ = window.update(cx, |_, window, cx| {
                clear_window_message_selection(window, cx);
            });
        }
        self.delete_confirmation = None;
        self.pending_message_actions.clear();
        if self.recorder.read(cx).state() != RecordingState::Idle {
            self.cancel_recording(cx);
        }
        self.stop_current_media();
        self.presence = PresenceRegistry::new();
        self.composing_chat = None;
        if let Some(input) = self.input_area.clone() {
            input.reset_typing(cx);
        }
    }

    pub(super) fn focus_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.keyboard_intent = ChatOpen::ToCompose;
        if let Some(input_area) = self.input_area.clone() {
            let handle = input_area.focus_handle(cx);
            window.focus(&handle, cx);
        }
    }

    fn refresh_media_viewer(&mut self, chat_jid: &str, cx: &mut App) {
        if self.viewer.read(cx).jid() != Some(chat_jid) {
            return;
        }
        let messages = self
            .find_chat(chat_jid)
            .map(|chat| chat.messages.as_slice());
        self.viewer
            .update(cx, |viewer, cx| viewer.reconcile(messages, cx));
    }

    fn refresh_conversation_search(&mut self, chat_jid: &str, cx: &mut App) {
        if !self.search.read(cx).stale_for(chat_jid) {
            return;
        }
        let Some(chat) = self.find_chat(chat_jid) else {
            return;
        };
        self.search
            .update(cx, |search, cx| search.refresh_open(&chat.messages, cx));
    }

    fn is_connected(&self) -> bool {
        matches!(self.app_state, AppState::Connected)
    }

    pub fn can_send(&self) -> bool {
        self.is_connected()
    }

    pub fn paste_preview_showing(&self) -> bool {
        self.paste_preview.is_some()
    }

    pub fn is_offline(&self) -> bool {
        matches!(
            self.app_state,
            AppState::Offline | AppState::OfflineLoggedOut { .. }
        )
    }

    pub fn selected_chat_jid(&self) -> Option<String> {
        self.selected_chat.clone()
    }

    pub fn reaction_picker_for(&self) -> Option<&str> {
        self.reaction_picker_for.as_deref()
    }

    pub fn chat_named(&self, jid: &str) -> Option<&Chat> {
        self.find_chat(jid).map(std::convert::AsRef::as_ref)
    }

    pub fn has_chat(&self, jid: &str) -> bool {
        self.find_chat(jid).is_some()
    }

    pub fn author_label(&self, chat_jid: Option<&str>, message: &ChatMessage) -> String {
        chat_jid
            .and_then(|jid| self.chat_named(jid))
            .and_then(|chat| {
                chat.author_name(message)
                    .map(str::to_owned)
                    .or_else(|| Some(chat.name.clone()))
            })
            .unwrap_or_else(|| message.author_label().into_owned())
    }

    pub fn selected_chat_data(&self) -> Option<&Arc<Chat>> {
        self.selected_chat
            .as_ref()
            .and_then(|jid| self.find_chat(jid))
    }

    fn find_chat(&self, jid: &str) -> Option<&Arc<Chat>> {
        self.chats.iter().find(|c| c.jid == jid)
    }

    fn find_chat_mut(&mut self, jid: &str) -> Option<&mut Chat> {
        self.chats
            .iter_mut()
            .find(|c| c.jid == jid)
            .map(Arc::make_mut)
    }

    fn add_message_to_chat(&mut self, jid: &str, message: ChatMessage, cx: &mut App) -> bool {
        if let Some(index) = self.chats.iter().position(|c| c.jid == jid) {
            if Arc::make_mut(&mut self.chats[index]).add_message(message) {
                self.reposition_chat(index);
            }
            self.invalidate_chat_cache();
            self.invalidate_message_cache(jid, cx);
            true
        } else {
            false
        }
    }

    fn ensure_chat(&mut self, jid: &str) {
        if self.chats.iter().any(|chat| chat.jid == jid) {
            return;
        }
        let chat = match self.name_cache.get(jid) {
            Some(name) => Chat::with_name(jid.to_string(), name.clone()),
            None => Chat::new(jid.to_string()),
        };
        let chat = Arc::new(chat);
        let target = slot_for_chat(&self.chats, &chat);
        self.chats.insert(target, chat);
        self.invalidate_chat_cache();
    }

    pub fn prune_departed_chats(&mut self, cx: &mut App) {
        if self.departed_chats.is_empty() {
            return;
        }
        let visible = self.visible_chat.clone();
        let gone: Vec<String> = self
            .departed_chats
            .iter()
            .filter(|jid| visible.as_deref() != Some(jid.as_str()))
            .cloned()
            .collect();
        if gone.is_empty() {
            return;
        }
        for jid in &gone {
            self.departed_chats.remove(jid);
        }
        self.chats.retain(|chat| !gone.contains(&chat.jid));
        {
            let mut cache = self.message_list_cache.borrow_mut();
            for jid in &gone {
                cache.remove(jid);
            }
        }
        self.forget_chat_paging(&gone, cx);
        for jid in &gone {
            self.owed_reads.remove(jid);
            self.drafts.remove(jid);
        }
        self.forget_missing_selection(cx);
        self.viewer
            .update(cx, |viewer, cx| viewer.close_if_about_any(&gone, cx));
        self.invalidate_chat_cache();
    }

    fn forget_missing_selection(&mut self, cx: &mut App) {
        if self
            .selected_chat
            .as_deref()
            .is_some_and(|jid| !self.chats.iter().any(|chat| chat.jid == jid))
        {
            if let Some(window) = self.modal_window {
                let _ = window.update(cx, |_, window, cx| {
                    clear_window_message_selection(window, cx);
                });
            }
            self.selected_chat = None;
        }
    }

    fn reposition_chat(&mut self, index: usize) {
        if index >= self.chats.len() {
            return;
        }
        let chat = self.chats.remove(index);
        let target = slot_for_chat(&self.chats, &chat);
        self.chats.insert(target, chat);
    }

    pub fn status_list_scroll(&self) -> &gpui::ScrollHandle {
        &self.status_list_scroll
    }

    pub fn chat_list_scroll(&self) -> &VirtualListScrollHandle {
        &self.chat_list_scroll
    }

    pub fn message_list(&self) -> &ListState {
        &self.message_list
    }

    fn scroll_to_last_message(&self) {
        let count = self.message_list.item_count();
        if count > 0 {
            self.message_list.scroll_to_reveal_item(count - 1);
        }
    }

    #[allow(dead_code)]
    pub fn input_area(&self) -> Option<Rc<dyn ComposerControl>> {
        self.input_area.clone()
    }

    pub fn input_area_view(&self) -> Option<AnyView> {
        self.input_area
            .as_ref()
            .map(|composer| composer.as_any_view())
    }

    pub fn chat_list_focus(&self) -> &FocusHandle {
        &self.chat_list_focus
    }

    pub fn chat_search_input<'a>(&self, cx: &'a App) -> Option<&'a Entity<InputState>> {
        self.search.read(cx).list_input()
    }

    pub fn ensure_chat_search_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::InputEvent;

        if self.search.read(cx).list_input().is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(SearchChats)));
        cx.subscribe(&input, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Change = event {
                let query = input.read(cx).value().to_string();
                this.set_chat_search(query, cx);
            }
        })
        .detach();
        self.search
            .update(cx, |search, _| search.adopt_list_input(input));
    }

    pub fn select_next_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cache = self.get_chat_list_cache(cx);
        if cache.rows.is_empty() {
            return;
        }

        let selected_row = self.chat_list_selection_jid(&cache);
        let current_index = selected_row
            .as_deref()
            .and_then(|jid| cache.rows.iter().position(|row| row.jid == jid));

        let next_index = match current_index {
            Some(idx) if idx + 1 < cache.rows.len() => idx + 1,
            None => 0,
            _ => return,
        };

        let next_jid = cache.rows[next_index].jid.clone();
        self.select_chat(next_jid, ChatOpen::ToPreview, window, cx);
        self.chat_list_scroll
            .scroll_to_item(next_index, ScrollStrategy::Top);
    }

    pub fn select_previous_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let cache = self.get_chat_list_cache(cx);
        if cache.rows.is_empty() {
            return;
        }

        let selected_row = self.chat_list_selection_jid(&cache);
        let current_index = selected_row
            .as_deref()
            .and_then(|jid| cache.rows.iter().position(|row| row.jid == jid));

        let prev_index = match current_index {
            Some(idx) if idx > 0 => idx - 1,
            None => cache.rows.len() - 1,
            _ => return,
        };

        let prev_jid = cache.rows[prev_index].jid.clone();
        self.select_chat(prev_jid, ChatOpen::ToPreview, window, cx);
        self.chat_list_scroll
            .scroll_to_item(prev_index, ScrollStrategy::Top);
    }

    pub fn set_chat_search(&mut self, query: String, cx: &mut Context<Self>) {
        let app = cx.entity().downgrade();
        let now = self
            .search
            .update(cx, |search, cx| search.set_list_query(query, app, cx));
        if now {
            self.invalidate_chat_cache();
            cx.notify();
        }
    }

    pub fn select_chat(
        &mut self,
        jid: String,
        open: ChatOpen,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(chat) = self.chat_named(&jid)
            && !self.destination.matches(chat)
        {
            let destination = if Destination::Channels.matches(chat) {
                Destination::Channels
            } else if Destination::Communities.matches(chat) {
                Destination::Communities
            } else {
                Destination::Chats
            };
            self.set_destination(destination, window, cx);
        }
        if open != ChatOpen::Restore {
            crate::platform::request_gesture_authorization();
        }
        if self.selected_chat.as_deref() != Some(jid.as_str()) {
            self.cancel_message_delete(cx);
            clear_window_message_selection(window, cx);
        }
        if self.destination.has_conversations() {
            self.destination_selections
                .insert(self.destination.id(), Some(jid.clone()));
        }
        self.stop_user_media();
        if self.composing_chat.as_deref() != Some(jid.as_str())
            && let Some(prev) = self.composing_chat.take()
        {
            if let Some(client) = &self.client {
                client.send_paused(&prev);
            }
            if let Some(ref input_area) = self.input_area {
                input_area.reset_typing(cx);
            }
        }
        if self.selected_chat.as_deref() != Some(jid.as_str()) {
            self.leave_message_edit(window, cx);
        }
        if self.selected_chat.as_deref() != Some(jid.as_str())
            && let Some(ref input_area) = self.input_area
        {
            let restored = self.drafts.remove(&jid).unwrap_or_default();
            let old = input_area.swap_text(&restored, window, cx);
            let stashed = self
                .selected_chat
                .clone()
                .filter(|_| !old.trim().is_empty());
            if let Some(prev) = stashed.clone() {
                self.drafts.insert(prev, old);
            }
            if stashed.is_some() || !restored.is_empty() {
                self.invalidate_chat_cache();
            }
        }
        self.search
            .update(cx, |search, cx| search.close_unless_about(&jid, cx));
        self.viewer
            .update(cx, |viewer, cx| viewer.close_unless_about(&jid, cx));
        if self.selected_chat.as_deref() != Some(jid.as_str()) && self.reply_to.is_some() {
            self.cancel_reply(cx);
        }
        self.selected_chat = Some(jid.clone());
        if let Some(chat) = self.find_chat(&jid).cloned() {
            self.demand_avatar_for_chat(&chat);
        }
        if open != ChatOpen::Restore {
            self.navigate_to_chat();
        }

        self.keyboard_intent = if open == ChatOpen::Restore {
            ChatOpen::ToPreview
        } else {
            open
        };
        if open == ChatOpen::ToCompose {
            self.ensure_input_area(window, cx);
            self.focus_composer(window, cx);
        }

        let mut mark_locally = false;
        let owed = self.owed_reads.contains(&jid);
        if open != ChatOpen::Restore
            && chat_read_can_be_committed(
                self.window_focused,
                crate::platform::application_is_active(),
                self.client.is_some(),
            )
            && let Some(chat) = self
                .find_chat(&jid)
                .filter(|c| chat_read_needs_resume(c, owed))
        {
            match read_bound(chat) {
                ReadBound::Now(newest) => {
                    info!("Marking {} read", observe_str(&jid));
                    if let Some(client) = self.client.as_ref() {
                        client.mark_chat_read(&jid, newest);
                        self.owed_reads.remove(&jid);
                        mark_locally = true;
                    }
                }
                ReadBound::WhenLoaded => {
                    debug!(
                        "holding the read for {} until its messages arrive",
                        observe_str(&jid)
                    );
                    self.owed_reads.insert(jid.clone());
                    mark_locally = true;
                }
            }
        }

        if mark_locally && let Some(chat) = self.find_chat_mut(&jid) {
            chat.mark_as_read();
            self.invalidate_chat_cache();
            self.invalidate_message_cache(&jid, cx);
        }

        self.request_group_members(&jid);
        self.scroll_to_last_message();
        cx.notify();
    }

    fn request_group_members(&mut self, jid: &str) {
        if !jid.contains("@g.us") || self.rosters_in_flight.contains(jid) {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        client.load_group_members(jid.to_string());
        self.rosters_in_flight.insert(jid.to_string());
    }

    pub fn group_members(&self, jid: &str) -> Option<&oxidezap_core::GroupRoster> {
        self.group_rosters.get(jid)
    }

    pub fn reset_and_pair_again(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.app_state = AppState::Loading;

        let dying = self.client.take().inspect(|client| client.forget_session());
        self.event_task.take();
        let asked = dying.is_some();
        drop(dying);

        let old_scope = crate::session::avatar::active_account();
        self.clear_account_view(window, cx);

        if !asked {
            self.app_state = AppState::Error(crate::session::Fault::unreachable(
                "not connected to the daemon, so nothing was cleared",
            ));
            cx.notify();
            return;
        }

        crate::session::avatar::spawn_task(async move {
            if let Err(error) = crate::session::avatar::delete_account_storage(old_scope).await {
                log::warn!("account avatar storage cleanup failed: {error}");
            }
        });

        self.retry_connection(cx);
    }

    pub fn retry_connection(&mut self, cx: &mut Context<Self>) {
        self.avatar_manager.reset_connection();
        self.avatar_manager.set_session(None);
        self.last_avatar_window_fingerprint = None;
        self.app_state = AppState::Loading;

        self.event_task.take();
        self.control_event_task.take();
        self.client.take();
        self.control.take();

        let account = self.account_selection.active;
        self.reconnect_task = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let connected = Session::attach(account, cx).await;
            let control = Session::attach_control(cx).await;
            let _ = entity.update(cx, |app, cx| {
                match connected {
                    Ok((client, ui_rx)) => {
                        for chat in &mut app.chats {
                            Arc::make_mut(chat).avatar_live = false;
                        }
                        app.event_task = Some(Self::spawn_event_task(ui_rx, cx));
                        app.avatar_manager.set_session(Some(client.handle()));
                        app.avatar_manager.flush_demands(&client);
                        app.client = Some(client);
                        app.resume_visible_read(cx);
                        if app.destination == Destination::Status {
                            app.refresh_status_mutes(cx);
                        }
                        if let Ok((control, control_rx)) = control {
                            app.control_event_task =
                                Some(Self::spawn_control_reader(control_rx, cx));
                            app.control = Some(control);
                        }
                        app.resend_log_level(cx);
                        app.refresh_call_device_preferences(cx);
                    }
                    Err(e) if Session::is_settled(&e) => {
                        app.app_state = AppState::Refused {
                            reason: e.to_string(),
                        };
                    }
                    Err(e) => {
                        app.app_state = AppState::Error(crate::session::Fault::unreachable(
                            format!("failed to reach the daemon: {e}"),
                        ));
                        app.schedule_retry(cx);
                    }
                }
                cx.notify();
            });
        }));
        cx.notify();
    }

    pub fn ensure_input_area(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.input_area.is_none() {
            let factory = self.composer_factory.clone().or_else(|| {
                cx.try_global::<GlobalComposerFactory>()
                    .map(|global| Rc::clone(&global.0))
            });
            if let Some(factory) = factory {
                let composer = factory(window, cx);
                self.input_area = Some(composer);
            }
        }
    }

    pub fn handle_composer_event(
        &mut self,
        input_area: &Rc<dyn ComposerControl>,
        event: &InputAreaEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputAreaEvent::SendMessage(text) => {
                if self.edit_draft.is_some() {
                    self.save_message_edit(text, window, cx);
                } else {
                    self.send_message(text, cx);
                }
            }
            InputAreaEvent::LoadPickerMedia(tab) => self.load_picker_media(*tab, input_area, cx),
            InputAreaEvent::SendPickerMedia(request) => self.send_picker_media(request, cx),
            InputAreaEvent::AttachFiles(category) => {
                self.attach_category(*category, cx);
            }
            InputAreaEvent::PasteMedia => self.paste_media(cx),
            InputAreaEvent::StartRecording => {
                self.start_recording(cx);
            }
            InputAreaEvent::StopRecording => {
                self.stop_recording_and_send(cx);
            }
            InputAreaEvent::CancelRecording => {
                self.cancel_recording(cx);
            }
            InputAreaEvent::CancelEdit => {
                self.cancel_message_edit(window, cx);
            }
            InputAreaEvent::CancelReply => {
                self.cancel_reply(cx);
            }
            InputAreaEvent::StartedTyping => {
                if let Some(jid) = &self.selected_chat {
                    self.composing_chat = Some(jid.clone());
                    if let Some(client) = &self.client {
                        client.send_composing(jid);
                    }
                }
            }
            InputAreaEvent::StoppedTyping => {
                let target = self
                    .composing_chat
                    .take()
                    .or_else(|| self.selected_chat.clone());
                if let Some(jid) = target
                    && let Some(client) = &self.client
                {
                    client.send_paused(&jid);
                }
            }
        }
    }

    fn next_local_id(prefix: &str) -> String {
        use portable_atomic::AtomicU64;
        use std::sync::atomic::Ordering;
        static SEQ: AtomicU64 = AtomicU64::new(0);
        format!(
            "{prefix}_{}_{}_{}",
            crate::platform::front_end_id(),
            wacore::time::now_millis(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        )
    }

    fn send_message(&mut self, text: &str, cx: &mut Context<Self>) {
        let quoted = self.reply_to.take().map(QuotedMessage::from);
        self.send_quoted(text, quoted, cx);
    }

    fn send_quoted(&mut self, text: &str, quoted: Option<QuotedMessage>, cx: &mut Context<Self>) {
        let Some(jid) = self.selected_chat.clone() else {
            return;
        };
        if !self.send_text_to(&jid, text, quoted, cx) {
            return;
        }
        self.scroll_to_last_message();
        if let Some(input) = &self.input_area {
            input.set_reply(None, cx);
        }

        cx.notify();
    }

    fn send_text_to(
        &mut self,
        jid: &str,
        text: &str,
        quoted: Option<QuotedMessage>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_connected() {
            warn!("Cannot send message: not connected");
            return false;
        }

        let Some(client) = &self.client else {
            warn!("Cannot send message: client is unavailable");
            return false;
        };
        let local_id = Self::next_local_id("local");
        client.send_message(jid, text, local_id.clone(), quoted.clone());

        let mut message = ChatMessage::new_outgoing(local_id, text.to_string());
        message.quoted = quoted;
        self.ensure_chat(jid);
        self.add_message_to_chat(jid, message, cx);
        cx.notify();
        true
    }

    fn release_idle_decoders(&mut self) {
        let playing = self.playing_video_id().map(|s| s.to_string());
        for (id, player) in &mut self.video_players {
            if Some(id) != playing.as_ref() {
                player.release_decoder();
            }
        }
    }

    fn start_video_update_task(&mut self, cx: &mut Context<Self>) {
        self.video_update_task = None;
        self.release_idle_decoders();

        let msg_id = self.playing_video_id().map(|s| s.to_string());
        let completion_rx = msg_id
            .as_ref()
            .and_then(|id| self.video_players.get_mut(id))
            .map(|player| player.on_complete());

        self.video_update_task = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let mut completion_rx = completion_rx;
            const SETTLING_POLLS: u8 = 10;
            let mut settling = 0u8;

            loop {
                if let Some(ref mut rx) = completion_rx {
                    match rx.try_recv() {
                        Ok(()) => {
                            let _ = entity.update(cx, |app, cx| {
                                app.active_media = ActiveMedia::None;
                                app.release_idle_decoders();
                                app.video_update_task = None;
                                app.audio_player.stop();
                                app.audio = AudioHolder::None;
                                cx.notify();
                            });
                            break;
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed) => {
                            break;
                        }
                        Err(tokio::sync::oneshot::error::TryRecvError::Empty) => {}
                    }
                }

                crate::platform::sleep(std::time::Duration::from_millis(33)).await;

                let should_stop = entity
                    .update(cx, |app, cx| {
                        let msg_id = app.playing_video_id().map(|s| s.to_string());
                        if let Some(ref id) = msg_id
                            && let Some(player) = app.video_players.get_mut(id)
                        {
                            if player.update() {
                                cx.notify();
                            }
                            if player.state() == VideoPlayerState::Playing {
                                settling = 0;
                                return false;
                            }
                            settling = settling.saturating_add(1);
                            return settling >= SETTLING_POLLS;
                        }
                        true
                    })
                    .unwrap_or(true);

                if should_stop {
                    let _ = entity.update(cx, |app, cx| {
                        app.active_media = ActiveMedia::None;
                        app.release_idle_decoders();
                        app.video_update_task = None;
                        app.audio_player.stop();
                        app.audio = AudioHolder::None;
                        cx.notify();
                    });
                    break;
                }
            }
        }));
    }

    fn handle_message_received(
        &mut self,
        chat_jid: String,
        mut message: ChatMessage,
        sender_name: Option<String>,
        metadata: IncomingMessageMetadata,
        cx: &mut App,
    ) {
        let jid = chat_jid.parse::<Jid>().ok();
        let is_group = jid.as_ref().is_some_and(|j| j.is_group());
        let is_status = jid.as_ref().is_some_and(|j| j.is_status_broadcast());

        let read_now = read_is_allowed(
            self.window_focused,
            crate::platform::application_is_active(),
            self.visible_chat.as_deref() == Some(chat_jid.as_str()),
            message.is_from_me,
        );

        if let Some(ref name) = sender_name {
            self.name_cache.insert(message.sender.clone(), name.clone());
        }

        if (is_group || is_status) && !message.is_from_me {
            message.sender_name = sender_name
                .clone()
                .or_else(|| self.name_cache.get(&message.sender).cloned());
        }

        let notification = (metadata.allowed
            && !message.is_read
            && !read_now
            && !message.is_from_me
            && !is_status)
            .then(|| {
                let body = if is_group {
                    format!("{}: {}", message.author_label(), message.preview_text())
                } else {
                    message.preview_text()
                };
                (message.id.clone(), message.sender.clone(), body)
            });

        if !message.is_from_me {
            self.presence.clear_composing(&chat_jid, &message.sender);
        }

        let chat_index = self.chats.iter().position(|c| c.jid == chat_jid);

        if let Some(index) = chat_index {
            let chat = Arc::make_mut(&mut self.chats[index]);
            if let Some(archived) = metadata.archived {
                chat.muted_until = metadata.muted_until_ms.and_then(|ms| {
                    if ms == i64::MAX {
                        Some(chrono::DateTime::<chrono::Utc>::MAX_UTC)
                    } else {
                        chrono::DateTime::from_timestamp_millis(ms)
                    }
                });
                chat.archived = archived;
            }

            if let Some(ref name) = metadata.chat_name {
                chat.set_name_if_not_worse(name.clone(), 2);
            }

            if is_group {
                if let Some(ref name) = sender_name {
                    chat.update_participant(message.sender.clone(), name.clone());
                }
            } else if !is_status
                && metadata.chat_name.is_none()
                && let Some(ref name) = sender_name
                && !message.is_from_me
            {
                chat.set_name_if_not_worse(name.clone(), 2);
            }
            let advanced = chat.add_message(message);
            if advanced {
                self.reposition_chat(index);
            }
            self.invalidate_chat_cache();
            self.invalidate_message_cache(&chat_jid, cx);
        } else {
            let display_name = if is_group || is_status {
                metadata.chat_name.clone()
            } else if message.is_from_me {
                metadata
                    .chat_name
                    .clone()
                    .or_else(|| self.name_cache.get(&chat_jid).cloned())
            } else {
                metadata.chat_name.clone().or_else(|| sender_name.clone())
            };

            let mut new_chat = if let Some(name) = display_name {
                Chat::with_name(chat_jid.clone(), name)
            } else {
                Chat::new(chat_jid.clone())
            };
            new_chat.archived = metadata.archived.unwrap_or(true);
            new_chat.muted_until = metadata.muted_until_ms.and_then(|ms| {
                if ms == i64::MAX {
                    Some(chrono::DateTime::<chrono::Utc>::MAX_UTC)
                } else {
                    chrono::DateTime::from_timestamp_millis(ms)
                }
            });

            if is_group && let Some(ref name) = sender_name {
                new_chat.update_participant(message.sender.clone(), name.clone());
            }

            new_chat.add_message(message);
            let new_chat = Arc::new(new_chat);
            let target = slot_for_chat(&self.chats, &new_chat);
            self.chats.insert(target, new_chat);
            self.invalidate_chat_cache();
        }

        if read_now {
            let newest = self
                .find_chat(&chat_jid)
                .map(Arc::as_ref)
                .and_then(newest_shared_message);
            if let Some(client) = &self.client {
                client.mark_chat_read(&chat_jid, newest);
            }
            if let Some(chat) = self.find_chat_mut(&chat_jid) {
                chat.mark_as_read();
            }
            self.invalidate_chat_cache();
            self.invalidate_message_cache(&chat_jid, cx);
        }

        if let Some((message_id, sender, body)) = notification {
            self.notify_incoming_message(&chat_jid, &message_id, &sender, body, metadata.title, cx);
        }
    }

    fn notify_incoming_message(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        sender: &str,
        body: String,
        notification_title: Option<String>,
        cx: &mut App,
    ) {
        const REMEMBERED_MESSAGES: usize = 256;

        let key = (
            chat_jid.to_string(),
            message_id.to_string(),
            sender.to_string(),
        );
        if self.notified_messages.contains_key(&key) {
            return;
        }
        let Some(chat) = self.find_chat(chat_jid) else {
            return;
        };
        let title = notification_title.unwrap_or_else(|| {
            if chat.is_group
                && matches!(
                    chat.name.as_str(),
                    "Unnamed group" | "Group name unavailable"
                )
            {
                "Group message".to_string()
            } else {
                chat.name.clone()
            }
        });
        let avatar_key = chat.avatar_cache_key.clone();
        self.notified_messages.insert(key, ());
        while self.notified_messages.len() > REMEMBERED_MESSAGES {
            self.notified_messages.shift_remove_index(0);
        }
        let tag = notification_tag(chat_jid);
        let media_cache = self.media_cache();
        if !crate::platform::show_notification_with_avatar(&tag, &title, &body, move || {
            let key = avatar_key.as_deref()?;
            media_cache.as_ref()?.read(key).ok()
        }) {
            cx.show_system_notification(SystemNotification {
                tag: tag.into(),
                title: title.into(),
                body: body.into(),
                actions: Vec::new(),
            });
        }
    }

    pub fn set_notification_window(&mut self, window: gpui::AnyWindowHandle) {
        self.notification_window = Some(window);
    }

    pub fn set_modal_window(&mut self, window: gpui::AnyWindowHandle) {
        self.modal_window = Some(window);
    }

    pub(super) fn retry_pending_notification(&mut self, cx: &mut Context<Self>) {
        if self.pending_notification_tags.is_empty() {
            self.notification_retry_task = None;
            self.notification_retry_backoff = NOTIFICATION_PAGE_RETRY_DELAY;
            return;
        }
        let Some(window) = self.notification_window else {
            return;
        };

        let entity = cx.entity().downgrade();
        cx.defer(move |cx| {
            let tags = entity
                .update(cx, |app, _| {
                    app.pending_notification_tags
                        .iter()
                        .cloned()
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            for tag in tags {
                let result = window.update(cx, |_, window, cx| {
                    entity
                        .update(cx, |app, cx| {
                            app.retry_queued_notification(&tag, window, cx)
                        })
                        .unwrap_or(false)
                });
                if result.is_err() {
                    break;
                }
            }
        });
    }

    fn retry_queued_notification(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self
            .pending_notification_tags
            .iter()
            .any(|queued| queued == tag)
        {
            return true;
        }
        if let Some(jid) = notification_chat_jid(&self.chats, tag) {
            let should_select = self.latest_notification_tag.as_deref() == Some(tag);
            remove_pending_notification(&mut self.pending_notification_tags, tag);
            self.reset_notification_retry_backoff();
            if should_select {
                self.select_chat(jid, ChatOpen::ToPreview, window, cx);
            }
            return true;
        }
        if self
            .request_notification_pages(cx)
            .is_some_and(|plan| plan.done())
        {
            remove_pending_notification(&mut self.pending_notification_tags, tag);
            self.reset_notification_retry_backoff();
            return true;
        }
        false
    }

    fn reset_notification_retry_backoff(&mut self) {
        self.notification_retry_task = None;
        self.notification_retry_backoff = NOTIFICATION_PAGE_RETRY_DELAY;
    }

    pub(super) fn retry_pending_notification_after_page_loss(&mut self, cx: &mut Context<Self>) {
        if self.pending_notification_tags.is_empty() || self.notification_retry_task.is_some() {
            return;
        }
        let delay = self.notification_retry_backoff;
        self.notification_retry_backoff = next_notification_retry_delay(delay);
        let entity = cx.entity().downgrade();
        self.notification_retry_task = Some(cx.spawn(async move |_, cx| {
            crate::platform::sleep(delay).await;
            let _ = entity.update(cx, |app, cx| {
                app.notification_retry_task = None;
                app.retry_pending_notification(cx);
            });
        }));
    }

    pub fn open_system_notification(
        &mut self,
        tag: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.open_call_notification(tag, cx) {
            return;
        }
        self.latest_notification_tag = Some(tag.to_string());
        if let Some(jid) = notification_chat_jid(&self.chats, tag) {
            remove_pending_notification(&mut self.pending_notification_tags, tag);
            self.reset_notification_retry_backoff();
            self.select_chat(jid, ChatOpen::ToPreview, window, cx);
            self.retry_pending_notification(cx);
            return;
        }
        enqueue_pending_notification(&mut self.pending_notification_tags, tag);
        self.retry_pending_notification(cx);
    }

    fn handle_receipt_received(
        &mut self,
        chat_jid: String,
        message_ids: Vec<String>,
        receipt_type: ReceiptType,
        cx: &mut App,
    ) {
        let Some(status) = receipt_status(receipt_type.clone()) else {
            return;
        };

        let Some(chat) = self.find_chat_mut(&chat_jid) else {
            return;
        };
        let advanced = if receipt_type == ReceiptType::PlayedSelf {
            advance_authorless_self_play(chat, &chat_jid, &message_ids)
        } else {
            chat.advance_status(&message_ids, status)
        };
        let read = if status.is_read() {
            chat.mark_messages_as_read(&message_ids)
        } else {
            0
        };

        if advanced + read > 0 {
            debug!(
                "{:?} for {} message(s) in {}",
                receipt_type,
                advanced + read,
                observe_str(&chat_jid)
            );
            self.invalidate_message_cache(&chat_jid, cx);
            self.invalidate_chat_cache();
        }
    }

    fn handle_chat_presence(
        &mut self,
        chat_jid: String,
        sender_jid: String,
        sender_name: Option<String>,
        composing: Option<ComposingKind>,
        cx: &mut Context<Self>,
    ) {
        match composing {
            Some(kind) => {
                let name = match sender_name {
                    Some(name) => {
                        if self
                            .find_chat(&chat_jid)
                            .and_then(|chat| chat.participant_name(&sender_jid))
                            != Some(name.as_str())
                        {
                            self.name_cache.insert(sender_jid.clone(), name.clone());
                            if let Some(chat) = self.find_chat_mut(&chat_jid) {
                                chat.update_participant(sender_jid.clone(), name.clone());
                            }
                            self.invalidate_message_cache(&chat_jid, cx);
                        }
                        name
                    }
                    None => self
                        .find_chat(&chat_jid)
                        .and_then(|chat| chat.participant_name(&sender_jid))
                        .map(str::to_owned)
                        .or_else(|| self.name_cache.get(&sender_jid).cloned())
                        .unwrap_or_else(|| sender_jid.clone()),
                };
                self.presence
                    .set_composing(chat_jid, sender_jid, name, kind);
                self.ensure_tick(cx);
            }
            None => self.presence.clear_composing(&chat_jid, &sender_jid),
        }
        self.invalidate_chat_cache();
        cx.notify();
    }

    pub fn typing_in(&self, chat_jid: &str) -> Option<TypingSummary> {
        self.presence.typing(chat_jid)
    }

    pub fn availability_of(&self, jid: &str) -> Option<&Availability> {
        self.presence.availability(jid)
    }

    fn handle_system_notice(
        &mut self,
        chat_jid: String,
        notice_id: String,
        at: chrono::DateTime<chrono::Utc>,
        notice: SystemNotice,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.chats.iter().position(|chat| chat.jid == chat_jid) else {
            debug!("holding a system notice for {}", observe_str(&chat_jid));
            self.pending_notices
                .entry(chat_jid)
                .or_default()
                .push((notice_id, at, notice));
            return;
        };
        let chat = Arc::make_mut(&mut self.chats[index]);
        if chat.messages.iter().any(|message| message.id == notice_id) {
            return;
        }
        let mut message = ChatMessage::new_incoming(notice_id, chat_jid.clone(), String::new());
        message.timestamp = at;
        message.is_read = true;
        message.system = Some(notice);
        chat.insert_history_message(message);
        if chat.last_message_time.is_none_or(|last| at > last) {
            chat.last_message_time = Some(at);
            self.reposition_chat(index);
        }

        self.invalidate_message_cache(&chat_jid, cx);
        self.invalidate_chat_cache();
        cx.notify();
    }

    fn flush_pending_notices(&mut self, cx: &mut Context<Self>) {
        if self.pending_notices.is_empty() {
            return;
        }
        let ready: Vec<String> = self
            .pending_notices
            .keys()
            .filter(|jid| self.find_chat(jid).is_some())
            .cloned()
            .collect();
        for jid in ready {
            let Some(held) = self.pending_notices.remove(&jid) else {
                continue;
            };
            for (notice_id, at, notice) in held {
                self.handle_system_notice(jid.clone(), notice_id, at, notice, cx);
            }
        }
    }

    fn handle_reaction_received(
        &mut self,
        chat_jid: String,
        message_id: String,
        sender: String,
        emoji: String,
        cx: &mut App,
    ) {
        if let Some(chat) = self.find_chat_mut(&chat_jid) {
            if chat.add_reaction(&message_id, emoji.clone(), sender.clone()) {
                self.invalidate_message_cache(&chat_jid, cx);
                info!(
                    "Added reaction '{}' from {} to message {} in {}",
                    emoji,
                    observe_str(&sender),
                    message_id,
                    observe_str(&chat_jid)
                );
            } else {
                info!(
                    "Message {} not found for reaction in chat {}",
                    message_id,
                    observe_str(&chat_jid)
                );
            }
        }
    }

    pub fn watch_theme_file(&mut self, cx: &mut Context<Self>) {
        self.ensure_heartbeat(cx);
    }

    fn ensure_heartbeat(&mut self, cx: &mut Context<Self>) {
        if self.heartbeat.is_some() {
            return;
        }
        self.heartbeat = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(std::time::Duration::from_secs(1)).await;
                let (theme_changed, watching) = cx.update(|cx| {
                    let changed = crate::theme::reload_if_changed(cx);
                    if changed {
                        cx.refresh_windows();
                    }
                    (changed, crate::theme::watches_a_file(cx))
                });

                let alive = entity.update(cx, |app, cx| {
                    let pairing = matches!(app.app_state, AppState::WaitingForPairing { .. });
                    if theme_changed {
                        app.adopt_reloaded_theme(cx);
                    }
                    if pairing || theme_changed {
                        cx.notify();
                    }
                    pairing || watching
                });
                match alive {
                    Ok(true) => continue,
                    Ok(false) | Err(_) => break,
                }
            }
            let _ = entity.update(cx, |app, _| app.heartbeat = None);
        }));
    }
}

impl Focusable for WhatsAppApp {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.chat_list_focus.clone()
    }
}

fn receipt_status(receipt_type: ReceiptType) -> Option<MessageStatus> {
    match receipt_type {
        ReceiptType::Sent => Some(MessageStatus::Sent),
        ReceiptType::Delivered => Some(MessageStatus::Delivered),
        ReceiptType::Read | ReceiptType::ReadSelf => Some(MessageStatus::Read),
        ReceiptType::Played | ReceiptType::PlayedSelf => Some(MessageStatus::Played),
        _ => None,
    }
}

fn advance_authorless_self_play(chat: &mut Chat, chat_jid: &str, ids: &[String]) -> usize {
    let Ok(jid) = chat_jid.parse::<Jid>() else {
        return 0;
    };
    if !(jid.is_pn() || jid.is_lid() || jid.is_newsletter()) {
        return 0;
    }
    let mut changed = 0;
    for id in ids {
        let mut matches = chat
            .messages
            .iter_mut()
            .filter(|message| !message.is_from_me && message.id == *id);
        if let Some(message) = matches.next()
            && matches.next().is_none()
        {
            let before = message.status;
            message.status.advance(MessageStatus::Played);
            changed += usize::from(before != message.status);
        }
    }
    changed
}

enum ReadBound {
    Now(Option<String>),
    WhenLoaded,
}

fn read_bound(chat: &Chat) -> ReadBound {
    match newest_shared_message(chat) {
        Some(newest) => ReadBound::Now(Some(newest)),
        None if chat.last_message.is_none() => ReadBound::Now(None),
        None => ReadBound::WhenLoaded,
    }
}

fn chat_read_can_be_committed(
    window_focused: bool,
    application_active: bool,
    client_available: bool,
) -> bool {
    window_focused && application_active && client_available
}

fn chat_read_needs_resume(chat: &Chat, owed: bool) -> bool {
    owed || chat.unread_count > 0 || chat.manually_unread
}

fn read_is_allowed(
    window_focused: bool,
    application_active: bool,
    chat_visible: bool,
    is_from_me: bool,
) -> bool {
    window_focused && application_active && chat_visible && !is_from_me
}

fn notification_tag(jid: &str) -> String {
    let mut hash = 14_695_981_039_346_656_037u64;
    for byte in jid.as_bytes() {
        hash ^= u64::from(*byte);
        hash = hash.wrapping_mul(1_099_511_628_211);
    }
    format!("oxidezap-chat-{hash:016x}")
}

fn notification_chat_jid(chats: &[Arc<Chat>], tag: &str) -> Option<String> {
    chats
        .iter()
        .find(|chat| notification_tag(&chat.jid) == tag)
        .map(|chat| chat.jid.clone())
}

fn newest_shared_message(chat: &Chat) -> Option<String> {
    chat.messages
        .iter()
        .rev()
        .find(|message| message.system.is_none() && !is_local_id(&message.id))
        .map(|message| message.id.clone())
}

fn is_local_id(id: &str) -> bool {
    LOCAL_ID_PREFIXES
        .iter()
        .any(|prefix| id.starts_with(prefix))
}

const LOCAL_ID_PREFIXES: [&str; 2] = ["local_", "local_audio_"];

fn evict_stale_timelines(cache: &mut HashMap<String, MessageListCache>, keep: &str) {
    if cache.len() <= MAX_CACHED_TIMELINES {
        return;
    }
    let mut by_age: Vec<(usize, String)> = cache
        .iter()
        .filter(|(jid, _)| jid.as_str() != keep)
        .map(|(jid, rows)| (rows.build, jid.clone()))
        .collect();
    by_age.sort_unstable();
    for (_, jid) in by_age
        .into_iter()
        .take(cache.len().saturating_sub(MAX_CACHED_TIMELINES))
    {
        cache.remove(&jid);
    }
}

fn over_budget(held: usize, entries: usize) -> bool {
    entries >= MAX_DECODED_IMAGES || (held > DECODED_IMAGE_BUDGET && entries > MIN_DECODED_IMAGES)
}

fn slot_for_chat(rest: &[Arc<Chat>], chat: &Chat) -> usize {
    rest.iter()
        .position(|other| chats::chat_list_order(chat, other) == std::cmp::Ordering::Less)
        .unwrap_or(rest.len())
}

/// What a decoded image was decoded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cached {
    bytes: usize,
    format: gpui::ImageFormat,
    preview: bool,
    identity: usize,
}

type StickerValidation = (Cached, bool, Arc<Vec<u8>>);

fn timeline_may_page(visible: Option<&str>, anchored: Option<&str>, chat_jid: &str) -> bool {
    visible == Some(chat_jid) && anchored == Some(chat_jid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use oxidezap_core::fixtures;

    #[test]
    fn timeline_sync_and_eviction_preserve_active_chat() {
        let mut cache = HashMap::new();
        for i in 0..(MAX_CACHED_TIMELINES + 3) {
            let jid = format!("chat-{i}@s.whatsapp.net");
            let built = MessageListCache::new(&[fixtures::message("m1", &jid, "hi")], false, None);
            cache.insert(jid, built);
        }
        let keep = "chat-0@s.whatsapp.net";
        evict_stale_timelines(&mut cache, keep);
        assert_eq!(cache.len(), MAX_CACHED_TIMELINES);
        assert!(cache.contains_key(keep));

        let m1 = fixtures::message("m1", fixtures::PEER, "one");
        let m2 = fixtures::message("m2", fixtures::PEER, "two");
        let rows1 = MessageListCache::new(std::slice::from_ref(&m1), false, None);
        let rows2 = MessageListCache::new(&[m1, m2], false, None);
        let measured = MeasuredAgainst {
            language: crate::i18n::Language::English,
            rem: 16.0,
            width: 500.0,
        };
        assert_eq!(
            timeline_sync(None, fixtures::PEER, &rows1, measured),
            TimelineSync::Reset
        );
        let anchor = TimelineAnchor {
            jid: fixtures::PEER.into(),
            measured,
            rows: rows1,
        };
        assert_eq!(
            timeline_sync(Some(&anchor), fixtures::PEER, &anchor.rows, measured),
            TimelineSync::Nothing
        );
        assert_eq!(
            timeline_sync(Some(&anchor), fixtures::PEER, &rows2, measured),
            TimelineSync::Spliced {
                at: 3,
                removed: 0,
                added: 1
            }
        );
    }

    #[gpui::test]
    fn app_media_reveal_settled_and_transition_trackers_work_across_remounts(
        cx: &mut TestAppContext,
    ) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });

        app.update(cx, |app, cx| {
            // First presentation and immediate repaints stay revealing (not yet
            // settled) until MEDIA_FADE_MS elapses so images don't jump mid-fade.
            assert!(!app.media_reveal_settled("av-1"));
            assert!(!app.media_reveal_settled("av-1"));

            // Resetting tracker clears reveal state, and advancing past MEDIA_FADE_MS settles it.
            *app.media_reveal_tracker().borrow_mut() = MediaRevealTracker::new();
            let t0 = wacore::time::Instant::now();
            assert!(
                app.media_reveal_tracker()
                    .borrow_mut()
                    .mark_revealed_at("av-1", t0)
            );
            assert!(!app.media_reveal_tracker().borrow_mut().mark_revealed_at(
                "av-1",
                t0 + std::time::Duration::from_millis(crate::ui::motion::MEDIA_FADE_MS),
            ));

            // Transition trackers advance only on state key changes.
            assert_eq!(app.destination_transition(), (1, 1));
            assert_eq!(app.destination_transition(), (1, 1));
            app.destination = Destination::Communities;
            assert_eq!(app.destination_transition(), (2, 1));
            app.destination = Destination::Status;
            assert_eq!(app.destination_transition(), (3, -1));

            assert_eq!(app.settings_transition(cx), (1, 1));
            assert_eq!(app.settings_transition(cx), (1, 1));
        });
    }
}
