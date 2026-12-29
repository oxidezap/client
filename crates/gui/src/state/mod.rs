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
pub use forward::{ForwardGroup, ForwardPick};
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
pub use timeline_ctl::{is_sticker_reaction, sticker_reaction_payload};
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
            ..Default::default()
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

/// One message in one chat. Message ids repeat across chats —
/// every channel's posts are `ch-1`, `ch-2`, … — so anything
/// that remembers a message across a chat switch, above all a
/// video player and the start pending on its download, is
/// keyed by both halves or it can play one chat's video in
/// another chat's viewer.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub(super) struct MediaKey {
    chat: String,
    message_id: String,
}

impl MediaKey {
    pub(super) fn new(chat: impl Into<String>, message_id: impl Into<String>) -> Self {
        Self {
            chat: chat.into(),
            message_id: message_id.into(),
        }
    }

    pub(super) fn chat(&self) -> &str {
        &self.chat
    }

    pub(super) fn message_id(&self) -> &str {
        &self.message_id
    }
}

/// What a finished download is allowed to start playing. A
/// video's pending start names its chat as well as its
/// message, so a download that lands after switching to a
/// chat holding the same message id cannot start there.
#[derive(Clone, Debug, PartialEq, Eq)]
enum PendingMedia {
    Audio(String),
    Video(MediaKey),
}

impl PendingMedia {
    fn is_audio(&self, message_id: &str) -> bool {
        matches!(self, Self::Audio(id) if id == message_id)
    }

    fn is_video(&self, key: &MediaKey) -> bool {
        matches!(self, Self::Video(pending) if pending == key)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
enum ActiveMedia {
    #[default]
    None,
    Audio {
        message_id: String,
    },
    Video {
        key: MediaKey,
    },
}

impl ActiveMedia {
    fn is_audio(&self) -> bool {
        matches!(self, Self::Audio { .. })
    }

    fn message_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Audio { message_id } => Some(message_id),
            Self::Video { key } => Some(&key.message_id),
        }
    }

    fn video_key(&self) -> Option<&MediaKey> {
        match self {
            Self::Video { key } => Some(key),
            _ => None,
        }
    }

    fn is_playing(&self, id: &str) -> bool {
        self.message_id() == Some(id)
    }

    fn is_playing_video(&self, key: &MediaKey) -> bool {
        self.video_key() == Some(key)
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
        key: MediaKey,
    },
}

impl AudioHolder {
    fn message_id(&self) -> Option<&str> {
        match self {
            Self::None => None,
            Self::Note { message_id, .. } => Some(message_id),
            Self::VideoTrack { key } => Some(&key.message_id),
        }
    }

    fn video_key(&self) -> Option<&MediaKey> {
        match self {
            Self::VideoTrack { key } => Some(key),
            _ => None,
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
/// Inline sub-panel opened by the sidebar `+` action button or discovery CTA.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SidebarActionPanel {
    CreateChannel,
    NewChat,
    FindChannels,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CreateChannelEmojiTarget {
    Name,
    Description,
}

#[derive(Clone)]
pub enum CreateChannelAvatar {
    Photo {
        bytes: Vec<u8>,
        image: std::sync::Arc<gpui::Image>,
    },
    Emoji {
        emoji: String,
        color_hex: u32,
    },
}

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
    status_privacy_open: bool,
    status_privacy_generation: u64,
    status_privacy: Option<oxidezap_ipc::StatusPrivacyDto>,
    status_privacy_picker: Option<&'static str>,
    status_privacy_draft_jids: Vec<String>,
    status_privacy_search: String,
    status_privacy_search_input: Option<Entity<InputState>>,
    status_privacy_search_sub: Option<gpui::Subscription>,
    status_privacy_picker_scroll: gpui::ScrollHandle,
    chat_list_focus: FocusHandle,
    call_focus: FocusHandle,
    paste_preview_focus: FocusHandle,
    message_delete_focus: FocusHandle,
    root_focus: FocusHandle,
    keyboard_owner: Option<KeyboardOwner>,
    window_focused: bool,
    pending_unread: HashMap<String, status::PendingUnread>,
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
    owed_reads: HashMap<String, DeferredRead>,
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
    pending_media_request: Option<PendingMedia>,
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
    video_players: HashMap<MediaKey, VideoPlayer>,
    #[allow(dead_code)]
    video_update_task: Option<Task<()>>,
    decoded_images: RefCell<IndexMap<String, (Cached, RetainedImage)>>,
    sticker_validation: RefCell<IndexMap<String, StickerValidation>>,
    message_list_cache: RefCell<HashMap<String, MessageListCache>>,
    chat_list_cache: RefCell<Option<ChatListCache>>,
    chat_cache_version: std::cell::Cell<u64>,
    mobile_panel: MobilePanel,
    chat_filter: ChatFilter,
    labels: Vec<oxidezap_core::ChatLabel>,
    sender_avatars: HashMap<String, String>,
    /// Resolved raw phone numbers for `@lid` JIDs, filled by the daemon's
    /// local LID/PN cache.
    sender_phones: HashMap<String, String>,
    /// `@lid` JIDs asked about, and when. The daemon only
    /// answers hits, so a miss is indistinguishable from a
    /// request still in flight: the entry expires instead of
    /// hiding a number sync learns later for good.
    requested_sender_phones: HashMap<String, wacore::time::Instant>,
    contact_info: Option<ContactInfoState>,
    group_info: Option<GroupInfoState>,
    /// Identity source for chat-info drawers: each opening
    /// gets its own generation, so a reply can tell its
    /// drawer from a later opening of the same contact —
    /// the shape an account switch recreates exactly, where
    /// the JID alone matches the previous account's reply
    /// into the replacement drawer's common-group list.
    chat_info_generation: u64,
    new_list_modal_open: bool,
    new_list_input: Option<Entity<InputState>>,
    new_list_busy: bool,
    /// Bumped whenever the new-list dialog opens or closes, so a reply to a
    /// dismissed attempt cannot close or un-busy a reopened dialog.
    new_list_generation: u64,
    starred_view: Option<StarredView>,
    starred_generation: u64,
    leave_group_confirmation: Option<LeaveGroupConfirmation>,
    /// Identity source for confirmations: each prompt gets its own
    /// id, so a reply can tell its prompt from a later one for the
    /// same chat (Clear dismissed, Delete opened, same JID).
    confirmation_generation: u64,
    /// Clears whose ack is still in flight, by chat: what each
    /// may remove, plus the messages that arrived live while
    /// it runs. Arrival, not timestamp, decides those — a
    /// delayed message can carry an old sender timestamp and
    /// still be one WhatsApp kept.
    pending_clears: ClearLedger,
    collapsed_communities: HashSet<String>,
    reply_to: Option<ReplyDraft>,
    /// A jump target outside the loaded window: (chat, message).
    /// Older pages are chased until it lands or history runs out;
    /// navigating to another chat abandons it.
    pending_jump: Option<(String, String)>,
    edit_draft: Option<editing::EditDraft>,
    edit_revision: u64,
    edit_generation: u64,
    pending_edits: HashSet<(String, String)>,
    reaction_picker_for: Option<String>,
    reaction_details_for: Option<String>,
    delete_confirmation: Option<message_actions::DeleteConfirmation>,
    pending_message_actions: HashSet<(String, String)>,
    presence: PresenceRegistry,
    account_name: Option<String>,
    account_jid: Option<String>,
    account_lid: Option<String>,
    self_avatar_key: Option<String>,
    plugins: Entity<plugins_ctl::Plugins>,
    settings: Entity<settings::Settings>,
    destination: Destination,
    channel_info_open: bool,
    channel_info_desc_expanded: bool,
    new_community_open: bool,
    new_community_name_input: Option<Entity<InputState>>,
    new_community_desc_input: Option<Entity<InputState>>,
    new_community_busy: bool,
    /// Bumped whenever the new-community form opens or closes, so a
    /// reply to a dismissed attempt cannot close or un-busy a form
    /// reopened after it. Same guard as the new-list dialog.
    new_community_generation: u64,
    sidebar_action_panel: Option<SidebarActionPanel>,
    /// The same guard for the sidebar forms (create channel, new
    /// chat), which share one panel slot.
    sidebar_form_generation: u64,
    create_channel_name_input: Option<Entity<InputState>>,
    create_channel_desc_input: Option<Entity<InputState>>,
    create_channel_name_sub: Option<gpui::Subscription>,
    create_channel_status: Option<String>,
    create_channel_busy: bool,
    create_channel_avatar: Option<CreateChannelAvatar>,
    create_channel_emoji_for: Option<CreateChannelEmojiTarget>,
    create_channel_emoji_modal_open: bool,
    create_channel_emoji_draft: (Option<String>, usize),
    new_chat_phone_input: Option<Entity<InputState>>,
    new_chat_status: Option<String>,
    new_chat_busy: bool,
    recommended_channels: Vec<Chat>,
    discover_channels_loading: bool,
    discover_search_input: Option<Entity<InputState>>,
    discover_search_sub: Option<gpui::Subscription>,
    discover_search_debounce: Option<Task<()>>,
    discover_results: Vec<Chat>,
    discover_searching: bool,
    loading_channel_messages: HashSet<String>,
    /// Channels whose follow request is still unanswered.
    /// The local list only calls a channel followed once the
    /// daemon confirms, and this set keeps a second click
    /// from sending a second join meanwhile.
    following_channels: HashSet<String>,
    /// Where each channel's server-side paging stands: the
    /// initial fetch is one page, and scrolling to the top
    /// asks for the page before the oldest post held.
    channel_pages: HashMap<String, ChannelPage>,
    /// Identity source for channel fetches: each fetch gets
    /// its own generation, so a reply can tell itself from a
    /// later fetch of the same channel with the same cursor
    /// state — the shape an account switch, or an unfollow
    /// and reopen, recreates exactly.
    channel_fetch_generation: u64,
    /// Bumped only when the account view is cleared. Sidebar
    /// form generations also bump when a form is merely left,
    /// which is not the same event: a channel created for the
    /// previous account must not land in the next one, while
    /// one created after leaving the form still belongs here.
    account_epoch: u64,
    recommended_generation: u64,
    discover_generation: u64,
    preview_channel: Option<Arc<Chat>>,
    sidebar_width_override: Option<f32>,
    sidebar_resize_drag: Option<(f32, f32)>,
    media_hub_open: bool,
    /// `Some(jid)` scopes the hub to one conversation (contact/group info);
    /// `None` is the global hub from the nav rail.
    media_hub_chat: Option<String>,
    media_hub_tab: MediaHubTab,
    media_hub_sent_by: MediaSentBy,
    media_hub_sort_by: MediaSortBy,
    media_hub_search_open: bool,
    media_hub_search_input: Option<Entity<InputState>>,
    media_hub_search_sub: Option<gpui::Subscription>,
    media_hub_filter_open: bool,
    media_hub_selecting: bool,
    media_hub_selected: std::collections::BTreeSet<(String, String)>,
    media_hub_scroll: gpui::ScrollHandle,
    /// Shared media/docs/links pages fetched from the daemon, per
    /// (chat, tab): the gallery's older items, which the loaded
    /// timeline window does not contain.
    shared_media: HashMap<(String, MediaHubTab), SharedMediaPage>,
    /// Identity source for shared-media fetches: each request gets
    /// its own generation, so a reply that lands after its page was
    /// cleared (or a newer request replaced it) is dropped instead
    /// of recreating the page with rows from before the clear.
    shared_media_generation: u64,
    /// `(chat, message)` pairs deleted in this window, under
    /// every spelling the chat is known by. A shared page
    /// fetched before the deletion can still land after it;
    /// without the tombstone its copy of the deleted item
    /// resurfaces in the gallery, whose rows are exactly
    /// the items the timeline no longer holds.
    deleted_shared_messages: HashSet<(String, String)>,
    /// Star state this window has set or heard for messages the
    /// timeline may not hold, seeded from the persisted flag a
    /// shared-media page carries when it lands. Without the
    /// record a gallery item older than the timeline could be
    /// starred but never unstarred: the menu kept offering
    /// "Star". One record per message, written under every known
    /// PN/LID spelling of its chat at once, so no spelling can
    /// keep a stale value.
    stars: StarState,
    destination_selections: HashMap<&'static str, Option<String>>,
    status_pane: StatusPane,
    status_reply: Option<status::StatusReply>,
    status_post: Option<status::StatusPost>,
    status_muted: HashSet<String>,
    forward_selection: Option<std::collections::BTreeSet<String>>,
    forward_selection_source: Option<String>,
    forward_selection_focus: FocusHandle,
    forward_pick: Option<forward::ForwardPick>,
    /// Partial-forward progress kept outside the picker, so
    /// closing it and forwarding the same selection again
    /// resumes instead of resending what already landed.
    forward_resume: Option<forward::ForwardResume>,
    sticker_pack_info: Option<StickerPackInfoModal>,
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

/// How long a phone lookup that heard nothing back stays
/// unasked. Long enough that a redraw cannot spam the
/// daemon, short enough that a number sync learns after an
/// early miss shows on a later redraw.
const SENDER_PHONE_RETRY_AFTER: std::time::Duration = std::time::Duration::from_secs(15);

/// Whether a sender-phone lookup may go out in this state.
/// The lookup reads the daemon's local LID/PN store, so it
/// needs the daemon attached, not WhatsApp reachable:
/// saved history read offline still shows its numbers.
fn sender_phone_lookup_allowed(state: &AppState) -> bool {
    matches!(
        state,
        AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
    )
}

/// Whether an earlier unanswered lookup is still fresh
/// enough to suppress asking again.
fn sender_phone_request_is_fresh(age: Option<std::time::Duration>) -> bool {
    age.is_some_and(|age| age < SENDER_PHONE_RETRY_AFTER)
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

    pub fn self_avatar_key(&self) -> Option<&str> {
        self.self_avatar_key.as_deref()
    }

    pub fn demand_self_avatar(&mut self) {
        let mut demanded = false;
        let own_chat = self
            .chats
            .iter()
            .find(|c| self.is_own_number(&c.jid))
            .cloned();
        if let Some(chat) = &own_chat {
            if chat.avatar_cache_key.is_some() || matches!(self.app_state, AppState::Connected) {
                self.avatar_manager
                    .demand_chat(&crate::session::avatar::ChatDemand {
                        jid: chat.jid.clone(),
                        picture_id: chat.avatar_picture_id.clone(),
                        cache_key: chat.avatar_cache_key.clone(),
                    });
                demanded = true;
            }
            if self.self_avatar_key.is_none() && chat.avatar_cache_key.is_some() {
                self.self_avatar_key = chat.avatar_cache_key.clone();
            }
        }
        // Only issue a network demand for the bare PN once connected so startup
        // while Connecting doesn't trigger a 300s failure cooldown.
        if matches!(self.app_state, AppState::Connected)
            && let Some(raw) = self.account_jid.clone()
        {
            let bare = bare_jid(&raw);
            let own_jid_str = own_chat.as_ref().map(|c| c.jid.as_str());
            if own_jid_str != Some(bare.as_str()) {
                self.avatar_manager
                    .demand_chat(&crate::session::avatar::ChatDemand {
                        jid: bare,
                        picture_id: None,
                        cache_key: self.self_avatar_key.clone(),
                    });
                demanded = true;
            }
        }
        if demanded && let Some(session) = &self.client {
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
                        if app.account_jid != jid || app.account_lid != lid {
                            app.self_avatar_key = None;
                        }
                        app.account_name = account.as_ref().and_then(|a| a.name.clone());
                        app.account_jid = jid;
                        app.account_lid = lid;
                        app.demand_self_avatar();
                        cx.notify();
                    }),
                    FromDaemon::Avatar { jid, key } => entity.update(cx, |app, cx| {
                        app.last_avatar_window_fingerprint = None;
                        app.avatar_manager.on_avatar_ready(&jid, &key);
                        let is_own = app.is_own_number(&jid);
                        let mut changed = false;
                        if key.is_empty() {
                            changed |= app.sender_avatars.remove(&jid).is_some();
                        } else if app.sender_avatars.get(&jid).map(String::as_str)
                            != Some(key.as_str())
                        {
                            app.sender_avatars.insert(jid.clone(), key.clone());
                            changed = true;
                        }
                        if is_own && app.self_avatar_key.as_deref() != Some(key.as_str()) {
                            app.self_avatar_key = (!key.is_empty()).then(|| key.clone());
                            changed = true;
                        }
                        if is_own {
                            let own_indices: Vec<usize> = app
                                .chats
                                .iter()
                                .enumerate()
                                .filter(|(_, c)| app.is_own_number(&c.jid))
                                .map(|(i, _)| i)
                                .collect();
                            for &i in &own_indices {
                                Arc::make_mut(&mut app.chats[i]).ready_avatar(key.clone());
                                changed = true;
                            }
                            if !own_indices.is_empty() {
                                app.invalidate_chat_cache();
                            }
                        } else if let Some(chat) = app.find_chat_mut(&jid) {
                            chat.ready_avatar(key.clone());
                            app.invalidate_chat_cache();
                            changed = true;
                        }
                        for chat in app
                            .recommended_channels
                            .iter_mut()
                            .chain(app.discover_results.iter_mut())
                            .filter(|c| c.jid == jid)
                        {
                            chat.ready_avatar(key.clone());
                            changed = true;
                        }
                        if let Some(preview) = app.preview_channel.as_mut()
                            && preview.jid == jid
                        {
                            Arc::make_mut(preview).ready_avatar(key.clone());
                            changed = true;
                        }
                        if changed {
                            cx.notify();
                        }
                    }),
                    FromDaemon::AvatarLoaded => entity.update(cx, |_app, cx| cx.notify()),
                    FromDaemon::AvatarFailed { jid, retryable } => entity.update(cx, |app, _cx| {
                        app.last_avatar_window_fingerprint = None;
                        app.avatar_manager.on_avatar_failed(&jid, retryable);
                    }),
                    FromDaemon::PhonesResolved { mappings } => entity.update(cx, |app, cx| {
                        let mut changed = false;
                        for (raw_jid, phone) in mappings {
                            let bare = bare_jid(&raw_jid);
                            app.requested_sender_phones.remove(&bare);
                            if app.sender_phones.get(&bare).map(String::as_str)
                                != Some(phone.as_str())
                            {
                                app.sender_phones.insert(bare, phone);
                                changed = true;
                            }
                        }
                        if changed {
                            cx.notify();
                        }
                    }),
                    FromDaemon::Messages {
                        generation,
                        jid,
                        messages,
                        next,
                    } => entity.update(cx, |app, cx| {
                        if app.pages.read(cx).accepts_timeline(&jid, generation) {
                            app.apply_message_page(jid, messages, next, cx);
                        }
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
                    FromDaemon::PageLost {
                        jid,
                        archived,
                        generation,
                    } => entity.update(cx, |app, cx| {
                        if jid
                            .as_deref()
                            .is_some_and(|j| !app.pages.read(cx).accepts_timeline(j, generation))
                        {
                            return;
                        }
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
            status_privacy_open: false,
            status_privacy_generation: 0,
            status_privacy: None,
            status_privacy_picker: None,
            status_privacy_draft_jids: Vec::new(),
            status_privacy_search: String::new(),
            status_privacy_search_input: None,
            status_privacy_search_sub: None,
            status_privacy_picker_scroll: gpui::ScrollHandle::new(),
            chat_list_focus: cx.focus_handle(),
            call_focus: cx.focus_handle(),
            paste_preview_focus: cx.focus_handle(),
            message_delete_focus: cx.focus_handle(),
            root_focus: cx.focus_handle(),
            keyboard_owner: None,
            window_focused: false,
            pending_unread: HashMap::new(),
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
            owed_reads: HashMap::new(),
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
            labels: Vec::new(),
            sender_avatars: HashMap::new(),
            sender_phones: HashMap::new(),
            requested_sender_phones: HashMap::new(),
            contact_info: None,
            group_info: None,
            chat_info_generation: 0,
            new_list_modal_open: false,
            new_list_input: None,
            new_list_busy: false,
            new_list_generation: 0,
            starred_view: None,
            starred_generation: 0,
            leave_group_confirmation: None,
            confirmation_generation: 0,
            pending_clears: ClearLedger::default(),
            collapsed_communities: HashSet::new(),
            reply_to: None,
            pending_jump: None,
            edit_draft: None,
            edit_revision: 0,
            edit_generation: 0,
            pending_edits: HashSet::new(),
            reaction_picker_for: None,
            reaction_details_for: None,
            delete_confirmation: None,
            pending_message_actions: HashSet::new(),
            presence: PresenceRegistry::new(),
            account_name: None,
            account_jid: None,
            account_lid: None,
            self_avatar_key: None,
            plugins: cx.new(|_| plugins_ctl::Plugins::new()),
            settings: cx.new(|_| settings::Settings::new()),
            destination: Destination::default(),
            channel_info_open: false,
            channel_info_desc_expanded: false,
            new_community_open: false,
            new_community_name_input: None,
            new_community_desc_input: None,
            new_community_busy: false,
            new_community_generation: 0,
            sidebar_action_panel: None,
            sidebar_form_generation: 0,
            create_channel_name_input: None,
            create_channel_desc_input: None,
            create_channel_name_sub: None,
            create_channel_status: None,
            create_channel_busy: false,
            create_channel_avatar: None,
            create_channel_emoji_for: None,
            create_channel_emoji_modal_open: false,
            create_channel_emoji_draft: (None, 0),
            new_chat_phone_input: None,
            new_chat_status: None,
            new_chat_busy: false,
            recommended_channels: Vec::new(),
            discover_channels_loading: false,
            discover_search_input: None,
            discover_search_sub: None,
            discover_search_debounce: None,
            discover_results: Vec::new(),
            discover_searching: false,
            loading_channel_messages: HashSet::new(),
            following_channels: HashSet::new(),
            channel_pages: HashMap::new(),
            channel_fetch_generation: 0,
            account_epoch: 0,
            recommended_generation: 0,
            discover_generation: 0,
            preview_channel: None,
            sidebar_width_override: None,
            sidebar_resize_drag: None,
            media_hub_open: false,
            media_hub_chat: None,
            media_hub_tab: MediaHubTab::Media,
            media_hub_sent_by: MediaSentBy::All,
            media_hub_sort_by: MediaSortBy::Newest,
            media_hub_search_open: false,
            media_hub_search_input: None,
            media_hub_search_sub: None,
            media_hub_filter_open: false,
            media_hub_selecting: false,
            media_hub_selected: std::collections::BTreeSet::new(),
            media_hub_scroll: gpui::ScrollHandle::new(),
            shared_media: HashMap::new(),
            shared_media_generation: 0,
            deleted_shared_messages: HashSet::new(),
            stars: StarState::default(),
            destination_selections: HashMap::new(),
            status_pane: StatusPane::default(),
            status_reply: None,
            status_post: None,
            status_muted: HashSet::new(),
            forward_selection: None,
            forward_selection_source: None,
            forward_selection_focus: cx.focus_handle(),
            forward_pick: None,
            forward_resume: None,
            sticker_pack_info: None,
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
        .with_sidebar_width(self.sidebar_width_override.map(Pixels::from))
    }

    pub fn is_resizing_sidebar(&self) -> bool {
        self.sidebar_resize_drag.is_some()
    }

    pub fn begin_sidebar_resize(
        &mut self,
        start_x: Pixels,
        current_width: Pixels,
        cx: &mut Context<Self>,
    ) {
        self.sidebar_resize_drag = Some((f32::from(start_x), f32::from(current_width)));
        cx.notify();
    }

    pub fn update_sidebar_resize(
        &mut self,
        current_x: Pixels,
        min_w: f32,
        max_w: f32,
        cx: &mut Context<Self>,
    ) {
        let Some((start_x, start_w)) = self.sidebar_resize_drag else {
            return;
        };
        let next = (start_w + (f32::from(current_x) - start_x)).clamp(min_w, max_w);
        if self.sidebar_width_override != Some(next) {
            self.sidebar_width_override = Some(next);
            cx.notify();
        }
    }

    pub fn end_sidebar_resize(&mut self, cx: &mut Context<Self>) {
        if self.sidebar_resize_drag.take().is_some() {
            cx.notify();
        }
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

    pub fn open_new_community(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).placeholder("Community name"));
        name.update(cx, |state, cx| state.focus(window, cx));
        self.new_community_name_input = Some(name);
        self.new_community_desc_input =
            Some(cx.new(|cx| InputState::new(window, cx).placeholder("Description (optional)")));
        self.new_community_busy = false;
        self.new_community_generation = self.new_community_generation.wrapping_add(1);
        self.new_community_open = true;
        cx.notify();
    }

    pub fn close_new_community(&mut self, cx: &mut Context<Self>) {
        self.new_community_open = false;
        self.new_community_name_input = None;
        self.new_community_desc_input = None;
        self.new_community_busy = false;
        self.new_community_generation = self.new_community_generation.wrapping_add(1);
        cx.notify();
    }

    pub fn new_community_name_input(&self) -> Option<&Entity<InputState>> {
        self.new_community_name_input.as_ref()
    }

    pub fn new_community_desc_input(&self) -> Option<&Entity<InputState>> {
        self.new_community_desc_input.as_ref()
    }

    pub fn is_new_community_busy(&self) -> bool {
        self.new_community_busy
    }

    pub fn submit_new_community(&mut self, cx: &mut Context<Self>) {
        if self.new_community_busy {
            return;
        }
        let name = self
            .new_community_name_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let description = self
            .new_community_desc_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .filter(|d| !d.is_empty());
        let Some(client) = &self.client else {
            self.notify_user(
                "Could not create community: not connected to the daemon.",
                notices::Tone::Problem,
                cx,
            );
            cx.notify();
            return;
        };
        self.new_community_busy = true;
        cx.notify();
        let generation = self.new_community_generation;
        let epoch = self.account_epoch;
        let reply = client.create_community(name.clone(), description);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                if app.account_epoch != epoch {
                    return;
                }
                if app.new_community_generation != generation {
                    // Dismissed (and maybe reopened) in flight: report
                    // the outcome, never touch the newer form.
                    match res {
                        Ok(Ok(())) => app.notify_user(
                            format!("Community \"{name}\" created"),
                            notices::Tone::Info,
                            cx,
                        ),
                        Ok(Err(err)) => app.notify_user(
                            notices::what_went_wrong("Could not create community", &err),
                            notices::Tone::Problem,
                            cx,
                        ),
                        Err(_) => app.notify_user(
                            "Could not create community: the daemon did not respond.",
                            notices::Tone::Problem,
                            cx,
                        ),
                    }
                    cx.notify();
                    return;
                }
                app.new_community_busy = false;
                match res {
                    Ok(Ok(())) => {
                        app.close_new_community(cx);
                        app.notify_user(
                            format!("Community \"{name}\" created"),
                            notices::Tone::Info,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        app.notify_user(
                            notices::what_went_wrong("Could not create community", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    Err(_) => {
                        app.notify_user(
                            "Could not create community: the daemon did not respond.",
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn sidebar_action_panel(&self) -> Option<SidebarActionPanel> {
        self.sidebar_action_panel
    }

    pub fn create_channel_name_input(&self) -> Option<&Entity<InputState>> {
        self.create_channel_name_input.as_ref()
    }

    pub fn create_channel_desc_input(&self) -> Option<&Entity<InputState>> {
        self.create_channel_desc_input.as_ref()
    }

    pub fn create_channel_status(&self) -> Option<&str> {
        self.create_channel_status.as_deref()
    }

    pub fn is_create_channel_busy(&self) -> bool {
        self.create_channel_busy
    }

    pub fn create_channel_avatar(&self) -> Option<&CreateChannelAvatar> {
        self.create_channel_avatar.as_ref()
    }

    pub fn create_channel_emoji_for(&self) -> Option<CreateChannelEmojiTarget> {
        self.create_channel_emoji_for
    }

    pub fn is_create_channel_emoji_modal_open(&self) -> bool {
        self.create_channel_emoji_modal_open
    }

    pub fn create_channel_emoji_draft(&self) -> (Option<&str>, usize) {
        (
            self.create_channel_emoji_draft.0.as_deref(),
            self.create_channel_emoji_draft.1,
        )
    }

    pub fn toggle_create_channel_emoji_picker(
        &mut self,
        target: CreateChannelEmojiTarget,
        cx: &mut Context<Self>,
    ) {
        self.create_channel_emoji_for = if self.create_channel_emoji_for == Some(target) {
            None
        } else {
            Some(target)
        };
        cx.notify();
    }

    pub fn insert_create_channel_emoji(
        &mut self,
        target: CreateChannelEmojiTarget,
        emoji: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = match target {
            CreateChannelEmojiTarget::Name => self.create_channel_name_input.clone(),
            CreateChannelEmojiTarget::Description => self.create_channel_desc_input.clone(),
        };
        if let Some(input) = input {
            input.update(cx, |state, cx| {
                let current = state.value().to_string();
                state.set_value(format!("{current}{emoji}"), window, cx);
                state.focus(window, cx);
            });
        }
        self.create_channel_emoji_for = None;
        cx.notify();
    }

    pub fn open_create_channel_emoji_modal(&mut self, cx: &mut Context<Self>) {
        self.create_channel_emoji_for = None;
        self.create_channel_emoji_modal_open = true;
        if let Some(CreateChannelAvatar::Emoji { emoji, .. }) = &self.create_channel_avatar {
            self.create_channel_emoji_draft.0 = Some(emoji.clone());
        }
        cx.notify();
    }

    pub fn close_create_channel_emoji_modal(&mut self, cx: &mut Context<Self>) {
        self.create_channel_emoji_modal_open = false;
        cx.notify();
    }

    pub fn set_create_channel_emoji_draft_color(
        &mut self,
        color_ix: usize,
        cx: &mut Context<Self>,
    ) {
        self.create_channel_emoji_draft.1 = color_ix;
        cx.notify();
    }

    pub fn set_create_channel_emoji_draft_emoji(&mut self, emoji: String, cx: &mut Context<Self>) {
        self.create_channel_emoji_draft.0 = Some(emoji);
        cx.notify();
    }

    pub fn confirm_create_channel_emoji_modal(&mut self, color_hex: u32, cx: &mut Context<Self>) {
        if let Some(emoji) = self.create_channel_emoji_draft.0.clone() {
            self.create_channel_avatar = Some(CreateChannelAvatar::Emoji { emoji, color_hex });
            self.create_channel_emoji_modal_open = false;
            cx.notify();
        }
    }

    pub fn choose_create_channel_photo(&mut self, cx: &mut Context<Self>) {
        let generation = self.sidebar_form_generation;
        let epoch = self.account_epoch;
        let chosen = crate::platform::picker::choose_category(
            cx,
            crate::platform::picker::AttachmentCategory::PhotosVideos,
        );
        cx.spawn(async move |app, cx| {
            let chosen = chosen.await;
            let _ = app.update(cx, |this, cx| {
                if this.account_epoch != epoch
                    || this.sidebar_form_generation != generation
                    || this.sidebar_action_panel != Some(SidebarActionPanel::CreateChannel)
                {
                    return;
                }
                if let Ok(chosen) = chosen
                    && let Some(file) = chosen
                        .files
                        .into_iter()
                        .find(|f| matches!(f.kind, oxidezap_core::OutgoingMedia::Image))
                    && let Some(fmt) = crate::utils::mime_to_image_format(&file.mime_type)
                {
                    let image = Arc::new(gpui::Image::from_bytes(fmt, file.bytes.clone()));
                    this.create_channel_avatar = Some(CreateChannelAvatar::Photo {
                        bytes: file.bytes,
                        image,
                    });
                    cx.notify();
                }
            });
        })
        .detach();
    }

    pub fn new_chat_phone_input(&self) -> Option<&Entity<InputState>> {
        self.new_chat_phone_input.as_ref()
    }

    pub fn new_chat_status(&self) -> Option<&str> {
        self.new_chat_status.as_deref()
    }

    pub fn is_new_chat_busy(&self) -> bool {
        self.new_chat_busy
    }

    pub fn open_create_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_discovery();
        let name_input = self
            .create_channel_name_input
            .get_or_insert_with(|| {
                cx.new(|cx| InputState::new(window, cx).placeholder("Channel name"))
            })
            .clone();
        if self.create_channel_name_sub.is_none() {
            let sub = cx.subscribe(
                &name_input,
                |_, _, _: &gpui_component::input::InputEvent, cx| {
                    cx.notify();
                },
            );
            self.create_channel_name_sub = Some(sub);
        }
        self.create_channel_desc_input.get_or_insert_with(|| {
            cx.new(|cx| {
                InputState::new(window, cx).placeholder(
                    "Describe your channel. Include information to help people understand what your channel is about.",
                )
            })
        });
        name_input.update(cx, |input, cx| input.set_value("", window, cx));
        if let Some(desc) = &self.create_channel_desc_input {
            desc.update(cx, |input, cx| input.set_value("", window, cx));
        }
        self.create_channel_status = None;
        self.create_channel_busy = false;
        self.create_channel_avatar = None;
        self.create_channel_emoji_for = None;
        self.create_channel_emoji_modal_open = false;
        self.create_channel_emoji_draft = (None, 0);
        self.sidebar_form_generation = self.sidebar_form_generation.wrapping_add(1);
        self.sidebar_action_panel = Some(SidebarActionPanel::CreateChannel);
        name_input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    pub fn open_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reset_discovery();
        let phone_input = self
            .new_chat_phone_input
            .get_or_insert_with(|| {
                cx.new(|cx| {
                    InputState::new(window, cx).placeholder("Phone number with country code")
                })
            })
            .clone();
        phone_input.update(cx, |input, cx| input.set_value("", window, cx));
        self.new_chat_status = None;
        self.new_chat_busy = false;
        self.sidebar_form_generation = self.sidebar_form_generation.wrapping_add(1);
        self.sidebar_action_panel = Some(SidebarActionPanel::NewChat);
        phone_input.update(cx, |input, cx| input.focus(window, cx));
        cx.notify();
    }

    /// Direct conversations suitable for quick selection in the New Chat panel.
    pub fn direct_contact_choices(&self) -> Vec<(String, String, Option<String>)> {
        self.chats
            .iter()
            .filter(|chat| {
                !chat.is_group
                    && !chat.is_status
                    && !chat.jid.ends_with("@newsletter")
                    && !self.is_own_number(&chat.jid)
            })
            .take(30)
            .map(|chat| {
                (
                    chat.jid.clone(),
                    chat.name.clone(),
                    chat.avatar_cache_key.clone(),
                )
            })
            .collect()
    }

    fn invalidate_chat_pages(&mut self, jid: &str, cx: &mut App) {
        self.forget_chat_paging(&[jid.to_owned()], cx);
        self.channel_pages.remove(jid);
        self.loading_channel_messages.remove(jid);
        self.owed_reads.remove(jid);
        if self
            .pending_jump
            .as_ref()
            .is_some_and(|(chat, _)| chat == jid)
        {
            self.pending_jump = None;
        }
    }

    pub fn close_sidebar_action_panel(&mut self, cx: &mut Context<Self>) {
        self.sidebar_form_generation = self.sidebar_form_generation.wrapping_add(1);
        self.sidebar_action_panel = None;
        self.create_channel_status = None;
        self.create_channel_busy = false;
        self.create_channel_emoji_for = None;
        self.create_channel_emoji_modal_open = false;
        self.new_chat_status = None;
        self.new_chat_busy = false;
        self.create_channel_avatar = None;
        self.reset_discovery();
        cx.notify();
    }

    fn reset_discovery(&mut self) {
        self.discover_generation = self.discover_generation.wrapping_add(1);
        self.discover_search_debounce = None;
        self.discover_results.clear();
        self.discover_searching = false;
    }

    pub fn recommended_channels(&self) -> &[Chat] {
        &self.recommended_channels
    }

    pub fn discover_channels_loading(&self) -> bool {
        self.discover_channels_loading
    }

    pub fn discovery_rows(&self, query_active: bool) -> &[Chat] {
        if query_active {
            &self.discover_results
        } else {
            &self.recommended_channels
        }
    }

    pub fn discover_search_input(&self) -> Option<&Entity<InputState>> {
        self.discover_search_input.as_ref()
    }

    pub fn is_discover_searching(&self) -> bool {
        self.discover_searching
    }

    pub fn demand_avatars_for_channels(&mut self) {
        let demands: Vec<crate::session::avatar::ChatDemand> = self
            .chats
            .iter()
            .map(std::sync::Arc::as_ref)
            .filter(|c| c.jid.ends_with("@newsletter"))
            .chain(self.recommended_channels.iter())
            .chain(self.discover_results.iter())
            .map(|chat| crate::session::avatar::ChatDemand {
                jid: chat.jid.clone(),
                picture_id: chat.avatar_picture_id.clone(),
                cache_key: chat.avatar_cache_key.clone(),
            })
            .collect();
        if demands.is_empty() {
            return;
        }
        self.avatar_manager.demand_chats_windowed(&demands, &[]);
        if let Some(session) = &self.client {
            self.avatar_manager.flush_demands(session);
        }
    }

    pub fn load_recommended_channels(&mut self, cx: &mut Context<Self>) {
        if self.discover_channels_loading {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        self.discover_channels_loading = true;
        self.recommended_generation = self.recommended_generation.wrapping_add(1);
        let generation = self.recommended_generation;
        let reply = client.discover_channels(None, None, 20);
        cx.notify();
        cx.spawn(async move |app, cx| {
            let outcome = reply.await;
            let _ = app.update(cx, |this, cx| {
                if this.recommended_generation != generation {
                    // A newer request (or a new account) owns
                    // the list and its loading flag now.
                    return;
                }
                this.discover_channels_loading = false;
                if let Ok(Ok(channels)) = outcome {
                    this.recommended_channels = channels;
                    this.demand_avatars_for_channels();
                    let top: Vec<oxidezap_core::Chat> =
                        this.recommended_channels.iter().take(15).cloned().collect();
                    for ch in &top {
                        this.demand_avatar_for_chat(ch);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn open_find_channels(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use gpui_component::input::InputEvent;
        let input = match self.discover_search_input.clone() {
            Some(existing) => existing,
            None => {
                let entity = cx.new(|cx| InputState::new(window, cx).placeholder("Search"));
                self.discover_search_sub = Some(cx.subscribe(
                    &entity,
                    |this: &mut Self, input: Entity<InputState>, event: &InputEvent, cx| match event
                    {
                        InputEvent::Change => {
                            this.reset_discovery();
                            cx.notify();
                            if input.read(cx).value().trim().is_empty() {
                                return;
                            }
                            this.discover_searching = true;
                            this.discover_search_debounce =
                                Some(cx.spawn(async move |app: WeakEntity<Self>, cx| {
                                    cx.background_executor()
                                        .timer(std::time::Duration::from_millis(250))
                                        .await;
                                    let _ = app.update(cx, |this, cx| {
                                        this.search_discover_channels(cx);
                                    });
                                }));
                        }
                        InputEvent::PressEnter { .. } => {
                            this.discover_search_debounce = None;
                            this.search_discover_channels(cx);
                        }
                        _ => {}
                    },
                ));
                self.discover_search_input = Some(entity.clone());
                entity
            }
        };
        input.update(cx, |state, cx| state.set_value("", window, cx));
        self.close_sidebar_action_panel(cx);
        self.sidebar_action_panel = Some(SidebarActionPanel::FindChannels);
        if self.recommended_channels.is_empty() && !self.discover_channels_loading {
            self.load_recommended_channels(cx);
        } else {
            self.demand_avatars_for_channels();
        }
        input.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn search_discover_channels(&mut self, cx: &mut Context<Self>) {
        let query = self
            .discover_search_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .filter(|q| !q.is_empty());
        self.reset_discovery();
        cx.notify();
        let (Some(client), Some(query)) = (&self.client, query) else {
            return;
        };
        self.discover_searching = true;
        let generation = self.discover_generation;
        let reply = client.discover_channels(Some(query), None, 25);
        cx.spawn(async move |app, cx| {
            let outcome = reply.await;
            let _ = app.update(cx, |this, cx| {
                if this.discover_generation != generation {
                    // A newer search (or a new account) owns
                    // the results and the searching flag now:
                    // an older query landing last must not
                    // overwrite them.
                    return;
                }
                this.discover_searching = false;
                if let Ok(Ok(channels)) = outcome {
                    this.discover_results = channels;
                    this.demand_avatars_for_channels();
                    let top: Vec<oxidezap_core::Chat> =
                        this.discover_results.iter().take(15).cloned().collect();
                    for ch in &top {
                        this.demand_avatar_for_chat(ch);
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Whether a follow of this channel is still unanswered,
    /// so its button can say so instead of offering Follow
    /// again.
    pub fn is_following_channel(&self, jid: &str) -> bool {
        self.following_channels.contains(jid)
    }

    /// Follow a channel, applying it locally only once the
    /// daemon confirms: a refused or undelivered join used
    /// to mark the channel followed, drop it from discovery
    /// and list it anyway, with nothing rolling that back or
    /// reporting the failure — the session's stored follow
    /// state never moved. Mirrors unfollow, whose row goes
    /// only on the daemon's ack.
    pub fn follow_channel(&mut self, chat: Chat, cx: &mut Context<Self>) {
        let jid = chat.jid.clone();
        if self.following_channels.contains(&jid) {
            return;
        }
        let Some(client) = &self.client else {
            self.notify_user(
                "Could not follow channel: not connected to the daemon.",
                notices::Tone::Problem,
                cx,
            );
            cx.notify();
            return;
        };
        self.following_channels.insert(jid.clone());
        let epoch = self.account_epoch;
        let reply = client.join_channel(jid.clone());
        cx.notify();
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                if app.account_epoch != epoch {
                    // Joined under the previous account: its
                    // channel, pending mark and toast are not
                    // this account's to touch.
                    return;
                }
                app.following_channels.remove(&jid);
                match res {
                    Ok(Ok(())) => {
                        // The preview is where a page landing
                        // while the join was pending put its
                        // posts; installing the click-time
                        // snapshot over it dropped that first
                        // page while the paging cursor stayed
                        // advanced past it.
                        let preview = app
                            .preview_channel
                            .take_if(|preview| preview.jid == jid)
                            .map(|preview| (*preview).clone());
                        app.recommended_channels.retain(|c| c.jid != jid);
                        app.discover_results.retain(|c| c.jid != jid);
                        app.merge_chats(vec![followed_chat(chat, preview)], cx);
                        app.invalidate_message_cache(&jid, cx);
                        app.invalidate_chat_cache();
                    }
                    Ok(Err(err)) => {
                        app.notify_user(
                            notices::what_went_wrong("Could not follow channel", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    Err(_) => {
                        app.notify_user(
                            "Could not follow channel: the daemon did not respond.",
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn is_loading_channel_messages(&self, jid: &str) -> bool {
        self.loading_channel_messages.contains(jid)
    }

    pub fn open_unfollowed_channel(
        &mut self,
        channel: Chat,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let jid = channel.jid.clone();
        self.demand_avatar_for_chat(&channel);
        self.preview_channel = Some(Arc::new(channel));
        self.selected_chat = Some(jid.clone());
        self.destination_selections
            .insert(Destination::Channels.id(), Some(jid.clone()));
        self.channel_info_open = false;
        self.search
            .update(cx, |search, cx| search.close_unless_about(&jid, cx));
        if self.viewer.read(cx).jid().is_some_and(|open| open != jid) {
            self.stop_viewer_playback(cx);
        }
        self.viewer
            .update(cx, |viewer, cx| viewer.close_unless_about(&jid, cx));
        self.navigate_to_chat();
        self.invalidate_message_cache(&jid, cx);
        cx.notify();

        self.fetch_channel_messages(jid, None, true, cx);
    }

    /// Fetch one page of a channel's posts from the server:
    /// the newest page when `before` is `None`, otherwise the
    /// page before that server id. One fetch per channel at a
    /// time, and a reply lands only if it is still the fetch
    /// the channel is waiting for, generation included: an
    /// account switch clears the page state, but reopening
    /// the same channel recreates the identical cursor state,
    /// so the cursor alone cannot fence a previous account's
    /// reply out of the new account's view.
    fn fetch_channel_messages(
        &mut self,
        jid: String,
        before: Option<u64>,
        scroll_to_end: bool,
        cx: &mut Context<Self>,
    ) {
        if matches!(
            self.channel_pages.get(&jid),
            Some(ChannelPage::Loading { .. })
        ) {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let resume = match (before, self.channel_pages.get(&jid)) {
            (None, Some(ChannelPage::More { oldest } | ChannelPage::Failed { oldest })) => {
                Some(*oldest)
            }
            _ => None,
        };
        self.channel_fetch_generation = self.channel_fetch_generation.wrapping_add(1);
        let generation = self.channel_fetch_generation;
        let loading = ChannelPage::Loading {
            before,
            resume,
            generation,
        };
        self.channel_pages.insert(jid.clone(), loading);
        self.loading_channel_messages.insert(jid.clone());
        let reply = client.load_channel_messages(jid.clone(), CHANNEL_PAGE_SIZE, before);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let outcome = reply.await;
            let _ = entity.update(cx, |this, cx| {
                if !channel_reply_is_current(this.channel_pages.get(&jid), &loading) {
                    return;
                }
                this.loading_channel_messages.remove(&jid);
                match outcome {
                    Ok(Ok(messages)) => {
                        let fetched = messages.len();
                        let oldest = messages
                            .iter()
                            .filter_map(|message| message.channel_server_id)
                            .min();
                        let page = channel_page_after(fetched, CHANNEL_PAGE_SIZE, oldest, before);
                        let page = match (page, resume) {
                            (ChannelPage::More { oldest }, Some(resume)) => ChannelPage::More {
                                oldest: oldest.min(resume),
                            },
                            (page, _) => page,
                        };
                        // A page that lands nowhere — the
                        // preview was replaced while it was in
                        // flight — must not advance the cursor
                        // past posts nobody holds; it fails
                        // like a fetch that never arrived, so
                        // reopening asks for it again.
                        if this.find_chat(&jid).is_none() {
                            this.channel_page_failed(&jid, before, resume);
                        } else {
                            this.channel_pages.insert(jid.clone(), page);
                            if let Some(chat) = this.find_chat_mut(&jid) {
                                for msg in messages {
                                    if let Some(existing) =
                                        chat.messages.iter_mut().find(|m| m.id == msg.id)
                                    {
                                        if !msg.reactions.is_empty() {
                                            existing.reactions = msg.reactions;
                                        }
                                        if msg.views_count.is_some() {
                                            existing.views_count = msg.views_count;
                                        }
                                        if existing.link_preview.is_none()
                                            && msg.link_preview.is_some()
                                        {
                                            existing.link_preview = msg.link_preview;
                                        }
                                        existing.edited |= msg.edited;
                                    } else {
                                        chat.add_message(msg);
                                    }
                                }
                                this.invalidate_message_cache(&jid, cx);
                                if scroll_to_end {
                                    this.scroll_to_last_message();
                                }
                            }
                        }
                    }
                    Ok(Err(_)) | Err(_) => {
                        this.channel_page_failed(&jid, before, resume);
                    }
                }
                cx.notify();
                // A jump waiting on this channel resumes from
                // wherever this page left paging — the next
                // server page, the store after a failure, or
                // giving up when both histories are exhausted —
                // instead of stalling mid-search.
                this.chase_pending_jump(&jid, cx);
            });
        })
        .detach();
    }

    fn channel_page_failed(&mut self, jid: &str, before: Option<u64>, resume: Option<u64>) {
        // A failed newest page forgets itself, so reopening
        // the channel retries, keeping any older cursor it
        // had already reached; a failed older page parks at
        // its cursor instead of re-asking on every render
        // near the top; scrolling falls back to the store
        // meanwhile, and a reconnect or a reopen un-parks it.
        match before {
            None => match resume {
                Some(oldest) => {
                    self.channel_pages
                        .insert(jid.to_string(), ChannelPage::More { oldest });
                }
                None => {
                    self.channel_pages.remove(jid);
                }
            },
            Some(oldest) => {
                self.channel_pages
                    .insert(jid.to_string(), ChannelPage::Failed { oldest });
            }
        }
    }

    pub fn scroll_to_last_message_and_notify(&mut self, cx: &mut Context<Self>) {
        self.scroll_to_last_message();
        cx.notify();
    }

    pub fn submit_create_channel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.create_channel_busy {
            return;
        }
        let name = self
            .create_channel_name_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            self.create_channel_status = Some("Enter a channel name.".to_string());
            cx.notify();
            return;
        }
        let description = self
            .create_channel_desc_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .filter(|text| !text.is_empty());
        let Some(client) = &self.client else {
            self.create_channel_status = Some("Not connected to the daemon.".to_string());
            cx.notify();
            return;
        };
        let picture = match &self.create_channel_avatar {
            Some(CreateChannelAvatar::Photo { bytes, .. }) if !bytes.is_empty() => {
                Some(bytes.clone())
            }
            _ => None,
        };
        self.create_channel_busy = true;
        self.create_channel_status = Some("Creating channel...".to_string());
        let generation = self.sidebar_form_generation;
        let epoch = self.account_epoch;
        let reply = client.create_channel(name, description, picture);
        cx.notify();
        cx.spawn_in(window, async move |app, cx| {
            let outcome = reply.await;
            let _ = app.update_in(cx, |this, window, cx| {
                if this.account_epoch != epoch {
                    // Created under the previous account: the
                    // channel, its error and its busy flag all
                    // belong to that account's view, which is
                    // gone. Nothing lands here.
                    return;
                }
                if this.sidebar_form_generation != generation {
                    // The form was left (and maybe reopened) in flight:
                    // keep the created channel, touch nothing else.
                    match outcome {
                        Ok(Ok(channel)) => {
                            this.merge_chats(vec![channel], cx);
                            this.invalidate_chat_cache();
                        }
                        Ok(Err(err)) => this.notify_user(
                            notices::what_went_wrong("Could not create channel", &err),
                            notices::Tone::Problem,
                            cx,
                        ),
                        Err(_) => this.notify_user(
                            "Could not create channel: the daemon did not respond.",
                            notices::Tone::Problem,
                            cx,
                        ),
                    }
                    cx.notify();
                    return;
                }
                this.create_channel_busy = false;
                match outcome {
                    Ok(Ok(channel)) => {
                        let jid = channel.jid.clone();
                        this.merge_chats(vec![channel], cx);
                        this.sidebar_action_panel = None;
                        this.create_channel_status = None;
                        this.create_channel_avatar = None;
                        this.create_channel_emoji_for = None;
                        this.create_channel_emoji_modal_open = false;
                        this.invalidate_chat_cache();
                        this.set_destination(Destination::Channels, window, cx);
                        this.select_chat(jid, ChatOpen::ToCompose, window, cx);
                    }
                    Ok(Err(err)) => {
                        this.create_channel_status = Some(err.detail);
                    }
                    Err(_) => {
                        this.create_channel_status =
                            Some("The daemon did not respond.".to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn submit_new_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_chat_busy {
            return;
        }
        let raw_phone = self
            .new_chat_phone_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let digits: String = raw_phone.chars().filter(char::is_ascii_digit).collect();
        if digits.len() < oxidezap_core::MIN_PHONE_DIGITS
            || digits.len() > oxidezap_core::MAX_PHONE_DIGITS
        {
            self.new_chat_status =
                Some("Enter a valid phone number with country code.".to_string());
            cx.notify();
            return;
        }
        if let Some(jid) = oxidezap_core::existing_chat_for_phone(&self.chats, &digits) {
            self.close_sidebar_action_panel(cx);
            self.set_destination(Destination::Chats, window, cx);
            self.select_chat(jid, ChatOpen::ToCompose, window, cx);
            return;
        }
        let Some(client) = &self.client else {
            self.new_chat_status = Some("Not connected to the daemon.".to_string());
            cx.notify();
            return;
        };
        self.new_chat_busy = true;
        self.new_chat_status = Some("Checking number...".to_string());
        let generation = self.sidebar_form_generation;
        let epoch = self.account_epoch;
        let reply = client.check_contact(digits.clone());
        cx.notify();
        cx.spawn_in(window, async move |app, cx| {
            let outcome = reply.await;
            let _ = app.update_in(cx, |this, window, cx| {
                if this.account_epoch != epoch {
                    // Checked under the previous account: no
                    // chat, toast or busy flag lands here.
                    return;
                }
                if this.sidebar_form_generation != generation {
                    // Left (and maybe reopened) in flight: the newer
                    // form keeps its inputs, busy flag and place.
                    if let Ok(Err(err)) = outcome {
                        this.notify_user(
                            notices::what_went_wrong("Could not check that number", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    cx.notify();
                    return;
                }
                this.new_chat_busy = false;
                match outcome {
                    Ok(Ok(checked)) if checked.registered => {
                        let jid = checked
                            .jid
                            .unwrap_or_else(|| oxidezap_core::pn_jid(&digits));
                        let name = format!("+{}", checked.phone);
                        if this.chat_named(&jid).is_none() {
                            let chat = Chat::with_name(jid.clone(), name);
                            this.merge_chats(vec![chat], cx);
                            this.invalidate_chat_cache();
                        }
                        this.sidebar_action_panel = None;
                        this.new_chat_status = None;
                        this.set_destination(Destination::Chats, window, cx);
                        this.select_chat(jid, ChatOpen::ToCompose, window, cx);
                    }
                    Ok(Ok(_)) => {
                        this.new_chat_status =
                            Some("That number is not registered on WhatsApp.".to_string());
                    }
                    Ok(Err(err)) => {
                        this.new_chat_status = Some(err.detail);
                    }
                    Err(_) => {
                        this.new_chat_status = Some("The daemon did not respond.".to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn has_archived_chats(&self) -> bool {
        self.chats
            .iter()
            .any(|chat| chat.archived && !chat.is_status && !chat.jid.ends_with("@newsletter"))
    }

    pub fn status_privacy_open(&self) -> bool {
        self.status_privacy_open
    }

    pub fn status_privacy(&self) -> Option<&oxidezap_ipc::StatusPrivacyDto> {
        self.status_privacy.as_ref()
    }

    pub fn status_privacy_picker_mode(&self) -> Option<&'static str> {
        self.status_privacy_picker
    }

    pub fn status_privacy_draft_jids(&self) -> &[String] {
        &self.status_privacy_draft_jids
    }

    pub fn status_privacy_search(&self) -> &str {
        &self.status_privacy_search
    }

    pub fn status_privacy_search_input(&self) -> Option<&Entity<InputState>> {
        self.status_privacy_search_input.as_ref()
    }

    pub fn status_privacy_picker_scroll(&self) -> &gpui::ScrollHandle {
        &self.status_privacy_picker_scroll
    }

    pub fn open_status_privacy(&mut self, cx: &mut Context<Self>) {
        self.status_privacy_generation = self.status_privacy_generation.wrapping_add(1);
        let generation = self.status_privacy_generation;
        self.status_privacy_open = true;
        self.status_privacy = None;
        cx.notify();
        if let Some(client) = &self.client {
            let reply = client.get_status_privacy();
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let result = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    if app.status_privacy_generation != generation {
                        return;
                    }
                    if let Ok(Ok(privacy)) = result {
                        app.status_privacy = Some(privacy);
                        cx.notify();
                    } else {
                        app.close_status_privacy(cx);
                        app.notify_user(
                            crate::tr!(StatusPrivacyLoadFailed),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                });
            })
            .detach();
        } else {
            self.close_status_privacy(cx);
        }
    }

    pub fn close_status_privacy(&mut self, cx: &mut Context<Self>) {
        self.status_privacy_generation = self.status_privacy_generation.wrapping_add(1);
        self.status_privacy_open = false;
        self.status_privacy = None;
        self.close_status_privacy_picker(cx);
    }

    pub fn open_status_privacy_picker(
        &mut self,
        mode: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let seeded = match self.status_privacy.as_ref() {
            None => return,
            Some(privacy) if mode == "close_friends" => privacy
                .custom_lists
                .iter()
                .find(|l| l.list_id.as_deref() == Some("close_friends"))
                .map(|l| l.user_jids.clone())
                .unwrap_or_default(),
            Some(privacy) if privacy.mode == mode => privacy.user_jids.clone(),
            _ => Vec::new(),
        };
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search name or number"));
        let sub = cx.subscribe(
            &input,
            |app, input, _: &gpui_component::input::InputEvent, cx| {
                let value = input.read(cx).value().to_string();
                if app.status_privacy_search != value {
                    app.status_privacy_search = value;
                    cx.notify();
                }
            },
        );
        input.update(cx, |state, cx| state.focus(window, cx));
        self.status_privacy_picker = Some(mode);
        self.status_privacy_draft_jids = seeded;
        self.status_privacy_search.clear();
        self.status_privacy_search_input = Some(input);
        self.status_privacy_search_sub = Some(sub);
        cx.notify();
    }

    pub fn close_status_privacy_picker(&mut self, cx: &mut Context<Self>) {
        self.status_privacy_picker = None;
        self.status_privacy_draft_jids.clear();
        self.status_privacy_search.clear();
        self.status_privacy_search_input = None;
        self.status_privacy_search_sub = None;
        self.status_privacy_picker_scroll = gpui::ScrollHandle::new();
        cx.notify();
    }

    pub fn toggle_status_privacy_jid(&mut self, jid: String, cx: &mut Context<Self>) {
        if let Some(pos) = self
            .status_privacy_draft_jids
            .iter()
            .position(|j| j == &jid)
        {
            self.status_privacy_draft_jids.remove(pos);
        } else {
            self.status_privacy_draft_jids.push(jid);
        }
        cx.notify();
    }

    pub fn toggle_all_status_privacy_jids(
        &mut self,
        visible_jids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let all_selected = !visible_jids.is_empty()
            && visible_jids
                .iter()
                .all(|j| self.status_privacy_draft_jids.contains(j));
        if all_selected {
            self.status_privacy_draft_jids
                .retain(|j| !visible_jids.contains(j));
        } else {
            for jid in visible_jids {
                if !self.status_privacy_draft_jids.contains(&jid) {
                    self.status_privacy_draft_jids.push(jid);
                }
            }
        }
        cx.notify();
    }

    pub fn save_status_privacy_picker(&mut self, cx: &mut Context<Self>) {
        let Some(mode) = self.status_privacy_picker else {
            return;
        };
        let user_jids = self.status_privacy_draft_jids.clone();
        self.close_status_privacy_picker(cx);
        self.send_status_privacy(mode, user_jids, cx);
    }

    pub fn set_status_privacy_mode(
        &mut self,
        mode: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if mode != "contacts" {
            self.open_status_privacy_picker(mode, window, cx);
            return;
        }
        self.send_status_privacy("contacts", Vec::new(), cx);
    }

    fn begin_privacy_save(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        self.status_privacy.take()?;
        self.status_privacy_generation = self.status_privacy_generation.wrapping_add(1);
        cx.notify();
        Some(self.status_privacy_generation)
    }

    fn send_status_privacy(
        &mut self,
        mode: &'static str,
        user_jids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        if let Some(client) = self.client.as_ref().map(Session::handle)
            && let Some(generation) = self.begin_privacy_save(cx)
        {
            let reply = client.set_status_privacy(mode.to_string(), user_jids);
            cx.spawn(async move |entity: gpui::WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    if app.status_privacy_generation != generation {
                        return;
                    }
                    match res {
                        Ok(Ok(())) => {}
                        Ok(Err(err)) => {
                            app.notify_user(
                                notices::what_went_wrong("Could not update status privacy", &err),
                                notices::Tone::Problem,
                                cx,
                            );
                        }
                        Err(_) => {
                            app.notify_user(
                                "Could not update status privacy: the daemon did not respond.",
                                notices::Tone::Problem,
                                cx,
                            );
                        }
                    }
                    app.open_status_privacy(cx);
                });
            })
            .detach();
        }
    }

    pub fn is_media_hub_open(&self) -> bool {
        self.media_hub_open
    }

    pub fn media_hub_tab(&self) -> MediaHubTab {
        self.media_hub_tab
    }

    pub fn media_hub_sent_by(&self) -> MediaSentBy {
        self.media_hub_sent_by
    }

    pub fn media_hub_sort_by(&self) -> MediaSortBy {
        self.media_hub_sort_by
    }

    pub fn is_media_hub_search_open(&self) -> bool {
        self.media_hub_search_open
    }

    pub fn media_hub_search_input(&self) -> Option<&Entity<InputState>> {
        self.media_hub_search_input.as_ref()
    }

    pub fn is_media_hub_filter_open(&self) -> bool {
        self.media_hub_filter_open
    }

    pub fn is_media_hub_selecting(&self) -> bool {
        self.media_hub_selecting
    }

    pub fn media_hub_selected(&self) -> &std::collections::BTreeSet<(String, String)> {
        &self.media_hub_selected
    }

    pub fn media_hub_scroll(&self) -> &gpui::ScrollHandle {
        &self.media_hub_scroll
    }

    pub fn media_hub_chat(&self) -> Option<&str> {
        self.media_hub_chat.as_deref()
    }

    pub fn shared_media_page(&self, jid: &str, tab: MediaHubTab) -> Option<&SharedMediaPage> {
        // Pages are keyed by the JID they were requested under,
        // which may be the PN/LID alias of the canonical JID the
        // daemon stamps on the items. A caller holding the other
        // spelling still finds the page its items came from.
        self.shared_media.get(&(jid.to_string(), tab)).or_else(|| {
            self.shared_media
                .iter()
                .find(|((_, page_tab), page)| *page_tab == tab && page.has_alias(jid))
                .map(|(_, page)| page)
        })
    }

    /// The key a chat's page for `tab` is held under, either alias
    /// spelling, so a second spelling never fetches a second page.
    fn shared_page_key(&self, jid: &str, tab: MediaHubTab) -> Option<String> {
        if self.shared_media.contains_key(&(jid.to_string(), tab)) {
            return Some(jid.to_string());
        }
        self.shared_media
            .iter()
            .find(|((_, page_tab), page)| *page_tab == tab && page.has_alias(jid))
            .map(|((chat, _), _)| chat.clone())
    }

    /// Fetch a chat's first shared-media page for `tab` unless one
    /// is already held or in flight. A failed page retries on the
    /// next explicit open, never from render.
    pub fn ensure_shared_media(&mut self, jid: &str, tab: MediaHubTab, cx: &mut Context<Self>) {
        let key = self
            .shared_page_key(jid, tab)
            .unwrap_or_else(|| jid.to_string());
        let Some(retry_cursor) = shared_retry_cursor(self.shared_media.get(&(key.clone(), tab)))
        else {
            return;
        };
        self.fetch_shared_media(key, tab, retry_cursor, cx);
    }

    /// The scoped hub's next older page, when the daemon said there
    /// is one.
    pub fn load_more_shared_media(&mut self, cx: &mut Context<Self>) {
        let Some(jid) = self.media_hub_chat.clone() else {
            return;
        };
        let tab = self.media_hub_tab;
        let Some(jid) = self.shared_page_key(&jid, tab) else {
            return;
        };
        let cursor = match self.shared_media.get(&(jid.clone(), tab)) {
            Some(page) if page.has_more && !page.loading => page
                .items
                .last()
                .map(|item| (item.timestamp_ms, item.seq, item.message_id.clone())),
            _ => return,
        };
        self.fetch_shared_media(jid, tab, cursor, cx);
    }

    fn fetch_shared_media(
        &mut self,
        jid: String,
        tab: MediaHubTab,
        cursor: Option<SharedMediaCursor>,
        cx: &mut Context<Self>,
    ) {
        self.shared_media_generation = self.shared_media_generation.wrapping_add(1);
        let generation = self.shared_media_generation;
        let page = self.shared_media.entry((jid.clone(), tab)).or_default();
        page.generation = generation;
        let Some(client) = &self.client else {
            page.fail("The daemon did not respond.".into(), cursor);
            cx.notify();
            return;
        };
        let mut reply = client.load_shared_media(jid.clone(), tab.shared_tab(), cursor.clone());
        let through = page
            .items
            .last()
            .filter(|_| cursor.is_none())
            .map(|item| (item.timestamp_ms, item.seq));
        page.loading = true;
        page.error = None;
        cx.notify();
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            // Refresh the loaded range atomically. A failed continuation leaves
            // the previous pages and their selected items available for retry.
            let mut accumulated = Vec::new();
            let mut previous = None;
            let res = loop {
                let mut res = reply.await;
                let (Some(boundary), Ok(Ok(batch))) = (through, &mut res) else {
                    break res;
                };
                let next = shared_refresh_cursor(&batch.items, batch.has_more, boundary, previous);
                let Some(next) = next else {
                    accumulated.append(&mut batch.items);
                    batch.items = accumulated;
                    break res;
                };
                previous = Some((next.0, next.1));
                accumulated.append(&mut batch.items);
                let Ok(Some(request)) = entity.update(cx, |app, cx| {
                    let page = app.shared_media.get_mut(&(jid.clone(), tab))?;
                    if !shared_reply_lands(page, generation) {
                        return None;
                    }
                    let Some(client) = &app.client else {
                        page.fail("The daemon did not respond.".into(), None);
                        cx.notify();
                        return None;
                    };
                    Some(client.load_shared_media(jid.clone(), tab.shared_tab(), Some(next)))
                }) else {
                    return;
                };
                reply = request;
            };
            let _ = entity.update(cx, |app, cx| {
                // Only the page this request was made for may take
                // its answer. A clear, delete, or account reset
                // removed that page, and a newer request replaced
                // its generation; either way these rows predate the
                // removal and must not recreate it — nor seed star
                // records the removal already forgot.
                let lands = app
                    .shared_media
                    .get(&(jid.clone(), tab))
                    .is_some_and(|page| shared_reply_lands(page, generation));
                if !lands {
                    return;
                }
                let mut result = match res {
                    Ok(Ok(result)) => Ok(result),
                    Ok(Err(err)) => Err((err.detail, cursor)),
                    Err(_) => Err(("The daemon did not respond.".to_string(), cursor)),
                };
                if let Ok(result) = &mut result {
                    // A deletion confirmed while this page was
                    // in flight wins over the page's copy.
                    result
                        .items
                        .retain(|item| !app.shared_item_deleted(&jid, item));
                    app.seed_shared_stars(&jid, &mut result.items);
                }
                // The page teaches the alias: items carry the
                // canonical chat while the page was fetched
                // under the other spelling, so from here
                // `resolve_media_key` answers the canonical
                // identity. Anything already held under the
                // alias — a player started from the PN
                // timeline, its pending start — moves with it
                // below, or pause and resume would miss the
                // active player and download the video again.
                let aliases: Vec<(MediaKey, MediaKey)> = result
                    .as_ref()
                    .map(|result| {
                        result
                            .items
                            .iter()
                            .filter(|item| item.chat_jid != jid)
                            .map(|item| {
                                (
                                    MediaKey::new(jid.clone(), item.message_id.clone()),
                                    MediaKey::new(item.chat_jid.clone(), item.message_id.clone()),
                                )
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                let again = app.finish_shared_page(&jid, tab, through.is_some(), result);
                for (alias, canonical) in &aliases {
                    app.rekey_media_identity(alias, canonical);
                }
                if again {
                    app.fetch_shared_media(jid, tab, None, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_shared_page(
        &mut self,
        jid: &str,
        tab: MediaHubTab,
        replace: bool,
        result: Result<oxidezap_ipc::SharedMediaResult, (String, Option<SharedMediaCursor>)>,
    ) -> bool {
        let Some(page) = self.shared_media.get_mut(&(jid.to_owned(), tab)) else {
            return false;
        };
        page.loading = false;
        let result = match result {
            Ok(result) => result,
            Err((error, failed_cursor)) => {
                page.fail(error, failed_cursor);
                return false;
            }
        };
        let again = std::mem::take(&mut page.refresh_pending);
        page.error = None;
        page.has_more = result.has_more;
        page.failed_cursor = None;
        if let Some(item) = result.items.iter().find(|item| item.chat_jid != jid) {
            page.alias = Some(item.chat_jid.clone());
        }
        let mut retained = Vec::new();
        if replace {
            if !self.media_hub_selected.is_empty()
                && self.media_hub_open
                && self.media_hub_tab == tab
                && self
                    .media_hub_chat
                    .as_deref()
                    .is_some_and(|scope| scope == jid || page.has_alias(scope))
            {
                let ids: HashSet<_> = result
                    .items
                    .iter()
                    .map(|item| item.message_id.as_str())
                    .collect();
                for old in page.items.drain(..) {
                    if ids.contains(old.message_id.as_str()) {
                        continue;
                    }
                    let canonical = (old.chat_jid.clone(), old.message_id.clone());
                    let requested = (jid.to_owned(), old.message_id.clone());
                    if again {
                        // A queued edit can restore the selected item. Keep it
                        // available for forwarding until the current response.
                        if self.media_hub_selected.contains(&canonical)
                            || self.media_hub_selected.contains(&requested)
                        {
                            retained.push(old);
                        }
                    } else {
                        self.media_hub_selected.remove(&canonical);
                        self.media_hub_selected.remove(&requested);
                    }
                }
            }
            page.items.clear();
        }
        let mut seen: HashSet<_> = page
            .items
            .iter()
            .map(|item| item.message_id.clone())
            .collect();
        page.items.extend(
            result
                .items
                .into_iter()
                .filter(|item| seen.insert(item.message_id.clone())),
        );
        if !retained.is_empty() {
            page.items.extend(retained);
            page.items
                .sort_by_key(|item| std::cmp::Reverse((item.timestamp_ms, item.seq)));
        }
        again
    }

    /// A shared item as a message, when any fetched page holds it.
    pub fn shared_message(&self, jid: &str, message_id: &str) -> Option<ChatMessage> {
        self.shared_media
            .iter()
            .filter(|((chat, _), page)| chat == jid || page.has_alias(jid))
            .flat_map(|(_, page)| page.items.iter())
            .find(|item| item.message_id == message_id)
            .map(shared_item_message)
    }

    /// The one identity a message's media is held under, however
    /// the surface that asked spelled its chat: a shared page is
    /// keyed by the alias it was fetched under while its items
    /// carry the canonical JID, so a PN drawer and the LID
    /// timeline naming the same video must resolve to the same
    /// key or each starts its own player, download, and budget
    /// entry. With no page naming the message, the caller's
    /// spelling is the identity.
    pub(super) fn resolve_media_key(&self, chat: &str, message_id: &str) -> MediaKey {
        for ((page_chat, _), page) in &self.shared_media {
            for item in &page.items {
                if item.message_id == message_id && (page_chat == chat || item.chat_jid == chat) {
                    return MediaKey::new(item.chat_jid.clone(), message_id.to_string());
                }
            }
        }
        MediaKey::new(chat.to_string(), message_id.to_string())
    }

    /// Move everything held under one spelling of a message's
    /// media identity to the other: the player, what is
    /// playing or pending on it, its audio track, and the
    /// hydration demand and budget records. Learning the
    /// canonical spelling from a shared page changes what
    /// `resolve_media_key` answers; without the move, the
    /// state stayed under the alias the lookup no longer
    /// returns, and the next pause or resume started over.
    pub(super) fn rekey_media_identity(&mut self, alias: &MediaKey, canonical: &MediaKey) {
        if alias == canonical {
            return;
        }
        if let Some(player) = self.video_players.remove(alias) {
            // Both spellings somehow hold a player: the one
            // further along wins, so a playing or downloading
            // copy is never replaced by an idle duplicate.
            let rank = |state: VideoPlayerState| match state {
                VideoPlayerState::Playing => 4,
                VideoPlayerState::Downloading | VideoPlayerState::Decoding => 3,
                VideoPlayerState::Paused => 2,
                VideoPlayerState::Idle | VideoPlayerState::Error => 1,
            };
            match self.video_players.entry(canonical.clone()) {
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert(player);
                }
                std::collections::hash_map::Entry::Occupied(mut slot) => {
                    if rank(player.state()) > rank(slot.get().state()) {
                        *slot.get_mut() = player;
                    }
                }
            }
        }
        if let ActiveMedia::Video { key } = &mut self.active_media
            && key == alias
        {
            *key = canonical.clone();
        }
        if let Some(PendingMedia::Video(key)) = &mut self.pending_media_request
            && key == alias
        {
            *key = canonical.clone();
        }
        if let AudioHolder::VideoTrack { key } = &mut self.audio
            && key == alias
        {
            *key = canonical.clone();
        }
        self.media_materialization.rekey(alias, canonical);
    }

    /// Every spelling this chat is known under for one message:
    /// the caller's, plus both names on any shared page holding
    /// the item — the page key is the spelling it was fetched
    /// under, the item's `chat_jid` the canonical other. Star
    /// records are read and written under all of them together,
    /// so an update heard under the canonical LID cannot leave a
    /// stale value behind for the PN gallery (or the reverse).
    fn star_spellings(&self, jid: &str, message_id: &str) -> Vec<String> {
        let mut spellings = vec![jid.to_string()];
        for ((chat, _), page) in &self.shared_media {
            for item in &page.items {
                if item.message_id == message_id && (chat == jid || item.chat_jid == jid) {
                    for spelling in [chat, &item.chat_jid] {
                        if !spellings.contains(spelling) {
                            spellings.push(spelling.clone());
                        }
                    }
                }
            }
        }
        spellings
    }

    /// The newest star record held under any of `spellings`. The
    /// copies are written together, so they agree; picking by
    /// revision only matters for a record made before a page
    /// named the other spelling, which the next write then
    /// reconciles under both.
    fn star_record(&self, spellings: &[String], message_id: &str) -> Option<StarRecord> {
        spellings
            .iter()
            .filter_map(|spelling| {
                self.stars
                    .records
                    .get(&(spelling.clone(), message_id.to_string()))
            })
            .max_by_key(|record| record.revision)
            .cloned()
    }

    fn store_star_record(&mut self, spellings: &[String], message_id: &str, record: StarRecord) {
        for spelling in spellings {
            self.stars
                .records
                .insert((spelling.clone(), message_id.to_string()), record.clone());
        }
    }

    /// The timeline copy's star flag, under any spelling.
    fn timeline_starred(&self, spellings: &[String], message_id: &str) -> Option<bool> {
        spellings.iter().find_map(|spelling| {
            self.find_chat(spelling).and_then(|chat| {
                chat.messages
                    .iter()
                    .find(|message| message.id == message_id)
                    .map(|message| message.starred)
            })
        })
    }

    /// The star state every surface offers for one message,
    /// and the value a toggle flips: one decision, so the
    /// menu can never offer Star while the click sends an
    /// unstar. A record this window set or heard decides. A
    /// record only seeded from a shared page's snapshot
    /// yields to a timeline copy, which a later history
    /// reload may have refreshed past a missed unstar. With
    /// no record, the timeline copy decides, then a held
    /// shared item's persisted flag.
    pub fn shared_starred(&self, jid: &str, message_id: &str) -> bool {
        let spellings = self.star_spellings(jid, message_id);
        self.star_displayed(jid, &spellings, message_id)
    }

    fn star_displayed(&self, jid: &str, spellings: &[String], message_id: &str) -> bool {
        let timeline = self.timeline_starred(spellings, message_id);
        match self.star_record(spellings, message_id) {
            Some(record) if record.seeded && record.pending.is_empty() => {
                timeline.unwrap_or_else(|| record.displayed())
            }
            Some(record) => record.displayed(),
            None => timeline
                .or_else(|| {
                    self.shared_message(jid, message_id)
                        .map(|message| message.starred)
                })
                .unwrap_or(false),
        }
    }

    /// Whether this window already knows, settled, that the
    /// message is unstarred — from a record it set or heard,
    /// a seeded record a timeline reload has since corrected,
    /// or the timeline copy alone. A starred page read before
    /// that knowledge landed must not resurrect the row. A
    /// toggle still in flight is not settled knowledge: its
    /// failure would leave the row missing from a list it
    /// still belongs to.
    fn star_known_unstarred(&self, jids: &[&str], message_id: &str) -> bool {
        let mut spellings: Vec<String> = Vec::new();
        for jid in jids {
            for spelling in self.star_spellings(jid, message_id) {
                if !spellings.contains(&spelling) {
                    spellings.push(spelling);
                }
            }
        }
        let timeline = self.timeline_starred(&spellings, message_id);
        match self.star_record(&spellings, message_id) {
            Some(record) if record.pending.is_empty() => {
                if record.seeded {
                    timeline == Some(false)
                } else {
                    !record.settled
                }
            }
            Some(_) => false,
            None => timeline == Some(false),
        }
    }

    /// Seed star records from a shared-media page that just
    /// landed: an item the daemon holds starred gets a seeded
    /// record under both spellings the page names, so its menu
    /// offers Unstar even when the timeline never loaded it.
    /// Only a starred item seeds — unstarred is the default
    /// every surface already renders, and a daemon predating
    /// the flag reports it absent, which must not overwrite a
    /// timeline copy that knows better. A record this window
    /// already set or heard is newer knowledge than the page's
    /// snapshot (the query may predate the toggle it would
    /// undo), so the record wins and the item's flag is
    /// reconciled to what surfaces display instead of the
    /// other way round. A seeded record is only a snapshot:
    /// a timeline copy refreshed by a later reload outranks
    /// it (see `star_displayed`).
    fn seed_shared_stars(&mut self, page_jid: &str, items: &mut [oxidezap_core::SharedMediaItem]) {
        for item in items {
            let mut spellings = vec![page_jid.to_string()];
            if item.chat_jid != page_jid {
                spellings.push(item.chat_jid.clone());
            }
            match self.star_record(&spellings, &item.message_id) {
                Some(record) => {
                    self.store_star_record(&spellings, &item.message_id, record);
                    item.starred = self.star_displayed(page_jid, &spellings, &item.message_id);
                }
                None if item.starred => {
                    self.store_star_record(&spellings, &item.message_id, StarRecord::seeded(true));
                    item.starred = self.star_displayed(page_jid, &spellings, &item.message_id);
                }
                None => {}
            }
        }
    }

    /// Bring every held copy of the message to `displayed`:
    /// timeline rows and shared-page items under each spelling,
    /// and — once the value is settled rather than optimistic —
    /// the starred list, which drops a row that is no longer
    /// starred.
    fn sync_star_copies(
        &mut self,
        spellings: &[String],
        message_id: &str,
        displayed: bool,
        settled: bool,
        cx: &mut Context<Self>,
    ) {
        for spelling in spellings {
            if let Some(chat) = self.find_chat_mut(spelling)
                && let Some(message) = chat
                    .messages
                    .iter_mut()
                    .find(|message| message.id == message_id)
                && message.starred != displayed
            {
                message.starred = displayed;
                self.invalidate_message_cache(spelling, cx);
            }
        }
        for ((chat, _), page) in &mut self.shared_media {
            for item in &mut page.items {
                if item.message_id == message_id
                    && (spellings.contains(chat) || spellings.contains(&item.chat_jid))
                {
                    item.starred = displayed;
                }
            }
        }
        if settled
            && !displayed
            && let Some(view) = self.starred_view.as_mut()
            && let Some(messages) = view.messages.as_mut()
        {
            // The view is scoped to one chat, but it may be
            // named under the alias the event did not use; the
            // row's own chat spelling is the other name that
            // can match. Ids alone never match: they repeat
            // across chats.
            let view_named = spellings.contains(&view.chat_jid);
            messages.retain(|starred| {
                starred.message.id != message_id
                    || !(view_named || spellings.contains(&starred.chat_jid))
            });
        }
    }

    /// Start one optimistic star toggle: flip what surfaces
    /// display. See `begin_star_change`.
    fn begin_star_toggle(
        &mut self,
        jid: &str,
        message_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<StarToggle> {
        self.begin_star_change(jid, message_id, None, cx)
    }

    /// Start starring one message, unless it already displays
    /// starred: a bulk "Star selected" over a mixed selection
    /// must star the rest and leave the starred ones starred,
    /// never toggle each item into the opposite state. `None`
    /// when there is nothing to send.
    fn begin_star_set(
        &mut self,
        jid: &str,
        message_id: &str,
        cx: &mut Context<Self>,
    ) -> Option<StarToggle> {
        self.begin_star_change(jid, message_id, Some(true), cx)
    }

    /// Start one optimistic star change. The record is the
    /// single decision point for what the menus offer, what a
    /// failure reverts to, and which spellings hear about it;
    /// the caller only carries the request to the daemon and
    /// reports its outcome back through `resolve_star_toggle`.
    /// `desired` is the state to reach, or `None` to flip the
    /// displayed state. `None` returned when neither the
    /// timeline nor a shared page holds the message, or the
    /// desired state is already displayed.
    fn begin_star_change(
        &mut self,
        jid: &str,
        message_id: &str,
        desired: Option<bool>,
        cx: &mut Context<Self>,
    ) -> Option<StarToggle> {
        let spellings = self.star_spellings(jid, message_id);
        let timeline = self.timeline_starred(&spellings, message_id);
        if timeline.is_none() && self.shared_message(jid, message_id).is_none() {
            return None;
        }
        // The target flips — or reaches — exactly what the
        // menus display, seeded snapshot and timeline copy
        // reconciled, so offering Star can never send an
        // unstar.
        let displayed = self.star_displayed(jid, &spellings, message_id);
        let target = desired.unwrap_or(!displayed);
        if target == displayed {
            return None;
        }
        let mut record = self
            .star_record(&spellings, message_id)
            .unwrap_or_else(|| StarRecord::settled(displayed));
        if record.seeded
            && let Some(timeline) = timeline
        {
            // The reload that corrected the seed is the value
            // a failure reverts to, not the stale snapshot.
            record.settled = timeline;
            record.seeded = false;
        }
        let seq = self.stars.next_seq();
        record.begin(seq, target);
        self.store_star_record(&spellings, message_id, record);
        self.sync_star_copies(&spellings, message_id, target, false, cx);
        cx.notify();
        Some(StarToggle {
            target,
            seq,
            epoch: self.stars.epoch,
        })
    }

    /// Land one toggle request's outcome. Returns `false` when
    /// the account changed under the request: the caller must not
    /// toast, and nothing is written into the new account's
    /// records. A record forgotten by a clear or delete while the
    /// request was in flight is not recreated.
    fn resolve_star_toggle(
        &mut self,
        jid: &str,
        message_id: &str,
        toggle: StarToggle,
        succeeded: bool,
        cx: &mut Context<Self>,
    ) -> bool {
        if toggle.epoch != self.stars.epoch {
            return false;
        }
        let spellings = self.star_spellings(jid, message_id);
        if let Some(mut record) = self.star_record(&spellings, message_id) {
            let revision = self.stars.next_seq();
            record.resolve(toggle.seq, succeeded, revision);
            let displayed = record.displayed();
            let settled = record.pending.is_empty();
            self.store_star_record(&spellings, message_id, record);
            self.sync_star_copies(&spellings, message_id, displayed, settled, cx);
            cx.notify();
        }
        true
    }

    /// A star change heard from the daemon (`MessageStarred`):
    /// the settled value moves, any toggle still in flight keeps
    /// deciding what is displayed until it resolves, and the
    /// window redraws even when no timeline row holds the
    /// message — an open gallery's menu is a surface too.
    fn hear_star(&mut self, jid: &str, message_id: &str, starred: bool, cx: &mut Context<Self>) {
        let spellings = self.star_spellings(jid, message_id);
        let mut record = self
            .star_record(&spellings, message_id)
            .unwrap_or_else(|| StarRecord::settled(starred));
        let revision = self.stars.next_seq();
        record.heard(starred, revision);
        let displayed = record.displayed();
        let settled = record.pending.is_empty();
        self.store_star_record(&spellings, message_id, record);
        self.sync_star_copies(&spellings, message_id, displayed, settled, cx);
        cx.notify();
    }

    /// Drop a chat's shared pages and star records together, so a
    /// clear or delete cannot leave either behind to resurface.
    /// Records drop only under this chat's own spellings: message
    /// ids repeat across chats (a channel's `ch-<server_id>`), so
    /// matching ids alone would unstar another chat's gallery.
    fn forget_shared_chat(&mut self, jid: &str) {
        self.forget_shared_chat_except(jid, &HashSet::new());
    }

    /// Keep visible pages until their replacement arrives. A bounded
    /// history reload may omit the changed item entirely.
    fn expire_shared_pages(&mut self, changed: &[String], cx: &mut Context<Self>) {
        if self.shared_media.is_empty() || changed.is_empty() {
            return;
        }
        let changed: HashSet<_> = changed.iter().map(String::as_str).collect();
        let mut refresh = Vec::new();
        self.shared_media.retain(|(jid, tab), page| {
            if !changed.contains(jid.as_str())
                && !page
                    .alias
                    .as_deref()
                    .is_some_and(|alias| changed.contains(alias))
                && !page
                    .items
                    .iter()
                    .any(|item| changed.contains(item.chat_jid.as_str()))
            {
                return true;
            }
            let visible = |target: &str| target == jid || page.has_alias(target);
            let hub = self
                .media_hub_chat
                .as_deref()
                .filter(|_| self.media_hub_open && self.media_hub_tab == *tab);
            let info = self
                .contact_info
                .as_ref()
                .map(|info| info.jid.as_str())
                .into_iter()
                .chain(self.group_info.as_ref().map(|info| info.jid.as_str()))
                .filter(|_| *tab == MediaHubTab::Media);
            if !hub.into_iter().chain(info).any(visible) {
                return false;
            }
            if page.alias.is_none() {
                page.alias = page
                    .items
                    .iter()
                    .find(|item| item.chat_jid != *jid)
                    .map(|item| item.chat_jid.clone());
            }
            if page.loading {
                page.refresh_pending = true;
            } else {
                refresh.push((jid.clone(), *tab));
            }
            true
        });
        for (jid, tab) in refresh {
            self.fetch_shared_media(jid, tab, None, cx);
        }
    }

    fn shared_chat_spellings(&self, jid: &str) -> HashSet<String> {
        let mut spellings = HashSet::from([jid.to_owned()]);
        for ((chat, _), page) in &self.shared_media {
            if chat == jid || page.has_alias(jid) {
                spellings.insert(chat.clone());
                spellings.extend(page.alias.iter().cloned());
                spellings.extend(page.items.iter().map(|item| item.chat_jid.clone()));
            }
        }
        spellings
    }

    /// Drop one deleted message from every shared page
    /// holding it, under either alias spelling, and
    /// tombstone it so a page fetched before the deletion
    /// cannot restore it when it lands. The gallery lists
    /// precisely the items absent from the timeline, so a
    /// deleted-for-me row left here reappears there.
    pub(super) fn forget_shared_message(&mut self, jid: &str, message_id: &str) {
        let mut spellings = self.shared_chat_spellings(jid);
        for ((chat, _), page) in &mut self.shared_media {
            if spellings.contains(chat)
                || page
                    .items
                    .iter()
                    .any(|item| spellings.contains(&item.chat_jid))
            {
                spellings.insert(chat.clone());
                page.items.retain(|item| item.message_id != message_id);
            }
        }
        self.media_hub_selected
            .retain(|(chat, id)| id != message_id || !spellings.contains(chat));
        for spelling in spellings {
            self.deleted_shared_messages
                .insert((spelling, message_id.to_string()));
        }
    }

    /// Whether a landing shared item was deleted in this
    /// window after its page was fetched.
    fn shared_item_deleted(&self, page_jid: &str, item: &oxidezap_core::SharedMediaItem) -> bool {
        self.deleted_shared_messages
            .contains(&(page_jid.to_string(), item.message_id.clone()))
            || self
                .deleted_shared_messages
                .contains(&(item.chat_jid.clone(), item.message_id.clone()))
    }

    /// As `forget_shared_chat`, but star records for `keep`
    /// survive: a message that arrived during a clear was
    /// never the clear's to unstar.
    fn forget_shared_chat_except(&mut self, jid: &str, keep: &HashSet<String>) {
        let mut spellings = self.shared_chat_spellings(jid);
        let mut ids: HashSet<String> = HashSet::new();
        for ((chat, _), page) in &self.shared_media {
            for item in &page.items {
                if spellings.contains(chat) || spellings.contains(&item.chat_jid) {
                    spellings.insert(chat.clone());
                    spellings.insert(item.chat_jid.clone());
                    ids.insert(item.message_id.clone());
                }
            }
        }
        self.shared_media.retain(|(chat, _), page| {
            !spellings.contains(chat)
                && !page
                    .items
                    .iter()
                    .any(|item| spellings.contains(&item.chat_jid))
        });
        self.stars.records.retain(|(chat, id), _| {
            keep.contains(id) && spellings.contains(chat)
                || chat != jid && !(spellings.contains(chat) && ids.contains(id))
        });
    }

    /// The drawer's four media thumbnails: loaded timeline first,
    /// then the fetched shared page, newest first either way, so a
    /// chat whose media is older than the loaded window still shows
    /// its gallery strip.
    pub fn shared_media_thumbs(
        &self,
        jid: &str,
        chat: Option<&Chat>,
    ) -> Vec<(String, Option<gpui::Image>)> {
        // Both sources are newest-last / newest-first respectively,
        // so merge from their ends and stop at four: no full scan
        // or sort on every drawer render.
        let mut loaded = chat
            .map(|chat| {
                chat.messages.iter().rev().filter_map(|message| {
                    message.media.as_ref().map(|media| {
                        (
                            message.timestamp.timestamp_millis(),
                            message.id.as_str(),
                            media,
                        )
                    })
                })
            })
            .into_iter()
            .flatten()
            .peekable();
        let mut shared = self
            .shared_media_page(jid, MediaHubTab::Media)
            .map(|page| {
                page.items.iter().filter_map(|item| {
                    item.media
                        .as_ref()
                        .map(|media| (item.timestamp_ms, item.message_id.as_str(), media))
                })
            })
            .into_iter()
            .flatten()
            .peekable();
        let mut thumbs: Vec<(String, Option<gpui::Image>)> = Vec::new();
        let mut seen = std::collections::HashSet::new();
        while thumbs.len() < 4 {
            let next = match (loaded.peek(), shared.peek()) {
                (Some(left), Some(right)) if right.0 > left.0 => shared.next(),
                (Some(_), _) => loaded.next(),
                (None, Some(_)) => shared.next(),
                (None, None) => break,
            };
            let Some(next) = next else { break };
            let (_, id, media) = next;
            if !matches!(
                media.media_type,
                oxidezap_core::MediaType::Image | oxidezap_core::MediaType::Video
            ) || !seen.insert(id.to_string())
            {
                continue;
            }
            // Only image bytes: a full video in `media.data` is not a
            // preview and copying it per render is pure waste. Video
            // previews arrive as image-mime data.
            let image = crate::utils::mime_to_image_format(&media.mime_type)
                .filter(|_| !media.data.is_empty())
                .map(|format| gpui::Image::from_bytes(format, media.data.as_ref().clone()));
            thumbs.push((id.to_string(), image));
        }
        thumbs
    }

    pub fn open_media_hub(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_media_hub_scoped(None, window, cx);
    }

    /// The hub limited to one conversation, as contact/group info promises.
    pub fn open_media_hub_for_chat(
        &mut self,
        chat_jid: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_media_hub_scoped(Some(bare_jid(&chat_jid)), window, cx);
    }

    fn open_media_hub_scoped(
        &mut self,
        scope: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.media_hub_chat = scope;
        self.media_hub_open = true;
        self.visible_chat = None;
        // A scoped hub asks the daemon for the chat's shared items:
        // the loaded timeline window alone can look empty when the
        // media is older than it.
        if let Some(jid) = self.media_hub_chat.clone() {
            let tab = self.media_hub_tab;
            self.ensure_shared_media(&jid, tab, cx);
        }
        self.media_hub_filter_open = false;
        if self.media_hub_search_input.is_none() {
            let input =
                cx.new(|cx| InputState::new(window, cx).placeholder("Search media, docs or links"));
            let sub = cx.subscribe(
                &input,
                |_, _, event: &gpui_component::input::InputEvent, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        cx.notify();
                    }
                },
            );
            self.media_hub_search_input = Some(input);
            self.media_hub_search_sub = Some(sub);
        }
        // Demand avatars and hydrate recent non-newsletter chats so Docs/Media/Links populate.
        let top_chats: Vec<oxidezap_core::Chat> = self
            .chats
            .iter()
            .filter(|c| !c.is_status && !c.jid.ends_with("@newsletter"))
            .filter(|c| {
                self.media_hub_chat
                    .as_deref()
                    .is_none_or(|jid| c.jid == jid)
            })
            .take(25)
            .map(|c| c.as_ref().clone())
            .collect();
        let mut to_hydrate = Vec::new();
        for chat in &top_chats {
            self.demand_avatar_for_chat(chat);
            if chat.messages.len() < 30 && to_hydrate.len() < 20 {
                to_hydrate.push(chat.jid.clone());
            }
        }
        for jid in to_hydrate {
            self.ensure_timeline_page(&jid, cx);
        }
        cx.notify();
    }

    pub fn close_media_hub(&mut self, cx: &mut Context<Self>) {
        if self.media_hub_open {
            self.media_hub_open = false;
            self.media_hub_chat = None;
            self.media_hub_filter_open = false;
            self.media_hub_selecting = false;
            self.media_hub_selected.clear();
            cx.notify();
        }
    }

    pub fn set_media_hub_tab(&mut self, tab: MediaHubTab, cx: &mut Context<Self>) {
        if self.media_hub_tab != tab {
            self.media_hub_tab = tab;
            if let Some(jid) = self.media_hub_chat.clone() {
                self.ensure_shared_media(&jid, tab, cx);
            }
            self.media_hub_filter_open = false;
            self.media_hub_selected.clear();
            self.media_hub_scroll
                .set_offset(gpui::point(Pixels::ZERO, Pixels::ZERO));
            cx.notify();
        }
    }

    pub fn set_media_hub_sent_by(&mut self, sent_by: MediaSentBy, cx: &mut Context<Self>) {
        self.media_hub_sent_by = sent_by;
        self.media_hub_filter_open = false;
        cx.notify();
    }

    pub fn set_media_hub_sort_by(&mut self, sort_by: MediaSortBy, cx: &mut Context<Self>) {
        self.media_hub_sort_by = sort_by;
        self.media_hub_filter_open = false;
        cx.notify();
    }

    pub fn toggle_media_hub_filter(&mut self, cx: &mut Context<Self>) {
        self.media_hub_filter_open = !self.media_hub_filter_open;
        cx.notify();
    }

    pub fn close_media_hub_filter(&mut self, cx: &mut Context<Self>) {
        if self.media_hub_filter_open {
            self.media_hub_filter_open = false;
            cx.notify();
        }
    }

    pub fn toggle_media_hub_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.media_hub_filter_open = false;
        if self.media_hub_search_open {
            self.media_hub_search_open = false;
            if let Some(input) = self.media_hub_search_input.clone() {
                input.update(cx, |s, cx| s.set_value("", window, cx));
            }
        } else {
            self.media_hub_search_open = true;
            if self.media_hub_search_input.is_none() {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder("Search media, docs or links")
                });
                let sub = cx.subscribe(
                    &input,
                    |_, _, event: &gpui_component::input::InputEvent, cx| {
                        if matches!(event, gpui_component::input::InputEvent::Change) {
                            cx.notify();
                        }
                    },
                );
                self.media_hub_search_input = Some(input);
                self.media_hub_search_sub = Some(sub);
            }
            if let Some(input) = self.media_hub_search_input.clone() {
                input.update(cx, |s, cx| s.focus(window, cx));
            }
        }
        cx.notify();
    }

    pub fn clear_media_hub_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(input) = self.media_hub_search_input.clone() {
            input.update(cx, |s, cx| s.set_value("", window, cx));
        }
        self.media_hub_search_open = false;
        cx.notify();
    }

    pub fn toggle_media_hub_selecting(&mut self, cx: &mut Context<Self>) {
        self.media_hub_filter_open = false;
        self.media_hub_selecting = !self.media_hub_selecting;
        if !self.media_hub_selecting {
            self.media_hub_selected.clear();
        }
        cx.notify();
    }

    pub fn enter_media_hub_selecting_with(
        &mut self,
        chat_jid: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        self.media_hub_selecting = true;
        self.media_hub_selected.insert((chat_jid, message_id));
        cx.notify();
    }

    pub fn toggle_media_hub_item(
        &mut self,
        chat_jid: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        let key = (chat_jid, message_id);
        if !self.media_hub_selected.remove(&key) {
            self.media_hub_selected.insert(key);
        }
        cx.notify();
    }

    pub fn media_hub_star_selected(&mut self, cx: &mut Context<Self>) {
        // "Star selected" reaches starred for the whole
        // selection: already-starred items are skipped, not
        // toggled off by a mixed selection.
        let selected: Vec<(String, String)> = self.media_hub_selected.iter().cloned().collect();
        for (jid, msg_id) in selected {
            self.star_message(&jid, &msg_id, cx);
        }
        self.media_hub_selecting = false;
        self.media_hub_selected.clear();
        cx.notify();
    }

    pub fn media_hub_forward_selected(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // The global hub's selection can span chats: group by
        // source so every selected message is forwarded, each
        // group in the order it was written. Keeping only the
        // first source silently dropped the rest.
        let mut by_source: std::collections::BTreeMap<String, Vec<String>> =
            std::collections::BTreeMap::new();
        for (jid, id) in &self.media_hub_selected {
            by_source.entry(jid.clone()).or_default().push(id.clone());
        }
        if by_source.is_empty() {
            return;
        }
        let groups: Vec<ForwardGroup> = by_source
            .into_iter()
            .map(|(source, mut ids)| {
                ids.sort_by_key(|id| {
                    self.find_chat(&source)
                        .and_then(|chat| chat.messages.iter().find(|m| &m.id == id))
                        .map(|message| message.timestamp.timestamp_millis())
                        .or_else(|| {
                            self.shared_message(&source, id)
                                .map(|message| message.timestamp.timestamp_millis())
                        })
                        .unwrap_or(i64::MAX)
                });
                ForwardGroup { source, ids }
            })
            .collect();
        if self.begin_forward_groups(groups, window, cx) {
            self.media_hub_selecting = false;
            self.media_hub_selected.clear();
            cx.notify();
        }
    }

    pub fn sticker_pack_info(&self) -> Option<&StickerPackInfoModal> {
        self.sticker_pack_info.as_ref()
    }

    pub fn open_sticker_pack_info(
        &mut self,
        chat_jid: String,
        message_id: String,
        pack: oxidezap_core::StickerPackContent,
        cover: Option<RetainedImage>,
        cx: &mut Context<Self>,
    ) {
        self.sticker_pack_info = Some(StickerPackInfoModal {
            chat_jid,
            message_id,
            pack,
            cover,
        });
        cx.notify();
    }

    pub fn close_sticker_pack_info(&mut self, cx: &mut Context<Self>) {
        if self.sticker_pack_info.take().is_some() {
            cx.notify();
        }
    }

    pub fn media_hub_jump_to_message(
        &mut self,
        chat_jid: String,
        message_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.media_hub_open = false;
        self.media_hub_filter_open = false;
        self.media_hub_selecting = false;
        self.media_hub_selected.clear();
        // The hub may have opened over a contact/group drawer, and
        // Restore deliberately leaves drawers up: the jump would land
        // hidden behind it. Close the drawer, keep Restore's other
        // semantics (no composer focus, no read commit).
        self.contact_info = None;
        self.group_info = None;
        self.channel_info_open = false;
        self.select_chat(chat_jid, ChatOpen::Restore, window, cx);
        // Restore also skips the mobile navigation, and the hub
        // can open over the sidebar: without this the jump lands
        // on a timeline the sidebar still covers. Showing the
        // chat is not focusing it or marking it read.
        self.navigate_to_chat();
        self.jump_to_message(&message_id, cx);
    }

    #[allow(dead_code)]
    pub fn loaded_media_count(&self, kind: oxidezap_core::MediaType) -> usize {
        self.chats
            .iter()
            .flat_map(|chat| chat.messages.iter())
            .filter(|msg| msg.media.as_ref().is_some_and(|m| m.media_type == kind))
            .count()
    }

    #[allow(dead_code)]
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
                    && match self.destination {
                        // `matches` already requires `archived` here; the
                        // non-Chats `!archived` rule would empty the view.
                        Destination::Archived => true,
                        Destination::Chats => self.chat_filter.matches(chat),
                        _ => !chat.archived,
                    }
            })
            .collect();

        let feed = self.status_feed();
        let mut rows: Vec<ChatRow> = filtered
            .into_iter()
            .map(|chat| {
                let mut row = ChatRow::new(
                    chat,
                    self.presence.typing(&chat.jid),
                    (self.selected_chat.as_deref() != Some(chat.jid.as_str()))
                        .then(|| self.drafts.get(&chat.jid).map(String::as_str))
                        .flatten(),
                    self.is_own_number(&chat.jid),
                );
                if let Some(author) = feed.author(&chat.jid) {
                    row.status_count = author.count();
                    row.status_unseen = author.unseen;
                }
                if let Some(last) = chat.messages.last()
                    && let Some(poll) = &last.poll
                    && self
                        .attempted_poll_votes
                        .contains_key(&(chat.jid.clone(), last.id.clone()))
                {
                    let question = poll
                        .question
                        .split_whitespace()
                        .collect::<Vec<_>>()
                        .join(" ");
                    row.preview = chat_row::Preview::Stub {
                        glyph: Some(chat_row::PreviewGlyph::Poll),
                        text: format!("You voted in: \"{question}\""),
                        tone: chat_row::StubTone::Neutral,
                    };
                }
                row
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
            .filter(|chat| {
                destination.matches(chat)
                    && (chat.unread_count > 0 || chat.manually_unread)
                    // `ChatFilter::Unread` excludes archived rows outright,
                    // which zeroed the Archived badge; archived unread
                    // belongs to Archived and to no other destination.
                    && (destination == Destination::Archived) == chat.archived
            })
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
                let is_preview = self.destination == Destination::Channels
                    && self
                        .preview_channel
                        .as_ref()
                        .is_some_and(|p| p.jid == jid.as_str());
                (is_preview
                    || self
                        .chat_named(jid)
                        .is_some_and(|chat| self.destination.matches(chat)))
                    && self
                        .destination_selections
                        .get(self.destination.id())
                        .is_none_or(|selected| selected.as_ref() == Some(jid))
            })
            .cloned()
    }

    pub fn chat_filter(&self) -> ChatFilter {
        self.chat_filter.clone()
    }

    pub fn labels(&self) -> &[oxidezap_core::ChatLabel] {
        &self.labels
    }

    pub fn contact_info(&self) -> Option<&ContactInfoState> {
        self.contact_info.as_ref()
    }

    pub fn group_info(&self) -> Option<&GroupInfoState> {
        self.group_info.as_ref()
    }

    /// The fence for a drawer opening now, and the fence a
    /// reply must still match when it lands.
    fn next_chat_info_fence(&mut self) -> ChatInfoFence {
        self.chat_info_generation = self.chat_info_generation.wrapping_add(1);
        self.chat_info_fence()
    }

    fn chat_info_fence(&self) -> ChatInfoFence {
        ChatInfoFence {
            epoch: self.account_epoch,
            generation: self.chat_info_generation,
        }
    }

    pub fn open_group_info(&mut self, jid: String, cx: &mut Context<Self>) {
        let bare = bare_jid(&jid);
        let fence = self.next_chat_info_fence();
        self.channel_info_open = false;
        self.contact_info = None;
        self.ensure_shared_media(&bare, MediaHubTab::Media, cx);
        self.group_info = Some(GroupInfoState {
            jid: bare.clone(),
            desc_expanded: false,
            members_modal_open: false,
            members_search: None,
            members_search_sub: None,
            info: None,
            loading: true,
        });
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.load_chat_info(bare.clone());
            cx.spawn(async move |entity: WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    let current = app.chat_info_fence();
                    if let Some(state) = app.group_info.as_mut()
                        && chat_info_reply_lands(fence, current, &state.jid, &bare)
                    {
                        state.loading = false;
                        if let Ok(Ok(info)) = res {
                            state.info = Some(info);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn close_group_info(&mut self, cx: &mut Context<Self>) {
        if self.group_info.take().is_some() {
            cx.notify();
        }
    }

    pub fn toggle_group_info_desc(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.group_info.as_mut() {
            state.desc_expanded = !state.desc_expanded;
            cx.notify();
        }
    }

    pub fn open_group_members_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(state) = self.group_info.as_mut() {
            let input = cx.new(|cx| InputState::new(window, cx).placeholder("Search members…"));
            state.members_search_sub = Some(std::rc::Rc::new(cx.subscribe(
                &input,
                |_, _, event: &gpui_component::input::InputEvent, cx| {
                    if matches!(event, gpui_component::input::InputEvent::Change) {
                        cx.notify();
                    }
                },
            )));
            state.members_search = Some(input);
            state.members_modal_open = true;
            cx.notify();
        }
    }

    pub fn close_group_members_modal(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = self.group_info.as_mut() {
            state.members_modal_open = false;
            state.members_search = None;
            state.members_search_sub = None;
            cx.notify();
        }
    }

    pub fn open_contact_info(&mut self, jid: String, name: String, cx: &mut Context<Self>) {
        let bare = bare_jid(&jid);
        let fence = self.next_chat_info_fence();
        let phone = format_jid_phone(&bare);
        self.channel_info_open = false;
        self.group_info = None;
        self.ensure_shared_media(&bare, MediaHubTab::Media, cx);
        self.contact_info = Some(ContactInfoState {
            jid: bare.clone(),
            name,
            phone,
            info: None,
            loading: true,
        });
        self.demand_sender_avatar(&bare);
        cx.notify();

        if let Some(client) = &self.client {
            let reply = client.load_chat_info(bare.clone());
            cx.spawn(async move |entity: WeakEntity<Self>, cx| {
                let res = reply.await;
                let _ = entity.update(cx, |app, cx| {
                    let current = app.chat_info_fence();
                    if let Some(state) = app.contact_info.as_mut()
                        && chat_info_reply_lands(fence, current, &state.jid, &bare)
                    {
                        state.loading = false;
                        if let Ok(Ok(info)) = res {
                            if state.phone.is_none() {
                                state.phone = info
                                    .phone
                                    .as_deref()
                                    .and_then(format_jid_phone)
                                    .or_else(|| info.phone.clone());
                            }
                            state.info = Some(info);
                        }
                        cx.notify();
                    }
                });
            })
            .detach();
        }
    }

    pub fn close_contact_info(&mut self, cx: &mut Context<Self>) {
        if self.contact_info.take().is_some() {
            cx.notify();
        }
    }

    /// The local row for `jid`, created as a placeholder when the chat is
    /// not loaded yet (a group sender with no direct chat). Mute/favourite
    /// act on the JID either way; the row is what lets the drawer show the
    /// result instead of the action silently doing nothing.
    fn ensure_chat_row(&mut self, jid: &str) -> String {
        let bare = bare_jid(jid);
        if self.find_chat(&bare).is_none() {
            let mut chat = Chat::new(bare.clone());
            if let Some(info) = &self.contact_info
                && info.jid == bare
            {
                chat.name = info.name.clone();
                // Seed what the drawer already knows: a placeholder
                // with no expiration metadata would otherwise hide
                // the known setting the moment mute/favourite
                // materialises this row.
                chat.ephemeral_expiration = info.info.as_ref().and_then(|i| i.ephemeral_expiration);
            }
            self.chats.push(Arc::new(chat));
            self.chats.sort_by(|a, b| chats::chat_list_order(a, b));
            self.invalidate_chat_cache();
        }
        bare
    }

    pub fn starred_view(&self) -> Option<&StarredView> {
        self.starred_view.as_ref()
    }

    /// Open the starred-messages list for one chat, answered by the
    /// daemon's `LoadStarredMessages`.
    pub fn open_starred_messages(
        &mut self,
        chat_jid: String,
        chat_name: String,
        cx: &mut Context<Self>,
    ) {
        let bare = bare_jid(&chat_jid);
        self.starred_generation = self.starred_generation.wrapping_add(1);
        let generation = self.starred_generation;
        self.starred_view = Some(StarredView {
            chat_jid: bare.clone(),
            chat_name,
            messages: None,
            error: None,
            next: None,
            loading_older: false,
            older_error: None,
        });
        self.fetch_starred_page(generation, bare, None, cx);
    }

    /// The starred list's next older page, when the daemon said
    /// there is one. The cursor stays held while the page loads and
    /// after it fails, so retrying asks for that page again rather
    /// than silently returning to page one.
    pub fn load_more_starred_messages(&mut self, cx: &mut Context<Self>) {
        let generation = self.starred_generation;
        let Some(view) = self.starred_view.as_mut() else {
            return;
        };
        if view.messages.is_none() || view.loading_older {
            return;
        }
        let Some(before) = view.next.clone() else {
            return;
        };
        view.loading_older = true;
        view.older_error = None;
        let chat_jid = view.chat_jid.clone();
        self.fetch_starred_page(generation, chat_jid, Some(before), cx);
    }

    /// Ask again for the starred page that failed: page one when
    /// nothing is held yet, otherwise the older page whose cursor
    /// is still held.
    pub fn retry_starred_messages(&mut self, cx: &mut Context<Self>) {
        match self.starred_view.as_ref() {
            Some(view) if view.messages.is_none() && view.error.is_some() => {
                let generation = self.starred_generation;
                let chat_jid = view.chat_jid.clone();
                if let Some(view) = self.starred_view.as_mut() {
                    view.error = None;
                }
                self.fetch_starred_page(generation, chat_jid, None, cx);
            }
            Some(view) if view.older_error.is_some() => self.load_more_starred_messages(cx),
            _ => {}
        }
    }

    fn fetch_starred_page(
        &mut self,
        generation: u64,
        chat_jid: String,
        before: Option<oxidezap_ipc::PageCursor>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = &self.client else {
            if let Some(view) = self
                .starred_view
                .as_mut()
                .filter(|view| view.chat_jid == chat_jid)
            {
                view.loading_older = false;
                if before.is_some() {
                    view.older_error = Some("Not connected to the daemon.".to_string());
                } else {
                    view.error = Some("Not connected to the daemon.".to_string());
                }
            }
            cx.notify();
            return;
        };
        let reply = client.load_starred_messages(chat_jid.clone(), before.clone());
        cx.notify();
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                // Only the list this request was made for may take
                // its answer: closing, reopening, switching chat,
                // or clearing the account bumps the generation, and
                // a page from before that must not land on the new
                // list — nor recreate the one that was closed.
                if app.starred_generation != generation {
                    return;
                }
                if !app
                    .starred_view
                    .as_ref()
                    .is_some_and(|view| view.chat_jid == chat_jid)
                {
                    return;
                }
                // The daemon may have read this page before an
                // unstar this window has since heard: that row
                // is stale on arrival and must not reappear
                // just because the removal only reached the
                // pages already held.
                let res = res.map(|result| {
                    result.map(|mut result| {
                        result.messages.retain(|row| {
                            !app.star_known_unstarred(
                                &[chat_jid.as_str(), row.chat_jid.as_str()],
                                &row.message.id,
                            )
                        });
                        result
                    })
                });
                let Some(view) = app
                    .starred_view
                    .as_mut()
                    .filter(|view| view.chat_jid == chat_jid)
                else {
                    return;
                };
                view.loading_older = false;
                match res {
                    Ok(Ok(result)) => {
                        view.error = None;
                        view.older_error = None;
                        view.next = result.next;
                        match view.messages.as_mut() {
                            Some(held) => merge_starred_page(held, result.messages),
                            None => {
                                let mut held = Vec::new();
                                merge_starred_page(&mut held, result.messages);
                                view.messages = Some(held);
                            }
                        }
                    }
                    Ok(Err(err)) => {
                        if before.is_some() {
                            view.older_error = Some(err.detail);
                        } else {
                            view.error = Some(err.detail);
                        }
                    }
                    Err(_) => {
                        let detail = "The daemon did not respond.".to_string();
                        if before.is_some() {
                            view.older_error = Some(detail);
                        } else {
                            view.error = Some(detail);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn close_starred_messages(&mut self, cx: &mut Context<Self>) -> bool {
        if self.starred_view.take().is_some() {
            self.starred_generation = self.starred_generation.wrapping_add(1);
            cx.notify();
            true
        } else {
            false
        }
    }

    pub fn leave_group_confirmation(&self) -> Option<&LeaveGroupConfirmation> {
        self.leave_group_confirmation.as_ref()
    }

    pub fn request_leave_group(
        &mut self,
        chat_jid: String,
        chat_name: String,
        cx: &mut Context<Self>,
    ) {
        self.request_confirmation(ChatConfirmationKind::LeaveGroup, chat_jid, chat_name, cx);
    }

    pub fn request_clear_chat(
        &mut self,
        chat_jid: String,
        chat_name: String,
        cx: &mut Context<Self>,
    ) {
        self.request_confirmation(ChatConfirmationKind::ClearChat, chat_jid, chat_name, cx);
    }

    pub fn request_delete_chat(
        &mut self,
        chat_jid: String,
        chat_name: String,
        cx: &mut Context<Self>,
    ) {
        self.request_confirmation(ChatConfirmationKind::DeleteChat, chat_jid, chat_name, cx);
    }

    /// Unfollowing asks first, like leaving a group: it is
    /// destructive, and the row only goes once the daemon
    /// agrees — a failed unfollow used to remove the channel
    /// locally anyway and say nothing.
    pub fn request_unfollow_channel(&mut self, chat_jid: String, cx: &mut Context<Self>) {
        let chat_name = self
            .chat_named(&chat_jid)
            .map(|chat| chat.name.clone())
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| chat_jid.clone());
        self.request_confirmation(
            ChatConfirmationKind::UnfollowChannel,
            chat_jid,
            chat_name,
            cx,
        );
    }

    fn request_confirmation(
        &mut self,
        kind: ChatConfirmationKind,
        chat_jid: String,
        chat_name: String,
        cx: &mut Context<Self>,
    ) {
        // A prompt whose request is already in flight owns
        // the modal until its reply lands: replacing it would
        // start a second destructive request over the first.
        if self
            .leave_group_confirmation
            .as_ref()
            .is_some_and(|confirmation| confirmation.busy)
        {
            return;
        }
        self.confirmation_generation = self.confirmation_generation.wrapping_add(1);
        self.leave_group_confirmation = Some(LeaveGroupConfirmation {
            id: self.confirmation_generation,
            chat_jid: bare_jid(&chat_jid),
            chat_name,
            kind,
            busy: false,
        });
        cx.notify();
    }

    pub fn cancel_leave_group(&mut self, cx: &mut Context<Self>) -> bool {
        // The cancel button is disabled while the request
        // runs; dismissing the modal around it must not
        // either, or a second confirmation can overlap the
        // first one's reply.
        if self
            .leave_group_confirmation
            .as_ref()
            .is_some_and(|confirmation| confirmation.busy)
        {
            return false;
        }
        if self.leave_group_confirmation.take().is_some() {
            cx.notify();
            true
        } else {
            false
        }
    }

    /// A message arriving live while a clear of its chat is
    /// in flight is one the clear never covered. Redelivery
    /// of a message the clear did cover protects nothing.
    fn note_clear_arrival(&mut self, jid: &str, message_id: &str) {
        self.pending_clears.note_arrival(jid, message_id);
    }

    /// Settle one clear prompt and take the arrivals every
    /// overlapping clear of this chat must keep. The set is
    /// handed to each prompt as it settles and only dropped
    /// when the last one does, so neither reply order can
    /// remove a message that arrived during the other clear.
    fn take_clear_arrivals(&mut self, jid: &str, prompt_id: u64) -> HashSet<String> {
        self.pending_clears.settle(jid, prompt_id)
    }

    pub fn confirm_leave_group(&mut self, cx: &mut Context<Self>) {
        let Some(confirmation) = self.leave_group_confirmation.as_mut() else {
            return;
        };
        if confirmation.busy {
            return;
        }
        let prompt_id = confirmation.id;
        let jid = confirmation.chat_jid.clone();
        let name = confirmation.chat_name.clone();
        let kind = confirmation.kind;
        let action = match kind {
            ChatConfirmationKind::LeaveGroup => "leave group",
            ChatConfirmationKind::ClearChat => "clear chat",
            ChatConfirmationKind::DeleteChat => "delete chat",
            ChatConfirmationKind::UnfollowChannel => "unfollow channel",
        };
        let Some(client) = &self.client else {
            self.leave_group_confirmation = None;
            self.notify_user(
                format!("Could not {action}: not connected to the daemon."),
                notices::Tone::Problem,
                cx,
            );
            cx.notify();
            return;
        };
        confirmation.busy = true;
        // What this clear is allowed to remove, captured before
        // the request leaves: the session deletes up to the newest
        // message it holds when it runs, so anything arriving
        // while the ack is in flight is kept by WhatsApp and must
        // be kept here too.
        let clear_cutoff = (kind == ChatConfirmationKind::ClearChat)
            .then(|| ClearCutoff::capture(self.chat_named(&jid)));
        if let Some(cutoff) = &clear_cutoff {
            self.pending_clears.begin(&jid, prompt_id, cutoff.clone());
        }
        let epoch = self.account_epoch;
        cx.notify();
        let reply = match kind {
            ChatConfirmationKind::LeaveGroup => client.leave_group(jid.clone()),
            ChatConfirmationKind::ClearChat => client.clear_chat(jid.clone()),
            ChatConfirmationKind::DeleteChat => client.delete_chat(jid.clone()),
            ChatConfirmationKind::UnfollowChannel => client.leave_channel(jid.clone()),
        };
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                if app.account_epoch != epoch {
                    // Confirmed under the previous account: its
                    // chat, prompt and toast are not this
                    // account's to touch.
                    return;
                }
                // Only this request's own prompt is its to close: a
                // later prompt for the same chat (Clear dismissed
                // while running, Delete opened) is a different one.
                if app
                    .leave_group_confirmation
                    .as_ref()
                    .is_some_and(|c| c.id == prompt_id)
                {
                    app.leave_group_confirmation = None;
                }
                if !matches!(res, Ok(Ok(()))) && kind == ChatConfirmationKind::ClearChat {
                    app.take_clear_arrivals(&jid, prompt_id);
                }
                match res {
                    Ok(Ok(())) => match kind {
                        ChatConfirmationKind::LeaveGroup => {
                            if app.group_info.as_ref().is_some_and(|info| info.jid == jid) {
                                app.group_info = None;
                            }
                            app.notify_user(
                                format!("You left \"{name}\""),
                                notices::Tone::Info,
                                cx,
                            );
                        }
                        ChatConfirmationKind::ClearChat => {
                            // The daemon deleted them (keeping starred);
                            // the loaded rows must go too, or the
                            // timeline keeps showing them and a later
                            // history merge never removes them.
                            // Messages that arrived live while the
                            // ack was in flight stay, whatever
                            // timestamp they carry.
                            let arrived = app.take_clear_arrivals(&jid, prompt_id);
                            if let Some(chat) = app.find_chat_mut(&jid) {
                                clear_chat_messages(chat, clear_cutoff.as_ref(), &arrived);
                            }
                            app.invalidate_chat_pages(&jid, cx);
                            app.forget_shared_chat_except(&jid, &arrived);
                            let viewer_kept = app.viewer.read(cx).jid() == Some(jid.as_str())
                                && app
                                    .viewer
                                    .read(cx)
                                    .current_id()
                                    .is_some_and(|id| arrived.contains(id));
                            if !viewer_kept {
                                if app.viewer.read(cx).jid() == Some(jid.as_str()) {
                                    app.stop_viewer_playback(cx);
                                }
                                app.viewer.update(cx, |viewer, cx| {
                                    viewer.close_if_about_any(std::slice::from_ref(&jid), cx);
                                });
                            }
                            app.invalidate_message_cache(&jid, cx);
                            app.invalidate_chat_cache();
                            app.notify_user(
                                format!("Chat \"{name}\" cleared"),
                                notices::Tone::Info,
                                cx,
                            );
                        }
                        ChatConfirmationKind::DeleteChat => {
                            app.invalidate_chat_pages(&jid, cx);
                            app.forget_shared_chat(&jid);
                            if app.group_info.as_ref().is_some_and(|info| info.jid == jid) {
                                app.group_info = None;
                            }
                            if app
                                .contact_info
                                .as_ref()
                                .is_some_and(|info| info.jid == jid)
                            {
                                app.contact_info = None;
                            }
                            app.notify_user(
                                format!("Chat \"{name}\" deleted"),
                                notices::Tone::Info,
                                cx,
                            );
                        }
                        ChatConfirmationKind::UnfollowChannel => {
                            app.channel_info_open = false;
                            app.chats.retain(|chat| chat.jid != jid);
                            if app.preview_channel.as_ref().is_some_and(|p| p.jid == jid) {
                                app.preview_channel = None;
                            }
                            if app.selected_chat.as_deref() == Some(jid.as_str()) {
                                app.selected_chat = None;
                            }
                            app.channel_pages.remove(&jid);
                            app.loading_channel_messages.remove(&jid);
                            app.forget_shared_chat(&jid);
                            app.forget_missing_selection(cx);
                            app.invalidate_chat_cache();
                            app.notify_user(
                                format!("You unfollowed \"{name}\""),
                                notices::Tone::Info,
                                cx,
                            );
                        }
                    },
                    Ok(Err(err)) => {
                        app.notify_user(
                            notices::what_went_wrong(&format!("Could not {action}"), &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    Err(_) => {
                        app.notify_user(
                            format!("Could not {action}: the daemon did not respond."),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn copy_phone_number(&mut self, phone: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(gpui::ClipboardItem::new_string(phone.to_string()));
        self.notify_user("Phone number copied", notices::Tone::Info, cx);
        cx.notify();
    }

    pub fn open_chat_with_contact(
        &mut self,
        jid: String,
        name: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let bare = bare_jid(&jid);
        let known_ephemeral = self
            .contact_info
            .as_ref()
            .filter(|info| info.jid == bare)
            .and_then(|info| info.info.as_ref())
            .and_then(|info| info.ephemeral_expiration);
        self.contact_info = None;
        if self.find_chat(&bare).is_none() {
            let mut chat = Chat::new(bare.clone());
            chat.name = name;
            chat.ephemeral_expiration = known_ephemeral;
            self.chats.push(Arc::new(chat));
            self.chats.sort_by(|a, b| chats::chat_list_order(a, b));
            self.invalidate_chat_cache();
        }
        self.set_destination(Destination::Chats, window, cx);
        self.select_chat(bare, ChatOpen::ToCompose, window, cx);
    }

    pub fn sender_avatar_key_for(&self, jid: &str) -> Option<&str> {
        let bare = bare_jid(jid);
        if self.is_own_number(&bare) {
            return self.self_avatar_key.as_deref();
        }
        if let Some(chat) = self.chat_named(&bare)
            && let Some(key) = chat.avatar_cache_key.as_deref()
        {
            return Some(key);
        }
        self.sender_avatars.get(&bare).map(String::as_str)
    }

    pub fn phone_for_jid(&self, jid: &str) -> Option<String> {
        if let Some(formatted) = format_jid_phone(jid) {
            return Some(formatted);
        }
        let bare = bare_jid(jid);
        let raw_pn = self.sender_phones.get(&bare)?;
        format_jid_phone(raw_pn)
    }

    pub fn demand_sender_phone(&mut self, jid: &str) {
        if !sender_phone_lookup_allowed(&self.app_state) {
            return;
        }
        let bare = bare_jid(jid);
        let now = wacore::time::Instant::now();
        let age = self
            .requested_sender_phones
            .get(&bare)
            .map(|asked| now.saturating_duration_since(*asked));
        if !bare.ends_with("@lid")
            || self.sender_phones.contains_key(&bare)
            || sender_phone_request_is_fresh(age)
        {
            return;
        }
        // Record only a lookup that actually goes out: with
        // no daemon attached nothing was asked, and marking
        // it asked would suppress the real lookup later.
        let Some(session) = &self.client else {
            return;
        };
        self.requested_sender_phones.insert(bare.clone(), now);
        session.resolve_phones(vec![bare]);
    }

    /// Forget unanswered phone lookups, so the next redraw
    /// asks again: a reconnect (or dropping to offline
    /// history) is exactly when the daemon's local store may
    /// have learned numbers an earlier miss hid.
    pub(super) fn forget_sender_phone_requests(&mut self) {
        self.requested_sender_phones.clear();
    }

    pub fn demand_sender_avatar(&mut self, jid: &str) {
        if !matches!(self.app_state, AppState::Connected) {
            return;
        }
        let bare = bare_jid(jid);
        if bare.is_empty() || bare == "Me" {
            return;
        }
        let cache_key = self.sender_avatar_key_for(&bare).map(str::to_owned);
        let picture_id = self
            .chat_named(&bare)
            .and_then(|c| c.avatar_picture_id.clone());
        self.avatar_manager
            .demand_chat(&crate::session::avatar::ChatDemand {
                jid: bare,
                picture_id,
                cache_key,
            });
        if let Some(session) = &self.client {
            self.avatar_manager.flush_demands(session);
        }
    }

    pub fn is_new_list_modal_open(&self) -> bool {
        self.new_list_modal_open
    }

    pub fn new_list_input(&self) -> Option<&Entity<InputState>> {
        self.new_list_input.as_ref()
    }

    pub fn is_new_list_busy(&self) -> bool {
        self.new_list_busy
    }

    pub fn open_new_list_modal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("List name (e.g. Work, Family)"));
        input.update(cx, |state, cx| state.focus(window, cx));
        self.new_list_input = Some(input);
        self.new_list_busy = false;
        self.new_list_generation = self.new_list_generation.wrapping_add(1);
        self.new_list_modal_open = true;
        cx.notify();
    }

    pub fn close_new_list_modal(&mut self, cx: &mut Context<Self>) {
        self.new_list_modal_open = false;
        self.new_list_busy = false;
        self.new_list_input = None;
        // Invalidate any in-flight creation: its reply must not touch a
        // dialog reopened after this dismissal.
        self.new_list_generation = self.new_list_generation.wrapping_add(1);
        cx.notify();
    }

    pub fn submit_new_list(&mut self, cx: &mut Context<Self>) {
        if self.new_list_busy {
            return;
        }
        let name = self
            .new_list_input
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if name.is_empty() {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        self.new_list_busy = true;
        cx.notify();
        let generation = self.new_list_generation;
        let reply = client.create_chat_list(name.clone(), None);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let res = reply.await;
            let _ = entity.update(cx, |app, cx| {
                if app.new_list_generation != generation {
                    // The dialog was dismissed (and maybe reopened) while
                    // this request was in flight; only the outcome is
                    // still worth reporting, never the dialog state.
                    if let Ok(Err(err)) = res {
                        app.notify_user(
                            notices::what_went_wrong("Could not create list", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                        cx.notify();
                    }
                    return;
                }
                app.new_list_busy = false;
                match res {
                    Ok(Ok(())) => {
                        app.new_list_modal_open = false;
                        app.new_list_input = None;
                        app.notify_user(
                            format!("List \"{name}\" created"),
                            notices::Tone::Info,
                            cx,
                        );
                    }
                    Ok(Err(err)) => {
                        app.notify_user(
                            notices::what_went_wrong("Could not create list", &err),
                            notices::Tone::Problem,
                            cx,
                        );
                    }
                    Err(_) => {}
                }
                cx.notify();
            });
        })
        .detach();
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
        cx: &mut Context<Self>,
    ) -> MessageListCache {
        let rows = {
            let Some(chat) = self.find_chat(chat_jid) else {
                return MessageListCache::new(&[], false, typing);
            };
            let filtered_channel_msgs: Option<Vec<ChatMessage>> =
                chat_jid.ends_with("@newsletter").then(|| {
                    chat.messages
                        .iter()
                        .filter(|m| {
                            !(m.channel_server_id.is_none()
                                && m.is_from_me
                                && m.status == oxidezap_core::MessageStatus::Pending)
                        })
                        .cloned()
                        .collect()
                });
            let (messages, is_group) = (
                filtered_channel_msgs
                    .as_deref()
                    .unwrap_or(chat.messages.as_slice()),
                chat.is_group,
            );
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
        // Land a jump whose target a page just delivered, now that
        // the rows exist and the list knows their count.
        if let Some((chat, message_id)) = self.pending_jump.clone()
            && chat == chat_jid
            && let Some(position) = self
                .find_chat(chat_jid)
                .and_then(|chat| chat.messages.iter().position(|m| m.id == message_id))
            && let Some(item_ix) = rows.item_ix_for_message(position)
        {
            self.pending_jump = None;
            self.message_list.scroll_to_reveal_item(item_ix);
        }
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

    fn conversation_visible(&self, jid: &str) -> bool {
        !self.is_media_hub_open() && self.visible_chat.as_deref() == Some(jid)
    }

    fn finish_deferred_read(&mut self, jid: &str, cx: &mut Context<Self>) {
        let Some(intent) = self.owed_reads.get(jid) else {
            return;
        };
        let Some(client) = &self.client else { return };
        let visible = self.conversation_visible(jid)
            && self.window_focused
            && crate::platform::application_is_active();
        if let Some(id) = self
            .find_chat(jid)
            .and_then(|chat| intent.boundary(chat, visible))
        {
            match *intent {
                DeferredRead::Visible => client.mark_chat_read(jid, Some(id)),
                DeferredRead::Explicit { unread, .. } => {
                    let reply = client.mark_sidebar_read(jid, id.clone(), unread);
                    let epoch = self.account_epoch;
                    let target = jid.to_owned();
                    cx.spawn(async move |entity: WeakEntity<Self>, cx| {
                        let accepted = matches!(reply.await, Ok(Ok(())));
                        let _ = entity.update(cx, |app, cx| {
                            if app.account_epoch != epoch {
                                return;
                            }
                            if !accepted {
                                app.notify_user(
                                    crate::tr!(SidebarReadFailed),
                                    notices::Tone::Problem,
                                    cx,
                                );
                            } else if !app.pending_unread.contains_key(&target)
                                && let Some(chat) = app.find_chat_mut(&target)
                                && chat.unread_count == unread
                                && newest_shared_message(chat).as_ref() == Some(&id)
                            {
                                chat.mark_as_read();
                                app.invalidate_chat_cache();
                                app.invalidate_message_cache(&target, cx);
                                cx.notify();
                            }
                        });
                    })
                    .detach();
                }
            }
            self.owed_reads.remove(jid);
        }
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
        let owed = self.owed_reads.contains_key(&jid);
        let Some(chat) = self
            .find_chat(&jid)
            .filter(|chat| chat_read_needs_resume(chat, owed))
        else {
            return;
        };
        let ReadBound::Now(newest) = read_bound(chat) else {
            self.owed_reads.entry(jid).or_insert(DeferredRead::Visible);
            return;
        };
        client.mark_chat_read(&jid, newest);
        self.owed_reads.remove(&jid);
        self.pending_unread.remove(&jid);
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
        self.forward_resume = None;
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
        self.contact_info = None;
        self.group_info = None;
        self.chat_info_generation = self.chat_info_generation.wrapping_add(1);
        self.channel_info_open = false;
        self.close_new_community(cx);
        self.new_list_modal_open = false;
        self.new_list_input = None;
        self.new_list_busy = false;
        self.new_list_generation = self.new_list_generation.wrapping_add(1);
        self.account_epoch = self.account_epoch.wrapping_add(1);
        self.recommended_generation = self.recommended_generation.wrapping_add(1);
        self.close_sidebar_action_panel(cx);
        self.discover_search_input = None;
        self.discover_search_sub = None;
        self.close_status_privacy(cx);
        self.create_channel_name_input = None;
        self.create_channel_name_sub = None;
        self.create_channel_desc_input = None;
        self.create_channel_emoji_draft = (None, 0);
        self.new_chat_phone_input = None;
        self.recommended_channels.clear();
        self.discover_channels_loading = false;
        self.preview_channel = None;
        self.pending_clears.clear();
        self.channel_pages.clear();
        self.loading_channel_messages.clear();
        self.following_channels.clear();
        self.starred_view = None;
        self.pending_jump = None;
        self.starred_generation = self.starred_generation.wrapping_add(1);
        self.leave_group_confirmation = None;
        self.media_hub_open = false;
        self.media_hub_chat = None;
        self.shared_media.clear();
        self.deleted_shared_messages.clear();
        self.stars.forget_account();
        self.collapsed_communities.clear();
        self.selected_chat = None;
        self.visible_chat = None;
        self.retained_chat = None;
        self.departed_chats.clear();
        self.archived_scan.clear();
        self.forget_paging(cx);
        self.pending_unread.clear();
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
        // Numbers one account's store knew are not the next
        // account's to display or copy, and its unanswered
        // lookups must not suppress the new account's own.
        self.sender_phones.clear();
        self.requested_sender_phones.clear();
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
        self.stop_viewer_playback(cx);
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

    pub fn reaction_details_for(&self) -> Option<&str> {
        self.reaction_details_for.as_deref()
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
        let from_list = self.chats.iter().find(|c| c.jid == jid);
        let from_preview = self.preview_channel.as_ref().filter(|p| p.jid == jid);
        match (from_list, from_preview) {
            (Some(listed), Some(preview))
                if listed.name.is_empty()
                    || listed.name == "Channel"
                    || listed
                        .channel_info
                        .as_ref()
                        .is_none_or(|info| info.subscriber_count == 0 && !info.following) =>
            {
                Some(preview)
            }
            (Some(listed), _) => Some(listed),
            (None, Some(preview)) => Some(preview),
            (None, None) => None,
        }
    }

    fn find_chat_mut(&mut self, jid: &str) -> Option<&mut Chat> {
        if let Some(chat) = self.chats.iter_mut().find(|c| c.jid == jid) {
            return Some(Arc::make_mut(chat));
        }
        self.preview_channel
            .as_mut()
            .filter(|p| p.jid == jid)
            .map(Arc::make_mut)
    }

    fn add_message_to_chat(&mut self, jid: &str, message: ChatMessage, cx: &mut App) -> bool {
        self.note_clear_arrival(jid, &message.id);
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
            self.pending_unread.remove(jid);
            self.owed_reads.remove(jid);
            self.drafts.remove(jid);
        }
        self.forget_missing_selection(cx);
        if self
            .viewer
            .read(cx)
            .jid()
            .is_some_and(|jid| gone.iter().any(|gone| gone == jid))
        {
            self.stop_viewer_playback(cx);
        }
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
            // Opening a conversation leaves any contact/group/channel
            // drawer behind; otherwise the old drawer's stage keeps
            // covering the newly selected chat.
            self.contact_info = None;
            self.group_info = None;
            self.channel_info_open = false;
        }
        if self
            .pending_jump
            .as_ref()
            .is_some_and(|(chat, _)| chat != &jid)
        {
            self.pending_jump = None;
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
        let owed = self.owed_reads.contains_key(&jid);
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
                    self.owed_reads
                        .entry(jid.clone())
                        .or_insert(DeferredRead::Visible);
                    mark_locally = true;
                }
            }
        }

        let first_unread_id: Option<String> = self.find_chat(&jid).and_then(|chat| {
            if chat.unread_count == 0 || chat.messages.is_empty() {
                return None;
            }
            chat.messages
                .iter()
                .find(|m| !m.is_from_me && !m.is_read)
                .or_else(|| {
                    chat.messages.get(
                        chat.messages
                            .len()
                            .saturating_sub(chat.unread_count as usize),
                    )
                })
                .map(|m| m.id.clone())
        });

        if mark_locally {
            self.pending_unread.remove(&jid);
        }
        if mark_locally && let Some(chat) = self.find_chat_mut(&jid) {
            chat.mark_as_read();
            self.invalidate_chat_cache();
            self.invalidate_message_cache(&jid, cx);
        }

        self.request_group_members(&jid);
        if jid.ends_with("@newsletter") {
            self.fetch_channel_messages(jid.clone(), None, false, cx);
        }
        if let Some(unread_id) = first_unread_id {
            self.jump_to_message(&unread_id, cx);
        } else {
            self.scroll_to_last_message();
        }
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
        let playing = self.playing_video_key().cloned();
        for (key, player) in &mut self.video_players {
            if Some(key) != playing.as_ref() {
                player.release_decoder();
            }
        }
    }

    fn start_video_update_task(&mut self, cx: &mut Context<Self>) {
        self.video_update_task = None;
        self.release_idle_decoders();

        let key = self.playing_video_key().cloned();
        let completion_rx = key
            .as_ref()
            .and_then(|key| self.video_players.get_mut(key))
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
                        let key = app.playing_video_key().cloned();
                        if let Some(ref key) = key
                            && let Some(player) = app.video_players.get_mut(key)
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
        self.note_clear_arrival(&chat_jid, &message.id);
        if !message.is_from_me
            && !message.is_read
            && matches!(
                self.owed_reads.get(&chat_jid),
                Some(DeferredRead::Explicit { .. })
            )
        {
            self.owed_reads.remove(&chat_jid);
        }
        let jid = chat_jid.parse::<Jid>().ok();
        let is_group = jid.as_ref().is_some_and(|j| j.is_group());
        let is_status = jid.as_ref().is_some_and(|j| j.is_status_broadcast());

        let read_now = read_is_allowed(
            self.window_focused,
            crate::platform::application_is_active(),
            self.conversation_visible(&chat_jid),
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
        (author, alias): (Option<&str>, Option<&str>),
        sender: String,
        emoji: String,
        cx: &mut App,
    ) {
        if let Some(chat) = self.find_chat_mut(&chat_jid)
            && let Some(row) = chat.messages.iter_mut().find(|row| {
                row.id == message_id
                    && (row.accepts_reaction(author)
                        || alias.is_some_and(|alt| {
                            !alt.is_empty() && !row.is_from_me && row.accepts_reaction(Some(alt))
                        }))
            })
        {
            row.add_reaction(emoji, sender);
            self.invalidate_message_cache(&chat_jid, cx);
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

#[derive(Debug, PartialEq, Eq)]
enum DeferredRead {
    Visible,
    Explicit {
        through: Option<chrono::DateTime<chrono::Utc>>,
        unread: u32,
    },
}

impl DeferredRead {
    fn boundary(&self, chat: &Chat, visible: bool) -> Option<String> {
        match self {
            Self::Visible if !visible => None,
            Self::Explicit {
                through: Some(through),
                ..
            } => chat
                .messages
                .iter()
                .rev()
                .find(|message| {
                    message.timestamp <= *through
                        && message.system.is_none()
                        && !is_local_id(&message.id)
                })
                .map(|message| message.id.clone()),
            _ => newest_shared_message(chat),
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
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

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum MediaHubTab {
    #[default]
    Media,
    Docs,
    Links,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MediaSentBy {
    #[default]
    All,
    You,
    Others,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum MediaSortBy {
    #[default]
    Newest,
    Oldest,
}

/// Which account and which opening of a chat-info drawer a
/// reply belongs to. The JID alone cannot tell: an account
/// switch clears the drawer and increments the epoch, but
/// reopening the same contact recreates the matching JID,
/// and the daemon answers the captured session's request
/// with no generation check of its own.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ChatInfoFence {
    epoch: u64,
    generation: u64,
}

/// Whether a chat-info reply may land in the drawer now
/// open: same account, same opening, same chat.
fn chat_info_reply_lands(
    captured: ChatInfoFence,
    current: ChatInfoFence,
    drawer_jid: &str,
    asked_jid: &str,
) -> bool {
    captured == current && drawer_jid == asked_jid
}

#[derive(Clone)]
pub struct ContactInfoState {
    pub jid: String,
    pub name: String,
    pub phone: Option<String>,
    pub info: Option<oxidezap_core::ChatInfo>,
    pub loading: bool,
}

#[derive(Clone)]
pub struct GroupInfoState {
    pub jid: String,
    pub desc_expanded: bool,
    pub members_modal_open: bool,
    pub members_search: Option<Entity<InputState>>,
    members_search_sub: Option<std::rc::Rc<gpui::Subscription>>,
    pub info: Option<oxidezap_core::ChatInfo>,
    pub loading: bool,
}

/// Where a shared-media page continues: `(timestamp_ms, seq, id)`
/// of its oldest held item.
pub type SharedMediaCursor = (i64, Option<i64>, String);

/// One chat's shared-media page for one hub tab, as fetched from
/// the daemon's `LoadSharedMedia`, newest first.
#[derive(Default)]
pub struct SharedMediaPage {
    pub items: Vec<oxidezap_core::SharedMediaItem>,
    pub has_more: bool,
    pub loading: bool,
    pub error: Option<String>,
    /// Keep the canonical spelling even when a refresh returns an empty page.
    alias: Option<String>,
    refresh_pending: bool,
    /// The request currently allowed to land on this page.
    generation: u64,
    /// The cursor of the request that failed, when it was an older
    /// page: retry asks for that page again. `None` with an error
    /// means page one itself failed.
    failed_cursor: Option<SharedMediaCursor>,
}

impl SharedMediaPage {
    fn has_alias(&self, jid: &str) -> bool {
        self.alias.as_deref() == Some(jid) || self.items.iter().any(|item| item.chat_jid == jid)
    }

    fn fail(&mut self, error: String, cursor: Option<SharedMediaCursor>) {
        self.loading = false;
        // A page-one retry already includes any queued history changes.
        // An older-page retry still owes a refresh of the loaded range.
        self.refresh_pending &= cursor.is_some();
        self.failed_cursor = cursor;
        self.error = Some(error);
    }
}

fn shared_refresh_cursor(
    items: &[oxidezap_core::SharedMediaItem],
    has_more: bool,
    through: (i64, Option<i64>),
    previous: Option<(i64, Option<i64>)>,
) -> Option<SharedMediaCursor> {
    let last = items.last()?;
    let key = (last.timestamp_ms, last.seq);
    (has_more && key > through && previous.is_none_or(|prior| key < prior))
        .then(|| (key.0, key.1, last.message_id.clone()))
}

/// Whether `ensure_shared_media` should ask, and at which cursor:
/// `None` while a page is held or loading, otherwise the failed
/// request's own cursor (`None` inside for page one). Retry is the
/// request that failed, not a silent return to page one.
fn shared_retry_cursor(page: Option<&SharedMediaPage>) -> Option<Option<SharedMediaCursor>> {
    match page {
        Some(page) if page.loading || page.error.is_none() => None,
        Some(page) => Some(page.failed_cursor.clone()),
        None => Some(None),
    }
}

/// Whether a shared-media reply may land on this page: only the
/// request the page is currently waiting on. A page recreated after
/// a clear carries a newer generation, so the pre-clear reply is
/// refused rather than mixing its rows into the new page.
fn shared_reply_lands(page: &SharedMediaPage, generation: u64) -> bool {
    page.generation == generation
}

impl MediaHubTab {
    fn shared_tab(self) -> oxidezap_core::SharedMediaTab {
        match self {
            MediaHubTab::Media => oxidezap_core::SharedMediaTab::Media,
            MediaHubTab::Docs => oxidezap_core::SharedMediaTab::Docs,
            MediaHubTab::Links => oxidezap_core::SharedMediaTab::Links,
        }
    }
}

/// A shared-media item as a message, for the surfaces that act on
/// one (viewer, forward, star) when the timeline never loaded it.
fn shared_item_message(item: &oxidezap_core::SharedMediaItem) -> ChatMessage {
    let mut message = if item.is_from_me {
        ChatMessage::new_outgoing(item.message_id.clone(), item.text.clone())
    } else {
        ChatMessage::new_incoming(
            item.message_id.clone(),
            item.chat_jid.clone(),
            item.text.clone(),
        )
    };
    message.sender_name.clone_from(&item.sender_name);
    message.timestamp =
        chrono::DateTime::from_timestamp_millis(item.timestamp_ms).unwrap_or_default();
    message.is_text = item.media.is_none();
    message.media = item.media.clone();
    message.starred = item.starred;
    message.is_read = true;
    message
}

/// The starred-messages modal for one chat: `messages` is `None`
/// while the first page is in flight, `error` when it was refused.
/// `next` is where the held pages stop — `None` at the end of the
/// list — and it is kept while an older page loads or after it
/// fails (`older_error`), so retry asks for that page again.
pub struct StarredView {
    pub chat_jid: String,
    pub chat_name: String,
    pub messages: Option<Vec<oxidezap_ipc::StarredMessage>>,
    pub error: Option<String>,
    pub next: Option<oxidezap_ipc::PageCursor>,
    pub loading_older: bool,
    pub older_error: Option<String>,
}

/// Append one starred page to the rows already held, skipping any
/// message already listed: a page asked for twice — a retry after
/// a refusal the daemon had in fact answered, say — must not draw
/// its rows twice.
fn merge_starred_page(
    held: &mut Vec<oxidezap_ipc::StarredMessage>,
    page: Vec<oxidezap_ipc::StarredMessage>,
) {
    for mut starred in page {
        if !held.iter().any(|row| row.message.id == starred.message.id) {
            // The modal draws text and a sender, never the media:
            // retaining each page's bytes here kept every starred
            // photo and video resident until the modal closed,
            // outside every budget. The keys and descriptors stay,
            // so the row still names where its media lives; the
            // timeline or shared page that actually draws it owns
            // the bytes and their budget.
            if let Some(media) = starred.message.media.as_mut() {
                media.data = std::sync::Arc::new(Vec::new());
            }
            held.push(starred);
        }
    }
}

/// All star records this window holds, the sequence that orders
/// their writes, and the account epoch they belong to. Clearing
/// the account view bumps the epoch, so a toggle reply from the
/// old account can neither write a record nor toast into the new
/// one.
#[derive(Default)]
struct StarState {
    records: HashMap<(String, String), StarRecord>,
    seq: u64,
    epoch: u64,
}

impl StarState {
    fn next_seq(&mut self) -> u64 {
        self.seq = self.seq.wrapping_add(1);
        self.seq
    }

    fn forget_account(&mut self) {
        self.records.clear();
        self.epoch = self.epoch.wrapping_add(1);
    }
}

/// One message's star state: the last value the daemon is known
/// to hold, plus every toggle still in flight in request order.
/// What surfaces offer is the newest pending target, or the
/// settled value when nothing is in flight — so two quick toggles
/// that both fail settle back on the value before either, never
/// on the first toggle's optimistic display.
#[derive(Clone)]
struct StarRecord {
    settled: bool,
    /// Sequence of the newest toggle whose success set `settled`;
    /// an older success landing late must not overwrite it.
    settled_seq: u64,
    pending: Vec<(u64, bool)>,
    /// Sequence of the last write, to pick the newest copy when
    /// spellings were recorded before they were known to match.
    revision: u64,
    /// `settled` came only from a shared page's snapshot, with
    /// no toggle ack or daemon event since. A history reload
    /// that lands after the seed is a newer snapshot, so its
    /// flag outranks this one: a missed unstar picked up by
    /// the reload must not leave the gallery offering Unstar
    /// and the next click sending another unstar.
    seeded: bool,
}

impl StarRecord {
    fn settled(starred: bool) -> Self {
        Self {
            settled: starred,
            settled_seq: 0,
            pending: Vec::new(),
            revision: 0,
            seeded: false,
        }
    }

    fn seeded(starred: bool) -> Self {
        Self {
            seeded: true,
            ..Self::settled(starred)
        }
    }

    fn displayed(&self) -> bool {
        // Only a toggle newer than the settled value may
        // override it: when the newer of two quick toggles
        // lands first, the older one still in flight is
        // already superseded and must not resurrect its
        // target until it happens to resolve.
        self.pending
            .iter()
            .rev()
            .find(|&&(seq, _)| seq > self.settled_seq)
            .map_or(self.settled, |&(_, target)| target)
    }

    fn begin(&mut self, seq: u64, target: bool) {
        self.pending.push((seq, target));
        self.revision = seq;
    }

    fn resolve(&mut self, seq: u64, succeeded: bool, revision: u64) {
        if let Some(index) = self.pending.iter().position(|&(pending, _)| pending == seq) {
            let (_, target) = self.pending.remove(index);
            if succeeded && seq > self.settled_seq {
                self.settled = target;
                self.settled_seq = seq;
                self.seeded = false;
                // Older toggles still in flight are superseded
                // by this landing; dropping them here keeps
                // `pending` meaning "can still change the
                // display", which the settled check relies on.
                self.pending.retain(|&(pending, _)| pending > seq);
            }
        }
        self.revision = revision;
    }

    fn heard(&mut self, starred: bool, revision: u64) {
        self.settled = starred;
        self.seeded = false;
        self.revision = revision;
    }
}

/// One in-flight star toggle, carried from `begin_star_toggle`
/// to `resolve_star_toggle`.
struct StarToggle {
    target: bool,
    seq: u64,
    epoch: u64,
}

/// Which destructive chat action a confirmation is asking about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChatConfirmationKind {
    LeaveGroup,
    ClearChat,
    DeleteChat,
    UnfollowChannel,
}

/// A pending destructive chat confirmation (exit group, clear, delete).
pub struct LeaveGroupConfirmation {
    /// Which prompt this is; a reply closes only its own.
    pub id: u64,
    pub chat_jid: String,
    pub chat_name: String,
    pub kind: ChatConfirmationKind,
    pub busy: bool,
}

#[derive(Clone)]
pub struct StickerPackInfoModal {
    pub chat_jid: String,
    pub message_id: String,
    pub pack: oxidezap_core::StickerPackContent,
    pub cover: Option<RetainedImage>,
}

/// How many channel posts one server fetch asks for.
const CHANNEL_PAGE_SIZE: u32 = 30;

/// Where a channel's server-side paging stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChannelPage {
    Loading {
        before: Option<u64>,
        /// The older cursor already reached before a newest
        /// refetch, so reopening a channel does not rewind
        /// paging to the first page.
        resume: Option<u64>,
        /// Which fetch this is. Two fetches of one channel can
        /// carry identical `before`/`resume` — across an
        /// account switch, or an unfollow and reopen — and
        /// only the generation tells their replies apart.
        generation: u64,
    },
    /// A full page landed; older posts continue before this
    /// server id, the oldest of that page.
    More { oldest: u64 },
    /// A short page (or one with no usable cursor) landed:
    /// the beginning of the channel is held.
    Done,
    /// The older page before this cursor failed; parked
    /// until a reconnect or a reopen, never re-asked from
    /// render. The store answers older posts meanwhile.
    Failed { oldest: u64 },
}

/// The paging state after a page lands. Only a full page
/// whose oldest server id actually advances the cursor
/// promises another page; anything else is the beginning,
/// so scrolling to the top cannot ask forever.
/// The chat a confirmed follow installs: the preview the
/// user was reading, posts and all, with the click-time
/// snapshot folded in — never the snapshot alone, which
/// predates any page that landed while the join was
/// pending.
fn followed_chat(mut snapshot: Chat, preview: Option<Chat>) -> Chat {
    fn mark_following(chat: &mut Chat) {
        if let Some(info) = chat.channel_info.as_mut() {
            info.following = true;
        } else {
            chat.channel_info = Some(oxidezap_core::ChannelInfo {
                following: true,
                ..Default::default()
            });
        }
    }
    // Only a snapshot that carries channel info may replace
    // the preview's; an empty one says nothing about the
    // channel and must not blank its subscriber count.
    if snapshot.channel_info.is_some() {
        mark_following(&mut snapshot);
    }
    let Some(mut chat) = preview else {
        mark_following(&mut snapshot);
        return snapshot;
    };
    chat.merge_history(snapshot);
    mark_following(&mut chat);
    chat
}

fn channel_page_after(
    fetched: usize,
    requested: u32,
    oldest: Option<u64>,
    before: Option<u64>,
) -> ChannelPage {
    match oldest {
        Some(oldest)
            if fetched >= requested as usize && before.is_none_or(|before| oldest < before) =>
        {
            ChannelPage::More { oldest }
        }
        _ => ChannelPage::Done,
    }
}

/// Whether a channel fetch's reply is still the one the
/// channel is waiting for. The whole loading state must
/// match, generation included: a cleared-then-recreated
/// `Loading { before: None, resume: None }` under a new
/// account is a different fetch asking the same question.
fn channel_reply_is_current(current: Option<&ChannelPage>, loading: &ChannelPage) -> bool {
    current == Some(loading)
}

/// The loaded messages a clear request covers, captured when it
/// is sent. Messages outside it — arriving while the ack was in
/// flight, past the newest loaded timestamp — are ones WhatsApp
/// kept, so the local clear keeps them too. An older page loaded
/// in the same window is still covered by the timestamp: the
/// daemon deleted it whether this window had paged it in or not.
#[derive(Clone)]
struct ClearCutoff {
    ids: std::collections::HashSet<String>,
    cutoff_ms: i64,
}

impl ClearCutoff {
    fn capture(chat: Option<&Chat>) -> Self {
        let messages = chat.map_or(&[][..], |chat| &chat.messages);
        Self {
            ids: messages.iter().map(|message| message.id.clone()).collect(),
            cutoff_ms: messages
                .iter()
                .map(|message| message.timestamp.timestamp_millis())
                .max()
                .unwrap_or_else(|| oxidezap_core::time::now_utc().timestamp_millis()),
        }
    }

    fn covers(&self, message: &ChatMessage) -> bool {
        self.ids.contains(&message.id) || message.timestamp.timestamp_millis() <= self.cutoff_ms
    }
}

/// One clear in flight: its prompt and what it may remove.
struct PendingClear {
    prompt_id: u64,
    cutoff: ClearCutoff,
}

/// Every clear in flight for one chat, plus the messages
/// that arrived live while any of them ran. Arrivals belong
/// to the chat, not to one prompt: a second clear confirmed
/// over the first inherits them, and whichever reply lands
/// first must keep them — the other clear is still going to
/// settle over the same rows. They are dropped only when
/// the last overlapping clear settles.
#[derive(Default)]
struct PendingClears {
    clears: Vec<PendingClear>,
    arrived: HashSet<String>,
}

/// Clears in flight, by chat.
#[derive(Default)]
struct ClearLedger {
    by_chat: HashMap<String, PendingClears>,
}

impl ClearLedger {
    fn begin(&mut self, jid: &str, prompt_id: u64, cutoff: ClearCutoff) {
        self.by_chat
            .entry(jid.to_string())
            .or_default()
            .clears
            .push(PendingClear { prompt_id, cutoff });
    }

    /// A live arrival is protected unless every clear in
    /// flight already covered it: redelivery of a covered
    /// message protects nothing, but a message only the
    /// newer clear covered was kept by the older one and
    /// must survive its reply.
    fn note_arrival(&mut self, jid: &str, message_id: &str) {
        if let Some(pending) = self.by_chat.get_mut(jid)
            && pending
                .clears
                .iter()
                .any(|clear| !clear.cutoff.ids.contains(message_id))
        {
            pending.arrived.insert(message_id.to_string());
        }
    }

    /// Settle one prompt: the arrivals it must keep, shared
    /// with any clear still in flight and forgotten only
    /// when none is.
    fn settle(&mut self, jid: &str, prompt_id: u64) -> HashSet<String> {
        let Some(pending) = self.by_chat.get_mut(jid) else {
            return HashSet::new();
        };
        pending.clears.retain(|clear| clear.prompt_id != prompt_id);
        let arrived = pending.arrived.clone();
        if pending.clears.is_empty() {
            self.by_chat.remove(jid);
        }
        arrived
    }

    fn clear(&mut self) {
        self.by_chat.clear();
    }
}

/// Drop a cleared chat's loaded messages, keeping the starred ones
/// the daemon kept, any that arrived while the clear was in
/// flight, and any the clear never covered; re-derive the list
/// preview from what remains.
fn clear_chat_messages(chat: &mut Chat, cutoff: Option<&ClearCutoff>, arrived: &HashSet<String>) {
    chat.messages.retain(|message| {
        message.starred
            || arrived.contains(&message.id)
            || cutoff.is_some_and(|cutoff| !cutoff.covers(message))
    });
    let kept: std::collections::HashSet<&str> =
        chat.messages.iter().map(|m| m.id.as_str()).collect();
    chat.pinned_messages
        .retain(|pin| kept.contains(pin.message_id.as_str()));
    match chat.messages.last() {
        Some(newest) => {
            chat.last_message = Some(newest.preview_text());
            chat.last_message_time = Some(newest.timestamp);
        }
        None => {
            chat.last_message = None;
            chat.last_message_time = None;
        }
    }
    // Unread belongs to what remains: a message that arrived
    // during the clear is still unread, everything the clear
    // covered is gone.
    let kept_unstarred = chat.messages.iter().any(|message| !message.starred);
    chat.unread_count = if kept_unstarred {
        chat.messages
            .iter()
            .filter(|message| !message.is_from_me && !message.is_read)
            .count() as u32
    } else {
        0
    };
    chat.manually_unread &= kept_unstarred;
}

/// Format a WhatsApp PN JID (`"557197108211@s.whatsapp.net"`) or raw digits into
/// a readable international phone string (`"+55 71 9710 8211"`). Returns `None`
/// for groups, channels, LIDs, or non-numeric addresses.
pub fn format_jid_phone(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    let user = if let Some((u, domain)) = trimmed.split_once('@') {
        if domain != "s.whatsapp.net" && domain != "c.us" {
            return None;
        }
        u.split(':').next().unwrap_or(u)
    } else {
        trimmed.strip_prefix('+').unwrap_or(trimmed)
    };
    let digits: String = user.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < 7 || digits.len() > 15 {
        return None;
    }
    let cc_len = if digits.starts_with('1') || digits.starts_with('7') {
        1
    } else if matches!(
        &digits[..2],
        "20" | "27"
            | "30"
            | "31"
            | "32"
            | "33"
            | "34"
            | "36"
            | "39"
            | "40"
            | "41"
            | "43"
            | "44"
            | "45"
            | "46"
            | "47"
            | "48"
            | "49"
            | "51"
            | "52"
            | "53"
            | "54"
            | "55"
            | "56"
            | "57"
            | "58"
            | "60"
            | "61"
            | "62"
            | "63"
            | "64"
            | "65"
            | "66"
            | "81"
            | "82"
            | "84"
            | "86"
            | "90"
            | "91"
            | "92"
            | "93"
            | "94"
            | "95"
            | "98"
    ) {
        2
    } else {
        3
    };
    let (cc, rest) = digits.split_at(cc_len.min(digits.len()));
    let mut groups: Vec<&str> = Vec::new();
    match rest.len() {
        10 => {
            groups.push(&rest[..3]);
            groups.push(&rest[3..6]);
            groups.push(&rest[6..]);
        }
        9 => {
            groups.push(&rest[..2]);
            groups.push(&rest[2..5]);
            groups.push(&rest[5..]);
        }
        8 => {
            groups.push(&rest[..4]);
            groups.push(&rest[4..]);
        }
        _ => {
            let mut i = 0;
            while i < rest.len() {
                let end = (i + 3).min(rest.len());
                groups.push(&rest[i..end]);
                i = end;
            }
        }
    }
    Some(format!("+{cc} {}", groups.join(" ")))
}

fn bare_jid(raw: &str) -> String {
    let Some((user, domain)) = raw.split_once('@') else {
        return raw.to_string();
    };
    let base_user = user.split(':').next().unwrap_or(user);
    format!("{base_user}@{domain}")
}

fn timeline_may_page(visible: Option<&str>, anchored: Option<&str>, chat_jid: &str) -> bool {
    visible == Some(chat_jid) && anchored == Some(chat_jid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;
    use oxidezap_core::fixtures;

    #[gpui::test]
    fn closing_sidebar_cancels_discovery_and_drops_private_drafts(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            app.discover_results
                .push(fixtures::chat("example@newsletter", 0));
            let generation = app.discover_generation;
            app.close_sidebar_action_panel(cx);
            assert_ne!(app.discover_generation, generation);
            assert!(app.discover_results.is_empty());
            app.recommended_channels
                .push(fixtures::chat("suggestion@newsletter", 0));
            assert!(app.discovery_rows(true).is_empty());
            assert_eq!(app.discovery_rows(false).len(), 1);
            let privacy_generation = app.status_privacy_generation;
            app.status_privacy_open = true;
            app.status_privacy = Some(oxidezap_ipc::StatusPrivacyDto {
                mode: "allowlist".into(),
                user_jids: vec![fixtures::PEER.into()],
                custom_lists: vec![],
            });
            app.status_privacy_draft_jids.push(fixtures::PEER.into());
            app.close_status_privacy(cx);
            assert_ne!(privacy_generation, app.status_privacy_generation);
            assert!(app.status_privacy.is_none());
            assert!(app.status_privacy_draft_jids.is_empty());
        });
    }

    #[gpui::test]
    fn privacy_drafts_require_a_loaded_audience(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        let handle = cx.open_window(gpui::size(gpui::px(800.), gpui::px(600.)), |_, _| {
            gpui::Empty
        });
        handle
            .update(cx, |_, window, cx| {
                app.update(cx, |app, cx| {
                    app.status_privacy_open = true;
                    app.set_status_privacy_mode("blacklist", window, cx);
                    assert!(app.status_privacy_picker.is_none());
                    app.status_privacy = Some(oxidezap_ipc::StatusPrivacyDto {
                        mode: "blacklist".into(),
                        user_jids: vec![fixtures::PEER.into()],
                        custom_lists: vec![],
                    });
                    app.set_status_privacy_mode("blacklist", window, cx);
                    assert_eq!(app.status_privacy_draft_jids(), [fixtures::PEER]);
                    app.close_status_privacy_picker(cx);
                    assert!(app.begin_privacy_save(cx).is_some());
                    assert!(app.begin_privacy_save(cx).is_none());
                    app.set_status_privacy_mode("close_friends", window, cx);
                    assert!(app.status_privacy_picker.is_none());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn tab_changes_retire_sidebar_requests_and_close_member_search(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        let handle = cx.open_window(gpui::size(gpui::px(800.), gpui::px(600.)), |_, _| {
            gpui::Empty
        });
        handle
            .update(cx, |_, window, cx| {
                app.update(cx, |app, cx| {
                    app.open_group_info(fixtures::GROUP.into(), cx);
                    app.open_group_members_modal(window, cx);
                    assert!(
                        app.group_info
                            .as_ref()
                            .unwrap()
                            .members_search_sub
                            .is_some()
                    );
                    app.close_group_members_modal(cx);
                    assert!(
                        app.group_info
                            .as_ref()
                            .unwrap()
                            .members_search_sub
                            .is_none()
                    );
                    app.sidebar_action_panel = Some(SidebarActionPanel::CreateChannel);
                    app.create_channel_busy = true;
                    let generation = app.sidebar_form_generation;
                    app.set_destination(Destination::Calls, window, cx);
                    assert_ne!(app.sidebar_form_generation, generation);
                    assert!(app.sidebar_action_panel.is_none());
                    assert!(!app.create_channel_busy);
                    app.sidebar_action_panel = Some(SidebarActionPanel::NewChat);
                    let generation = app.sidebar_form_generation;
                    app.set_destination(Destination::Status, window, cx);
                    assert_ne!(app.sidebar_form_generation, generation);
                    assert!(app.sidebar_action_panel.is_none());
                });
            })
            .unwrap();
    }

    #[gpui::test]
    fn history_refresh_expires_only_the_affected_shared_pages(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            for jid in [fixtures::PEER, fixtures::GROUP] {
                app.shared_media
                    .insert((jid.into(), MediaHubTab::Media), SharedMediaPage::default());
            }
            app.handle_event(
                oxidezap_core::UiEvent::HistoryLoaded {
                    chats: vec![fixtures::chat(fixtures::PEER, 0)],
                    complete: false,
                    next: None,
                },
                cx,
            );
            assert!(
                app.shared_media_page(fixtures::PEER, MediaHubTab::Media)
                    .is_none()
            );
            assert!(
                app.shared_media_page(fixtures::GROUP, MediaHubTab::Media)
                    .is_some()
            );
        });
    }

    #[test]
    fn a_shared_retry_asks_for_the_page_that_failed() {
        let cursor = (42, Some(7), "m42".to_string());
        let mut page = SharedMediaPage {
            error: Some("refused".into()),
            failed_cursor: Some(cursor.clone()),
            ..Default::default()
        };
        assert_eq!(shared_retry_cursor(Some(&page)), Some(Some(cursor)));
        // Page one failing retries page one.
        page.failed_cursor = None;
        assert_eq!(shared_retry_cursor(Some(&page)), Some(None));
        // A held or loading page is not re-asked.
        page.error = None;
        assert_eq!(shared_retry_cursor(Some(&page)), None);
        page.loading = true;
        page.error = Some("refused".into());
        assert_eq!(shared_retry_cursor(Some(&page)), None);
        assert_eq!(shared_retry_cursor(None), Some(None));
    }

    /// A phone lookup reads the daemon's local store: it
    /// goes out offline, an unanswered one expires instead
    /// of hiding a number sync learns later, and asking
    /// with no daemon attached records nothing.
    #[gpui::test]
    fn a_sender_phone_lookup_is_local_and_expires(cx: &mut TestAppContext) {
        assert!(sender_phone_lookup_allowed(&AppState::Connected));
        assert!(sender_phone_lookup_allowed(&AppState::Offline));
        assert!(sender_phone_lookup_allowed(&AppState::OfflineLoggedOut {
            message: String::new()
        }));
        assert!(!sender_phone_lookup_allowed(&AppState::Loading));
        assert!(!sender_phone_request_is_fresh(None));
        assert!(sender_phone_request_is_fresh(Some(
            SENDER_PHONE_RETRY_AFTER / 2
        )));
        assert!(!sender_phone_request_is_fresh(Some(
            SENDER_PHONE_RETRY_AFTER
        )));
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, _cx| {
            app.app_state = AppState::Offline;
            app.demand_sender_phone("123@lid");
            assert!(
                app.requested_sender_phones.is_empty(),
                "no daemon attached: nothing was asked"
            );
            app.requested_sender_phones
                .insert("123@lid".into(), wacore::time::Instant::now());
            app.forget_sender_phone_requests();
            assert!(app.requested_sender_phones.is_empty());
        });
    }

    /// Reopening the same contact under a replacement
    /// account recreates the matching JID, so the fence —
    /// account epoch and drawer generation — is what keeps
    /// the previous account's info, common groups included,
    /// out of the new drawer.
    #[test]
    fn a_chat_info_reply_lands_only_in_its_own_drawer() {
        let asked = ChatInfoFence {
            epoch: 1,
            generation: 2,
        };
        let jid = "5511999@s.whatsapp.net";
        assert!(chat_info_reply_lands(asked, asked, jid, jid));
        // Same contact, replacement account.
        assert!(!chat_info_reply_lands(
            asked,
            ChatInfoFence {
                epoch: 2,
                generation: 3,
            },
            jid,
            jid
        ));
        // Same account, drawer closed and reopened.
        assert!(!chat_info_reply_lands(
            asked,
            ChatInfoFence {
                epoch: 1,
                generation: 3,
            },
            jid,
            jid
        ));
        // A different chat's drawer.
        assert!(!chat_info_reply_lands(asked, asked, "123@lid", jid));
    }

    #[test]
    fn a_pre_clear_shared_reply_cannot_land_on_the_new_page() {
        let page = SharedMediaPage {
            generation: 9,
            ..Default::default()
        };
        assert!(shared_reply_lands(&page, 9));
        assert!(!shared_reply_lands(&page, 8));
    }

    /// Paging older appends past the held rows, and a page that
    /// overlaps them — or repeats a row within itself — lists
    /// each starred message once.
    #[test]
    fn an_older_starred_page_appends_without_duplicating_rows() {
        let row = |id: &str| oxidezap_ipc::StarredMessage {
            chat_jid: "peer@example.invalid".into(),
            message: fixtures::message(id, fixtures::PEER, "starred"),
        };
        let mut held = vec![row("m3"), row("m2")];
        merge_starred_page(&mut held, vec![row("m2"), row("m1"), row("m1")]);
        let ids: Vec<&str> = held.iter().map(|row| row.message.id.as_str()).collect();
        assert_eq!(ids, ["m3", "m2", "m1"]);
    }

    /// The starred modal draws text, never media: a merged page
    /// retains no bytes, however many pages pile up, while the
    /// key naming where the media lives stays on the row.
    #[test]
    fn a_starred_page_retains_no_media_bytes() {
        let mut message = fixtures::message("m1", fixtures::PEER, "");
        let mut photo = fixtures::media(oxidezap_core::MediaType::Image);
        photo.data = std::sync::Arc::new(vec![1, 2, 3]);
        photo.cache_key = Some("full".into());
        message.media = Some(photo);
        let mut held = Vec::new();
        merge_starred_page(
            &mut held,
            vec![oxidezap_ipc::StarredMessage {
                chat_jid: "peer@example.invalid".into(),
                message,
            }],
        );
        let media = held[0].message.media.as_ref().unwrap();
        assert!(media.data.is_empty());
        assert_eq!(media.cache_key.as_deref(), Some("full"));
    }

    #[test]
    fn shared_message_ownership_is_independent_of_display_name() {
        let mut item:oxidezap_core::SharedMediaItem=serde_json::from_str(r#"{"message_id":"m","chat_jid":"1@lid","sender_name":"You","timestamp_ms":10,"kind":"image"}"#).unwrap();
        let incoming = shared_item_message(&item);
        assert!(!incoming.is_from_me);
        assert_eq!(incoming.sender_name.as_deref(), Some("You"));
        item.is_from_me = true;
        item.sender_name = None;
        assert!(shared_item_message(&item).is_from_me);
    }

    #[gpui::test]
    fn a_mapped_reaction_reaches_a_loaded_phone_author(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let mut chat = fixtures::chat(fixtures::GROUP, 0);
            chat.messages = vec![
                fixtures::message("M", "40004@lid", "other"),
                fixtures::message("M", fixtures::PEER, "old"),
            ];
            app.chats.push(Arc::new(chat));
            let event = serde_json::from_value(serde_json::json!({"reaction_received":{
                "chat_jid":fixtures::GROUP,"message_id":"M","target_author":"111000011112222@lid",
                "target_author_alt":fixtures::PEER,"sender":"30003@lid","emoji":"x"
            }}))
            .unwrap();
            app.handle_event(event, cx);
            let rows = &app.find_chat(fixtures::GROUP).unwrap().messages;
            assert!(rows[0].reactions.is_empty());
            assert!(rows[1].reactions.contains_key("x"));
        });
    }

    #[gpui::test]
    fn gallery_updates_do_not_restart_a_page_in_flight(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            app.media_hub_open = true;
            app.media_hub_chat = Some(fixtures::PEER.into());
            app.shared_media.insert(
                (fixtures::PEER.into(), MediaHubTab::Media),
                SharedMediaPage {
                    loading: true,
                    generation: 77,
                    ..Default::default()
                },
            );
            for _ in 0..3 {
                app.expire_shared_pages(&[fixtures::PEER.into()], cx);
            }
            let page = app
                .shared_media_page(fixtures::PEER, MediaHubTab::Media)
                .unwrap();
            assert!(shared_reply_lands(page, 77));
            assert!(page.refresh_pending);
            let empty = || {
                Ok(oxidezap_ipc::SharedMediaResult {
                    id: 1,
                    chat_jid: fixtures::PEER.into(),
                    tab: oxidezap_core::SharedMediaTab::Media,
                    items: vec![],
                    has_more: false,
                })
            };
            assert!(page.loading);
            let cursor = (1, Some(2), "older".into());
            assert!(!app.finish_shared_page(
                fixtures::PEER,
                MediaHubTab::Media,
                false,
                Err(("offline".into(), Some(cursor.clone())))
            ));
            assert_eq!(
                shared_retry_cursor(app.shared_media_page(fixtures::PEER, MediaHubTab::Media)),
                Some(Some(cursor))
            );
            assert!(app.finish_shared_page(fixtures::PEER, MediaHubTab::Media, false, empty()));
            assert!(!app.finish_shared_page(fixtures::PEER, MediaHubTab::Media, true, empty()));
        });
    }

    #[gpui::test]
    fn refresh_keeps_the_visible_alias_and_selection(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, _cx| {
            let item = oxidezap_core::SharedMediaItem {
                is_from_me: false,
                message_id: "m1".into(),
                seq: Some(1),
                chat_jid: "123@lid".into(),
                sender_name: None,
                timestamp_ms: 1_000,
                kind: "image".into(),
                text: String::new(),
                links: Vec::new(),
                media: None,
                starred: false,
            };
            assert!(
                shared_refresh_cursor(std::slice::from_ref(&item), true, (900, Some(1)), None)
                    .is_some()
            );
            assert!(
                shared_refresh_cursor(std::slice::from_ref(&item), true, (1000, Some(1)), None)
                    .is_none()
            );
            assert!(
                shared_refresh_cursor(
                    std::slice::from_ref(&item),
                    true,
                    (900, Some(1)),
                    Some((1000, Some(1)))
                )
                .is_none()
            );
            app.shared_media.insert(
                ("5511999@s.whatsapp.net".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![item],
                    generation: 42,
                    ..Default::default()
                },
            );
            app.media_hub_open = true;
            app.media_hub_chat = Some("123@lid".into());
            app.media_hub_tab = MediaHubTab::Media;
            app.media_hub_selected
                .insert(("123@lid".into(), "m1".into()));
            app.expire_shared_pages(&["123@lid".into()], _cx);
            let page = app
                .shared_media_page("123@lid", MediaHubTab::Media)
                .unwrap();
            assert_eq!(page.items.len(), 1);
            assert_eq!(app.media_hub_selected.len(), 1);
            assert!(!shared_reply_lands(page, 42));
            assert!(app.shared_message("123@lid", "m1").is_some());
            let phone = "5511999@s.whatsapp.net";
            assert_eq!(
                app.resolve_media_key(phone, "m1"),
                MediaKey::new("123@lid", "m1")
            );
            assert_eq!(
                app.shared_page_key(phone, MediaHubTab::Media),
                app.shared_page_key("123@lid", MediaHubTab::Media)
            );
            assert!(page.error.is_some());
            assert_eq!(shared_retry_cursor(Some(page)), Some(None));
            let item = page.items[0].clone();
            let empty = |tab| {
                Ok(oxidezap_ipc::SharedMediaResult {
                    id: 1,
                    chat_jid: phone.into(),
                    tab,
                    items: vec![],
                    has_more: false,
                })
            };
            app.shared_media.insert(
                (phone.into(), MediaHubTab::Links),
                SharedMediaPage {
                    items: vec![item],
                    ..Default::default()
                },
            );
            app.finish_shared_page(
                phone,
                MediaHubTab::Links,
                true,
                empty(oxidezap_core::SharedMediaTab::Links),
            );
            assert_eq!(app.media_hub_selected.len(), 1);
            app.shared_media
                .get_mut(&(phone.into(), MediaHubTab::Media))
                .unwrap()
                .refresh_pending = true;
            assert!(app.finish_shared_page(
                phone,
                MediaHubTab::Media,
                true,
                empty(oxidezap_core::SharedMediaTab::Media)
            ));
            assert_eq!(app.media_hub_selected.len(), 1);
            assert!(app.shared_message(phone, "m1").is_some());
            app.shared_media
                .get_mut(&(phone.into(), MediaHubTab::Media))
                .unwrap()
                .refresh_pending = true;
            assert!(!app.finish_shared_page(
                phone,
                MediaHubTab::Media,
                true,
                Err(("offline".into(), None))
            ));
            assert!(!app.finish_shared_page(
                phone,
                MediaHubTab::Media,
                true,
                empty(oxidezap_core::SharedMediaTab::Media)
            ));
            assert!(app.media_hub_selected.is_empty());
            assert!(
                app.shared_media_page("123@lid", MediaHubTab::Media)
                    .unwrap()
                    .items
                    .is_empty()
            );
        });
    }

    /// The daemon canonicalizes the alias a drawer asked under, so
    /// the page key and the items' `chat_jid` can differ. Both
    /// spellings must find the page and the item.
    #[gpui::test]
    fn a_shared_page_answers_to_both_alias_spellings(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, _cx| {
            let item = oxidezap_core::SharedMediaItem {
                is_from_me: false,
                message_id: "m1".into(),
                seq: Some(1),
                chat_jid: "123@lid".into(),
                sender_name: None,
                timestamp_ms: 1_000,
                kind: "image".into(),
                text: String::new(),
                links: Vec::new(),
                media: None,
                starred: false,
            };
            app.shared_media.insert(
                ("5511999@s.whatsapp.net".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![item],
                    ..Default::default()
                },
            );
            for jid in ["5511999@s.whatsapp.net", "123@lid"] {
                assert!(
                    app.shared_media_page(jid, MediaHubTab::Media).is_some(),
                    "{jid}"
                );
                assert!(app.shared_message(jid, "m1").is_some(), "{jid}");
            }
            assert!(
                app.shared_media_page("123@lid", MediaHubTab::Docs)
                    .is_none()
            );
            // A star recorded under the canonical spelling is the
            // state the alias-scoped gallery menu offers to undo.
            assert!(!app.shared_starred("5511999@s.whatsapp.net", "m1"));
            app.hear_star("123@lid", "m1", true, _cx);
            assert!(app.shared_starred("5511999@s.whatsapp.net", "m1"));
            assert_eq!(
                app.shared_page_key("123@lid", MediaHubTab::Media)
                    .as_deref(),
                Some("5511999@s.whatsapp.net")
            );
            // One media identity under either spelling, so the
            // PN drawer and the LID timeline share one video
            // player and one budget entry instead of downloading
            // the same video twice.
            assert_eq!(
                app.resolve_media_key("5511999@s.whatsapp.net", "m1"),
                app.resolve_media_key("123@lid", "m1")
            );
            assert_eq!(
                app.resolve_media_key("5511999@s.whatsapp.net", "m1").chat(),
                "123@lid"
            );
            assert_eq!(
                app.resolve_media_key("5511999@s.whatsapp.net", "other")
                    .chat(),
                "5511999@s.whatsapp.net"
            );
            // A player started from the PN timeline before this
            // page landed lives under the alias; learning the
            // canonical spelling moves it, its pending start,
            // and its audio track, so pause and resume find the
            // active player instead of downloading again.
            let alias = MediaKey::new("5511999@s.whatsapp.net", "m1");
            let canonical = MediaKey::new("123@lid", "m1");
            let mut player = VideoPlayer::new();
            player.set_downloading();
            app.video_players.insert(alias.clone(), player);
            app.active_media = ActiveMedia::Video { key: alias.clone() };
            app.pending_media_request = Some(PendingMedia::Video(alias.clone()));
            app.audio = AudioHolder::VideoTrack { key: alias.clone() };
            app.rekey_media_identity(&alias, &canonical);
            assert!(!app.video_players.contains_key(&alias));
            assert_eq!(
                app.video_players.get(&canonical).map(|p| p.state()),
                Some(VideoPlayerState::Downloading)
            );
            assert!(app.active_media.is_playing_video(&canonical));
            assert!(
                app.pending_media_request
                    .as_ref()
                    .is_some_and(|pending| pending.is_video(&canonical))
            );
            assert_eq!(app.audio.video_key(), Some(&canonical));
            // Either spelling now finds the same player.
            assert_eq!(
                app.video_player_state("5511999@s.whatsapp.net", "m1"),
                Some(VideoPlayerState::Downloading)
            );
            // Save resolves a shared item's bytes even with no
            // chat selected to look in.
            let mut photo = fixtures::media(oxidezap_core::MediaType::Image);
            photo.data = std::sync::Arc::new(vec![1, 2, 3]);
            app.shared_media
                .values_mut()
                .next()
                .unwrap()
                .items
                .first_mut()
                .unwrap()
                .media = Some(photo);
            // Another chat holding a fuller copy of the same id
            // is not this message: ids repeat across chats.
            let mut other_item = app
                .shared_media
                .values()
                .next()
                .unwrap()
                .items
                .first()
                .unwrap()
                .clone();
            other_item.chat_jid = "999@s.whatsapp.net".into();
            let mut other_photo = fixtures::media(oxidezap_core::MediaType::Image);
            other_photo.data = std::sync::Arc::new(vec![9, 9, 9, 9]);
            other_item.media = Some(other_photo);
            app.shared_media.insert(
                ("999@s.whatsapp.net".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![other_item],
                    ..Default::default()
                },
            );
            let held = app
                .held_message_media("123@lid", "m1", _cx)
                .expect("shared photo held");
            assert_eq!(held.data.as_slice(), [1, 2, 3]);
            let other = app
                .held_message_media("999@s.whatsapp.net", "m1", _cx)
                .expect("other chat's photo held");
            assert_eq!(other.data.as_slice(), [9, 9, 9, 9]);
        });
    }

    #[gpui::test]
    fn a_closed_gallery_lets_its_full_photos_go(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let mut photo = fixtures::media(oxidezap_core::MediaType::Image);
            // Past the one retained budget on its own: a closed
            // gallery's page may keep what fits the budget like
            // any holder, and no more.
            photo.data =
                std::sync::Arc::new(vec![
                    1;
                    oxidezap_core::RETAINED_MEDIA_BUDGET_BYTES as usize + 1
                ]);
            photo.cache_key = Some("full".into());
            app.shared_media.insert(
                ("5511999@s.whatsapp.net".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![oxidezap_core::SharedMediaItem {
                        is_from_me: false,
                        message_id: "m1".into(),
                        seq: Some(1),
                        chat_jid: "5511999@s.whatsapp.net".into(),
                        sender_name: None,
                        timestamp_ms: 1_000,
                        kind: "image".into(),
                        text: String::new(),
                        links: Vec::new(),
                        media: Some(photo),
                        starred: false,
                    }],
                    ..Default::default()
                },
            );
            // No gallery surface is up and the photo alone
            // exceeds the budget: the sweep releases the bytes
            // and keeps the key that brings them back.
            app.sweep_retained_media(cx);
            let media = app
                .shared_media
                .values()
                .next()
                .unwrap()
                .items
                .first()
                .unwrap()
                .media
                .as_ref()
                .unwrap();
            assert!(media.data.is_empty());
            assert_eq!(media.cache_key.as_deref(), Some("full"));
        });
    }

    /// Two quick toggles are two pending writes over one settled
    /// value: whichever way their outcomes land, the display
    /// settles on the newest write that actually succeeded — or
    /// on the value before both when neither did.
    #[test]
    fn failed_star_toggles_settle_on_the_last_write_that_landed() {
        // Star then unstar, both fail: unstarred, in either
        // resolution order.
        for order in [[1, 2], [2, 1]] {
            let mut record = StarRecord::settled(false);
            record.begin(1, true);
            record.begin(2, false);
            assert!(!record.displayed());
            for seq in order {
                record.resolve(seq, false, seq + 10);
            }
            assert!(!record.displayed(), "order {order:?}");
        }
        // Star lands, the quick unstar fails: still starred.
        let mut record = StarRecord::settled(false);
        record.begin(1, true);
        record.begin(2, false);
        record.resolve(2, false, 12);
        assert!(record.displayed());
        record.resolve(1, true, 13);
        assert!(record.displayed());
        // Both land, replies reversed: the newer write wins,
        // and the moment it lands the older toggle still in
        // flight stops deciding the display — an unstar that
        // succeeds first must not look starred again until
        // the stale star reply arrives.
        let mut record = StarRecord::settled(false);
        record.begin(1, true);
        record.begin(2, false);
        record.resolve(2, true, 12);
        assert!(!record.displayed());
        assert!(record.pending.is_empty());
        record.resolve(1, true, 13);
        assert!(!record.displayed());
        // A heard change moves the settled value under a toggle
        // still in flight, whose failure then reveals it.
        let mut record = StarRecord::settled(false);
        record.begin(1, true);
        record.heard(true, 11);
        assert!(record.displayed());
        record.resolve(1, false, 12);
        assert!(record.displayed());
    }

    /// The PN gallery, the canonical LID event, a failed toggle,
    /// an account switch, and clearing another channel all act
    /// on the same record — never on a per-spelling copy.
    #[gpui::test]
    fn star_state_is_one_record_across_spellings_failures_and_accounts(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let pn = "5511999@s.whatsapp.net";
            let lid = "123@lid";
            app.shared_media.insert(
                (pn.into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![oxidezap_core::SharedMediaItem {
                        is_from_me: false,
                        message_id: "m1".into(),
                        seq: Some(1),
                        chat_jid: lid.into(),
                        sender_name: None,
                        timestamp_ms: 1_000,
                        kind: "image".into(),
                        text: String::new(),
                        links: Vec::new(),
                        media: None,
                        starred: false,
                    }],
                    ..Default::default()
                },
            );
            // Star from the PN gallery, unstar from the LID one,
            // both requests fail: neither spelling offers Unstar.
            let star = app.begin_star_toggle(pn, "m1", cx).expect("shared item");
            assert!(star.target);
            assert!(app.shared_starred(pn, "m1") && app.shared_starred(lid, "m1"));
            let unstar = app.begin_star_toggle(lid, "m1", cx).expect("shared item");
            assert!(!unstar.target);
            assert!(app.resolve_star_toggle(lid, "m1", unstar, false, cx));
            assert!(app.shared_starred(pn, "m1"), "star still in flight");
            assert!(app.resolve_star_toggle(pn, "m1", star, false, cx));
            assert!(!app.shared_starred(pn, "m1") && !app.shared_starred(lid, "m1"));
            // Heard under the canonical spelling, read under both;
            // unstarred through the alias, heard under neither.
            app.hear_star(lid, "m1", true, cx);
            assert!(app.shared_starred(pn, "m1") && app.shared_starred(lid, "m1"));
            let unstar = app.begin_star_toggle(pn, "m1", cx).expect("shared item");
            assert!(!unstar.target);
            assert!(app.resolve_star_toggle(pn, "m1", unstar, true, cx));
            assert!(!app.shared_starred(pn, "m1") && !app.shared_starred(lid, "m1"));
            // A reply from before an account switch writes nothing
            // and asks for no toast in the new account.
            let star = app.begin_star_toggle(pn, "m1", cx).expect("shared item");
            // As `clear_account_view` leaves it: records and
            // shared pages go together.
            app.stars.forget_account();
            app.shared_media.clear();
            assert!(!app.resolve_star_toggle(pn, "m1", star, false, cx));
            assert!(app.stars.records.is_empty());
            assert!(!app.shared_starred(pn, "m1"));
            // Clearing one channel keeps another channel's star
            // for the same per-channel message id.
            app.hear_star("111@newsletter", "ch-1", true, cx);
            app.hear_star("222@newsletter", "ch-1", true, cx);
            app.shared_media.insert(
                ("111@newsletter".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![oxidezap_core::SharedMediaItem {
                        is_from_me: false,
                        message_id: "ch-1".into(),
                        seq: Some(1),
                        chat_jid: "111@newsletter".into(),
                        sender_name: None,
                        timestamp_ms: 1_000,
                        kind: "image".into(),
                        text: String::new(),
                        links: Vec::new(),
                        media: None,
                        starred: false,
                    }],
                    ..Default::default()
                },
            );
            app.forget_shared_chat("111@newsletter");
            assert!(!app.shared_starred("111@newsletter", "ch-1"));
            assert!(app.shared_starred("222@newsletter", "ch-1"));
        });
    }

    /// A shared page landing after a restart seeds the ledger
    /// from the persisted flag: the gallery offers Unstar for
    /// an item the timeline never loaded, under either
    /// spelling, and the held item copy follows the toggle.
    /// The seed never overwrites a record this window set or
    /// heard, and an unstarred item — the absent flag of a
    /// daemon predating it — leaves a timeline copy that
    /// knows the star in charge.
    #[gpui::test]
    fn a_landed_shared_page_seeds_the_star_ledger(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let pn = "5511999@s.whatsapp.net";
            let lid = "123@lid";
            let item = |id: &str, starred: bool| oxidezap_core::SharedMediaItem {
                is_from_me: false,
                message_id: id.into(),
                seq: Some(1),
                chat_jid: lid.into(),
                sender_name: None,
                timestamp_ms: 1_000,
                kind: "image".into(),
                text: String::new(),
                links: Vec::new(),
                media: None,
                starred,
            };
            // Seeded as the landing seeds it, then held as the
            // fetch leaves it. m3 is held without a seed, as a
            // copy that reached the page some other way.
            let mut landed = vec![item("m1", true), item("m2", false)];
            app.seed_shared_stars(pn, &mut landed);
            landed.push(item("m3", true));
            app.shared_media.insert(
                (pn.into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: landed,
                    ..Default::default()
                },
            );
            assert!(app.shared_starred(pn, "m1") && app.shared_starred(lid, "m1"));
            assert!(!app.shared_starred(pn, "m2"));
            assert!(app.shared_message(pn, "m1").expect("held item").starred);
            // The menu's toggle unstars instead of starring
            // again, and the held copy follows it down.
            let unstar = app.begin_star_toggle(pn, "m1", cx).expect("shared item");
            assert!(!unstar.target);
            assert!(app.resolve_star_toggle(pn, "m1", unstar, true, cx));
            assert!(!app.shared_starred(pn, "m1") && !app.shared_starred(lid, "m1"));
            assert!(!app.shared_message(pn, "m1").expect("held item").starred);
            // A page queried before that unstar lands late: its
            // snapshot neither resurrects the star nor keeps
            // the flag it arrived with.
            let mut stale = vec![item("m1", true)];
            app.seed_shared_stars(pn, &mut stale);
            assert!(!stale[0].starred);
            assert!(!app.shared_starred(pn, "m1") && !app.shared_starred(lid, "m1"));
            // An unstarred item seeds nothing, so a timeline
            // copy holding the star still decides.
            let mut chat = Chat::new(lid.to_string());
            let mut message = fixtures::message("m2", lid, "kept");
            message.starred = true;
            chat.messages = vec![message];
            app.chats.push(Arc::new(chat));
            let mut unstarred = vec![item("m2", false)];
            app.seed_shared_stars(pn, &mut unstarred);
            assert!(app.shared_starred(pn, "m2") && app.shared_starred(lid, "m2"));
            let unstar = app.begin_star_toggle(lid, "m2", cx).expect("timeline item");
            assert!(!unstar.target);
            // A held copy with no record toggles from its own
            // persisted flag.
            let unstar = app.begin_star_toggle(pn, "m3", cx).expect("shared item");
            assert!(!unstar.target);
        });
    }

    /// A seed is a snapshot, not settled knowledge: when a
    /// history reload picks up a missed unstar, the gallery
    /// offers Star again and clicking it stars instead of
    /// sending another unstar. A starred page read before an
    /// unstar this window heard is stale on arrival. And
    /// bulk-starring a mixed selection stars the rest without
    /// unstarring the ones already starred.
    #[gpui::test]
    fn a_reload_corrects_a_seeded_star_and_bulk_starring_preserves(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let pn = "5511999@s.whatsapp.net";
            let lid = "123@lid";
            let item = |id: &str, starred: bool| oxidezap_core::SharedMediaItem {
                is_from_me: false,
                message_id: id.into(),
                seq: Some(1),
                chat_jid: lid.into(),
                sender_name: None,
                timestamp_ms: 1_000,
                kind: "image".into(),
                text: String::new(),
                links: Vec::new(),
                media: None,
                starred,
            };
            let mut landed = vec![item("m1", true), item("m2", true), item("m3", false)];
            app.seed_shared_stars(pn, &mut landed);
            app.shared_media.insert(
                (pn.into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: landed,
                    ..Default::default()
                },
            );
            assert!(app.shared_starred(pn, "m1"));
            // The reload lands m1 unstarred: the seed yields,
            // under either spelling, and the click stars.
            let mut chat = Chat::new(lid.to_string());
            chat.messages = vec![fixtures::message("m1", lid, "kept")];
            app.chats.push(Arc::new(chat));
            assert!(!app.shared_starred(pn, "m1") && !app.shared_starred(lid, "m1"));
            assert!(app.star_known_unstarred(&[pn], "m1"));
            let star = app.begin_star_toggle(pn, "m1", cx).expect("shared item");
            assert!(star.target, "Star must not send another unstar");
            // Its failure reverts to the reload's value, not
            // the seed's.
            assert!(app.resolve_star_toggle(pn, "m1", star, false, cx));
            assert!(!app.shared_starred(pn, "m1"));
            // Heard unstar is settled knowledge a pending
            // starred page is filtered by; a toggle still in
            // flight is not.
            app.hear_star(lid, "m2", false, cx);
            assert!(app.star_known_unstarred(&[pn, lid], "m2"));
            let star = app.begin_star_toggle(pn, "m3", cx).expect("shared item");
            assert!(star.target);
            assert!(!app.star_known_unstarred(&[pn], "m3"));
            assert!(app.resolve_star_toggle(pn, "m3", star, true, cx));
            // Bulk-starring the mixed selection: m3 already
            // starred is skipped, m2 is starred, and neither
            // is toggled off.
            assert!(app.begin_star_set(pn, "m3", cx).is_none());
            assert!(app.shared_starred(pn, "m3"));
            let star = app.begin_star_set(pn, "m2", cx).expect("unstarred item");
            assert!(star.target);
            assert!(app.resolve_star_toggle(pn, "m2", star, true, cx));
            assert!(app.shared_starred(pn, "m2") && app.shared_starred(pn, "m3"));
        });
    }

    /// Following applies locally only on the daemon's
    /// confirmation: with no daemon to confirm, the channel
    /// stays in discovery and out of the channel list instead
    /// of being marked followed anyway.
    #[gpui::test]
    fn an_unconfirmed_follow_changes_nothing_locally(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let mut channel = Chat::new("111@newsletter".to_string());
            channel.channel_info = Some(oxidezap_core::ChannelInfo {
                following: false,
                ..Default::default()
            });
            app.discover_results = vec![channel.clone()];
            app.recommended_channels = vec![channel.clone()];
            app.preview_channel = Some(Arc::new(channel.clone()));
            app.follow_channel(channel, cx);
            assert_eq!(app.discover_results.len(), 1);
            assert_eq!(app.recommended_channels.len(), 1);
            assert!(app.preview_channel.as_ref().is_some_and(|preview| {
                !preview
                    .channel_info
                    .as_ref()
                    .is_some_and(|info| info.following)
            }));
            assert!(app.chats.is_empty());
            assert!(!app.is_following_channel("111@newsletter"));
        });
    }

    #[gpui::test]
    fn hub_blocks_reads_and_a_live_sibling_cancels_a_deferred_sidebar_read(
        cx: &mut TestAppContext,
    ) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, cx| {
            let jid = fixtures::PEER;
            let mut chat = fixtures::chat(jid, 1);
            let when = fixtures::at(10);
            chat.last_message_time = Some(when);
            app.chats.push(Arc::new(chat));
            app.owed_reads.insert(
                jid.into(),
                DeferredRead::Explicit {
                    through: Some(when),
                    unread: 1,
                },
            );
            app.visible_chat = Some(jid.into());
            app.media_hub_open = true;
            app.window_focused = true;
            assert!(!app.conversation_visible(jid));
            let mut second = fixtures::message("later", jid, "later");
            second.timestamp = when;
            app.handle_message_received(
                jid.into(),
                second,
                None,
                IncomingMessageMetadata::new(false, None, None, None),
                cx,
            );
            assert!(!app.owed_reads.contains_key(jid));
            assert_eq!(app.find_chat(jid).unwrap().unread_count, 2);
        });
    }

    #[test]
    fn sidebar_read_waits_for_its_page_without_consuming_new_arrivals() {
        let mut chat = fixtures::chat(fixtures::PEER, 1);
        chat.last_message_time = Some(fixtures::at(10));
        let explicit = DeferredRead::Explicit {
            through: chat.last_message_time,
            unread: 1,
        };
        let mut earlier = fixtures::message("seen", fixtures::PEER, "earlier");
        earlier.timestamp = fixtures::at(10);
        chat.insert_history_message(earlier);
        assert_eq!(explicit.boundary(&chat, false).as_deref(), Some("seen"));
        assert!(DeferredRead::Visible.boundary(&chat, false).is_none());
        let mut new = fixtures::message("new", fixtures::PEER, "new");
        new.timestamp = fixtures::at(20);
        chat.add_message(new);
        assert_eq!(explicit.boundary(&chat, false).as_deref(), Some("seen"));
    }

    #[test]
    fn an_empty_chat_can_be_marked_read_with_nothing_to_name() {
        // Marked unread by hand, no messages, no preview:
        // the read names no message and the daemon accepts
        // exactly that for a chat with nothing behind it.
        let mut chat = Chat::new(fixtures::PEER.to_string());
        chat.unread_count = 1;
        chat.manually_unread = true;
        assert_eq!(read_bound(&chat), ReadBound::Now(None));
        // A preview with no loaded message must wait for the
        // page that bounds the read.
        chat.last_message = Some("hi".to_string());
        assert_eq!(read_bound(&chat), ReadBound::WhenLoaded);
        chat.messages = vec![fixtures::message("m1", fixtures::PEER, "hi")];
        assert_eq!(read_bound(&chat), ReadBound::Now(Some("m1".to_string())));
    }

    #[gpui::test]
    fn a_deleted_message_leaves_shared_pages_and_stays_out(cx: &mut TestAppContext) {
        let app = cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
            cx.new(WhatsAppApp::new)
        });
        app.update(cx, |app, _cx| {
            let item = |chat_jid: &str| oxidezap_core::SharedMediaItem {
                is_from_me: false,
                message_id: "m1".into(),
                seq: Some(1),
                chat_jid: chat_jid.into(),
                sender_name: None,
                timestamp_ms: 1_000,
                kind: "image".into(),
                text: String::new(),
                links: Vec::new(),
                media: None,
                starred: false,
            };
            // Page fetched under the PN spelling, item stamped
            // with the canonical LID; another chat holds the
            // same message id and must keep its copy.
            app.shared_media.insert(
                ("5511999@s.whatsapp.net".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![item("123@lid")],
                    ..Default::default()
                },
            );
            app.shared_media.insert(
                ("222@newsletter".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![item("222@newsletter")],
                    ..Default::default()
                },
            );
            app.media_hub_selected
                .insert(("5511999@s.whatsapp.net".into(), "m1".into()));
            let mut evidence = item("123@lid");
            evidence.message_id = "other".into();
            app.shared_media.insert(
                ("5511999@s.whatsapp.net".into(), MediaHubTab::Docs),
                SharedMediaPage {
                    items: vec![evidence],
                    ..Default::default()
                },
            );
            app.shared_media.insert(
                ("123@lid".into(), MediaHubTab::Media),
                SharedMediaPage {
                    items: vec![item("123@lid")],
                    ..Default::default()
                },
            );
            app.forget_shared_message("5511999@s.whatsapp.net", "m1");
            assert!(
                app.shared_media_page("123@lid", MediaHubTab::Media)
                    .unwrap()
                    .items
                    .is_empty()
            );
            assert!(app.shared_item_deleted("123@lid", &item("123@lid")));
            assert!(
                app.shared_media_page("5511999@s.whatsapp.net", MediaHubTab::Media)
                    .is_some_and(|page| page.items.is_empty())
            );
            assert!(
                app.shared_media_page("222@newsletter", MediaHubTab::Media)
                    .is_some_and(|page| page.items.len() == 1)
            );
            assert!(app.media_hub_selected.is_empty());
            // A page fetched before the deletion landing now
            // is filtered by the tombstone, either spelling.
            assert!(app.shared_item_deleted("5511999@s.whatsapp.net", &item("123@lid")));
            assert!(!app.shared_item_deleted("222@newsletter", &item("222@newsletter")));
        });
    }

    #[test]
    fn following_keeps_the_posts_the_preview_loaded() {
        // The first page landed in the preview while the join
        // was pending; the click-time snapshot has none of it.
        let mut preview = Chat::new("111@newsletter".to_string());
        preview.channel_info = Some(oxidezap_core::ChannelInfo {
            following: false,
            subscriber_count: 7,
            ..Default::default()
        });
        preview.add_message(fixtures::message("ch-1", "111@newsletter", "post"));
        let snapshot = Chat::new("111@newsletter".to_string());
        let followed = followed_chat(snapshot, Some(preview));
        assert_eq!(followed.messages.len(), 1);
        assert_eq!(followed.messages[0].id, "ch-1");
        let info = followed.channel_info.expect("channel info");
        assert!(info.following);
        assert_eq!(info.subscriber_count, 7);
        // No preview: the snapshot installs as before.
        let followed = followed_chat(Chat::new("111@newsletter".to_string()), None);
        assert!(followed.channel_info.expect("channel info").following);
    }

    #[test]
    fn channel_paging_only_promises_another_page_it_can_ask_for() {
        // A full newest page continues before its oldest post.
        assert_eq!(
            channel_page_after(30, 30, Some(100), None),
            ChannelPage::More { oldest: 100 }
        );
        // A full older page that advances the cursor continues.
        assert_eq!(
            channel_page_after(30, 30, Some(70), Some(100)),
            ChannelPage::More { oldest: 70 }
        );
        // A short page is the beginning of the channel.
        assert_eq!(
            channel_page_after(12, 30, Some(5), Some(100)),
            ChannelPage::Done
        );
        assert_eq!(
            channel_page_after(0, 30, None, Some(100)),
            ChannelPage::Done
        );
        // A full page with no server ids, or one that does not
        // advance past the cursor it was asked from, must not
        // ask again forever.
        assert_eq!(channel_page_after(30, 30, None, None), ChannelPage::Done);
        assert_eq!(
            channel_page_after(30, 30, Some(100), Some(100)),
            ChannelPage::Done
        );
    }

    #[test]
    fn a_channel_reply_from_before_an_account_switch_cannot_land() {
        // Switching accounts clears the page state and
        // reopening the same channel recreates the identical
        // cursor state; only the generation tells the two
        // fetches apart, so the old account's reply is
        // refused and the new fetch's own reply still lands.
        let previous_account = ChannelPage::Loading {
            before: None,
            resume: None,
            generation: 1,
        };
        let reopened = ChannelPage::Loading {
            before: None,
            resume: None,
            generation: 2,
        };
        assert!(!channel_reply_is_current(
            Some(&reopened),
            &previous_account
        ));
        assert!(channel_reply_is_current(Some(&reopened), &reopened));
        assert!(!channel_reply_is_current(None, &previous_account));
    }

    /// Every channel's posts are `ch-1`, `ch-2`, …: a player,
    /// its pending start, and the active-video record keyed by
    /// message id alone would play channel A's loading video
    /// in channel B's viewer. The chat is half the identity.
    #[test]
    fn a_video_is_its_chat_and_its_message() {
        let a = MediaKey::new("a@newsletter", "ch-1");
        let b = MediaKey::new("b@newsletter", "ch-1");
        assert_ne!(a, b);
        assert_eq!(a, MediaKey::new("a@newsletter", "ch-1"));
        assert_ne!(a, MediaKey::new("b@newsletter", "ch-1"));
        let pending = PendingMedia::Video(a.clone());
        assert!(pending.is_video(&a));
        assert!(!pending.is_video(&b));
        assert!(!pending.is_audio("ch-1"));
        let active = ActiveMedia::Video { key: a };
        assert!(active.is_playing_video(&MediaKey::new("a@newsletter", "ch-1")));
        assert!(!active.is_playing_video(&b));
    }

    #[test]
    fn overlapping_clears_keep_arrivals_whichever_reply_lands_first() {
        let cutoff = |ids: &[&str]| ClearCutoff {
            ids: ids.iter().map(|id| id.to_string()).collect(),
            cutoff_ms: 0,
        };
        for order in [[1, 2], [2, 1]] {
            let mut ledger = ClearLedger::default();
            ledger.begin(fixtures::PEER, 1, cutoff(&["m1"]));
            // A delayed arrival the first clear never covered,
            // then a second clear confirmed over it, then
            // another arrival during both.
            ledger.note_arrival(fixtures::PEER, "m2");
            ledger.begin(fixtures::PEER, 2, cutoff(&["m1", "m2"]));
            ledger.note_arrival(fixtures::PEER, "m3");
            // Redelivery of a message both clears covered
            // protects nothing.
            ledger.note_arrival(fixtures::PEER, "m1");
            for prompt_id in order {
                assert_eq!(
                    ledger.settle(fixtures::PEER, prompt_id),
                    HashSet::from(["m2".to_string(), "m3".to_string()]),
                    "order {order:?}"
                );
            }
            // Once the last clear settles the arrivals are
            // forgotten: a later clear covers them itself.
            assert!(ledger.settle(fixtures::PEER, 1).is_empty());
        }
    }

    #[test]
    fn clearing_a_chat_keeps_only_starred_messages_and_their_preview() {
        let mut chat = Chat::new(fixtures::PEER.to_string());
        let mut starred = fixtures::message("m1", fixtures::PEER, "kept");
        starred.starred = true;
        chat.messages = vec![starred, fixtures::message("m2", fixtures::PEER, "gone")];
        chat.last_message = Some("gone".to_string());
        chat.unread_count = 2;
        let cutoff = ClearCutoff::capture(Some(&chat));
        clear_chat_messages(&mut chat, Some(&cutoff), &HashSet::new());
        assert_eq!(chat.messages.len(), 1);
        assert_eq!(chat.messages[0].id, "m1");
        assert_eq!(chat.last_message.as_deref(), Some("kept"));
        assert_eq!(chat.unread_count, 0);

        chat.messages[0].starred = false;
        let cutoff = ClearCutoff::capture(Some(&chat));
        clear_chat_messages(&mut chat, Some(&cutoff), &HashSet::new());
        assert!(chat.messages.is_empty());
        assert_eq!(chat.last_message, None);
        assert_eq!(chat.last_message_time, None);
    }

    #[test]
    fn clearing_keeps_a_message_that_arrived_during_the_clear() {
        let mut chat = Chat::new(fixtures::PEER.to_string());
        let mut old = fixtures::message("m1", fixtures::PEER, "old");
        old.timestamp = fixtures::at(0);
        chat.messages = vec![old];
        chat.unread_count = 1;
        let cutoff = ClearCutoff::capture(Some(&chat));
        // Arrives while the clear ack is in flight: WhatsApp kept
        // it, so the local clear must too, unread and all. An
        // older page paged in during the same window was deleted
        // by the daemon and goes.
        let mut arrived = fixtures::message("m2", fixtures::PEER, "new");
        arrived.timestamp = fixtures::at(60);
        arrived.is_read = false;
        let mut paged_old = fixtures::message("m0", fixtures::PEER, "older");
        paged_old.timestamp = fixtures::at(-60);
        chat.messages = vec![paged_old, chat.messages.remove(0), arrived];
        chat.unread_count = 2;
        clear_chat_messages(&mut chat, Some(&cutoff), &HashSet::new());
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["m2"]
        );
        assert_eq!(chat.unread_count, 1);
        assert_eq!(chat.last_message.as_deref(), Some("new"));

        // A delayed arrival carries an old sender timestamp,
        // inside the cutoff: arrival, not the timestamp, is
        // what keeps it. The same message paged in from
        // history instead would go with the rest.
        let mut chat = Chat::new(fixtures::PEER.to_string());
        let mut old = fixtures::message("m1", fixtures::PEER, "old");
        old.timestamp = fixtures::at(0);
        chat.messages = vec![old];
        let cutoff = ClearCutoff::capture(Some(&chat));
        let mut delayed = fixtures::message("m2", fixtures::PEER, "delayed");
        delayed.timestamp = fixtures::at(-3600);
        delayed.is_read = false;
        chat.messages.push(delayed);
        chat.unread_count = 1;
        clear_chat_messages(&mut chat, Some(&cutoff), &HashSet::from(["m2".to_string()]));
        assert_eq!(
            chat.messages
                .iter()
                .map(|m| m.id.as_str())
                .collect::<Vec<_>>(),
            ["m2"]
        );
        assert_eq!(chat.unread_count, 1);
    }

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
