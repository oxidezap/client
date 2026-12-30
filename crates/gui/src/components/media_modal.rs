//! Rich deferred Media Hub modal with centered `Media` | `Docs` | `Links` tabs,
//! automatic scroll-triggered SQLite pagination across all 1:1 and group chats
//! (including archived; strictly excluding Status, Channels, and Broadcasts),
//! embedded full-window Media Viewer lightbox, 3-column Docs & Links tables,
//! per-row action menus, inline Forward picker, Delete confirmation, and filters.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use chrono::{DateTime, Datelike as _, Local, NaiveDate, Utc};
use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, ClipboardItem, Context, Entity, FontWeight,
    Hsla, ImageSource, InteractiveElement as _, IntoElement, MouseButton, ObjectFit,
    ParentElement as _, Pixels, Point, Render, RenderImage, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, anchored, deferred,
    div, img, point, prelude::FluentBuilder as _, relative, svg,
};
use indexmap::IndexMap;
use oxidezap_audio::AudioPlayer;
use oxidezap_core::{
    AccountId, AppState, DownloadableMedia, LinkPreview, MediaContent, MediaType, QuotedKind,
    QuotedMessage, SharedMediaItem, SharedMediaTab,
};

use crate::components::chat_view::media_viewer::{
    GalleryStep, MediaFilmstripItem, MediaViewerCallbacks, MediaViewerProps, render_media_viewer,
};
use crate::stores;
use crate::theme::tokens::Theme;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::video::VideoPlayer;
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, Heading, IconButton, IconName, InputEvent, Relevancy,
    Spinner, Text, TextInput, TextInputState, TextScale,
};

const PAGE_SIZE: u32 = 60;
const AUTO_PAGE_THRESHOLD_PX: f32 = 240.0;
const MAX_MODAL_THUMBS: usize = 120;
const MAX_MODAL_LINK_THUMBS: usize = 120;
const MAX_MODAL_IMAGE_BYTES: usize = 24 * 1024 * 1024;
const MAX_MODAL_PREVIEW_BYTES: usize = 512 * 1024;
const MAX_AUTO_VIDEO_THUMB_BYTES: u64 = 16 * 1024 * 1024;
const NETWORK_FETCH_BUDGET_PER_PAGE: usize = 48;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum MediaTab {
    #[default]
    Media,
    Docs,
    Links,
}

impl MediaTab {
    fn to_wire(self) -> SharedMediaTab {
        match self {
            Self::Media => SharedMediaTab::Media,
            Self::Docs => SharedMediaTab::Docs,
            Self::Links => SharedMediaTab::Links,
        }
    }

    fn subtitle(self) -> &'static str {
        match self {
            Self::Media => crate::tr!(MediaFromAllChats),
            Self::Docs => "Docs from all chats",
            Self::Links => "Links from all chats",
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SentByFilter {
    #[default]
    All,
    You,
    Others,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SortOrder {
    #[default]
    Newest,
    Oldest,
    Largest,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MediaKindFilter {
    #[default]
    All,
    Photos,
    Videos,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum DocCategoryFilter {
    #[default]
    All,
    Pdf,
    Code,
    Archives,
    Office,
    Other,
}

#[derive(Default)]
struct TabPageState {
    items: Vec<SharedMediaItem>,
    cursor: Option<(i64, Option<i64>, String)>,
    has_more: bool,
    loading: bool,
    initialized: bool,
}

#[derive(Clone)]
struct MediaItemView {
    id: String,
    chat_jid: String,
    sender_jid: Option<String>,
    sender_label: String,
    sender_avatar: Option<ImageSource>,
    is_from_me: bool,
    starred: bool,
    date: NaiveDate,
    timestamp_ms: i64,
    file_size: u64,
    is_video: bool,
    duration_secs: Option<u32>,
    duration_label: Option<String>,
    title: String,
    caption: Option<String>,
    file_ext: String,
    domain: String,
    thumb: Option<ImageSource>,
    thumb_loading: bool,
    thumb_upgrading: bool,
    thumb_failed: bool,
    has_link_preview: bool,
    media: Option<MediaContent>,
}

struct ModalThumb {
    image: Arc<RenderImage>,
    is_full: bool,
}

struct ThumbJob {
    key: String,
    chat_jid: String,
    is_video: bool,
    is_link_preview: bool,
    force_download: bool,
    ram_bytes: Option<Arc<Vec<u8>>>,
    inline_bytes: Option<Arc<Vec<u8>>>,
    inline_is_preview: bool,
    cache_key: Option<String>,
    preview_cache_key: Option<String>,
    content_hash: Vec<u8>,
    preview_content_hash: Vec<u8>,
    downloadable: Option<DownloadableMedia>,
    preview_downloadable: Option<DownloadableMedia>,
}

struct CandidateEntry {
    id: String,
    chat_jid: String,
    kind: String,
    sender_jid: Option<String>,
    sender_name: Option<String>,
    is_from_me: bool,
    starred: bool,
    timestamp_ms: i64,
    date: NaiveDate,
    content: String,
    links: Vec<String>,
    link_preview: Option<LinkPreview>,
    media: Option<MediaContent>,
}

#[derive(Clone)]
struct RowMenuState {
    item: MediaItemView,
    position: Point<Pixels>,
    seq: u64,
}

#[derive(Clone)]
struct ActionTarget {
    id: String,
    chat_jid: String,
    is_from_me: bool,
    starred: bool,
    title: String,
    media: Option<MediaContent>,
}

impl From<&MediaItemView> for ActionTarget {
    fn from(item: &MediaItemView) -> Self {
        Self {
            id: item.id.clone(),
            chat_jid: item.chat_jid.clone(),
            is_from_me: item.is_from_me,
            starred: item.starred,
            title: item.title.clone(),
            media: item.media.clone(),
        }
    }
}

/// Time-bucket ordering key (larger sorts newer).
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum TimeBucket {
    MonthYear(i32, u32),
    LastWeek,
    Yesterday,
    Today,
}

fn is_standard_chat_jid(jid: &str) -> bool {
    jid.ends_with("@s.whatsapp.net") || jid.ends_with("@lid") || jid.ends_with("@g.us")
}

fn month_name(month: u32) -> &'static str {
    match month {
        1 => "January",
        2 => "February",
        3 => "March",
        4 => "April",
        5 => "May",
        6 => "June",
        7 => "July",
        8 => "August",
        9 => "September",
        10 => "October",
        11 => "November",
        _ => "December",
    }
}

fn time_bucket(date: NaiveDate, today: NaiveDate) -> TimeBucket {
    let days = (today - date).num_days();
    if days <= 0 {
        TimeBucket::Today
    } else if days == 1 {
        TimeBucket::Yesterday
    } else if days <= 7 {
        TimeBucket::LastWeek
    } else {
        TimeBucket::MonthYear(date.year(), date.month())
    }
}

fn bucket_labels(bucket: TimeBucket, dates: &[NaiveDate], today: NaiveDate) -> (String, String) {
    match bucket {
        TimeBucket::Today => (
            crate::tr!(Today).to_string(),
            format!(
                "{} {} {}",
                today.day(),
                month_name(today.month()),
                today.year()
            ),
        ),
        TimeBucket::Yesterday => {
            let y = today.pred_opt().unwrap_or(today);
            (
                crate::tr!(Yesterday).to_string(),
                format!("{} {} {}", y.day(), month_name(y.month()), y.year()),
            )
        }
        TimeBucket::LastWeek => {
            let min_d = dates.iter().min().copied();
            let max_d = dates.iter().max().copied();
            let subtitle = match (min_d, max_d) {
                (Some(a), Some(b)) if a != b => {
                    if a.month() == b.month() && a.year() == b.year() {
                        format!(
                            "{} – {} {} {}",
                            a.day(),
                            b.day(),
                            month_name(b.month()),
                            b.year()
                        )
                    } else {
                        format!(
                            "{} {} – {} {} {}",
                            a.day(),
                            month_name(a.month()),
                            b.day(),
                            month_name(b.month()),
                            b.year()
                        )
                    }
                }
                (Some(a), _) => format!("{} {} {}", a.day(), month_name(a.month()), a.year()),
                _ => String::new(),
            };
            ("Last week".to_string(), subtitle)
        }
        TimeBucket::MonthYear(year, month) => {
            (format!("{} {year}", month_name(month)), String::new())
        }
    }
}

fn format_duration(secs: u32) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins}:{rem:02}")
}

fn format_compact_timestamp(timestamp_ms: i64, today: NaiveDate) -> String {
    let Some(dt_utc) = DateTime::<Utc>::from_timestamp_millis(timestamp_ms) else {
        return String::new();
    };
    let local = dt_utc.with_timezone(&Local);
    let date = local.date_naive();
    if date == today {
        format!("Today at {}", local.format("%H:%M"))
    } else if date.succ_opt() == Some(today) {
        format!("Yesterday {}", local.format("%H:%M"))
    } else {
        local.format("%d/%m/%Y").to_string()
    }
}

fn format_viewer_timestamp(timestamp_ms: i64, today: NaiveDate) -> String {
    let Some(dt_utc) = DateTime::<Utc>::from_timestamp_millis(timestamp_ms) else {
        return String::new();
    };
    let local = dt_utc.with_timezone(&Local);
    let date = local.date_naive();
    if date == today {
        format!("Today at {}", local.format("%H:%M"))
    } else if date.succ_opt() == Some(today) {
        format!("Yesterday at {}", local.format("%H:%M"))
    } else {
        local.format("%d/%m/%Y at %H:%M").to_string()
    }
}

fn extract_url(text: &str) -> Option<String> {
    oxidezap_core::find_message_links(text)
        .into_iter()
        .next()
        .map(|s| s.target)
}

fn link_message_caption(content: &str, url: &str) -> String {
    let trimmed = content.trim();
    if trimmed.is_empty()
        || trimmed == url.trim()
        || (!trimmed.contains(char::is_whitespace) && extract_url(trimmed).is_some())
    {
        String::new()
    } else {
        trimmed.to_string()
    }
}

fn extract_domain(url: &str) -> String {
    let without_scheme = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url);
    let host = without_scheme
        .split(['/', '?', '#'])
        .next()
        .unwrap_or(without_scheme);
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

pub(super) fn extract_extension(file_name: Option<&str>, mime: Option<&str>) -> String {
    if let Some(name) = file_name
        && let Some((_, ext)) = name.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() <= 8
        && ext.chars().all(|c| c.is_ascii_alphanumeric())
    {
        return ext.to_ascii_lowercase();
    }
    match mime
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "image/png" => "png".to_string(),
        "image/jpeg" => "jpg".to_string(),
        "image/webp" => "webp".to_string(),
        "image/gif" => "gif".to_string(),
        "application/pdf" => "pdf".to_string(),
        "application/zip" => "zip".to_string(),
        "application/x-tar" => "tar".to_string(),
        "application/gzip" => "gz".to_string(),
        "application/json" => "json".to_string(),
        "text/plain" => "txt".to_string(),
        "text/csv" => "csv".to_string(),
        "text/javascript" | "application/javascript" => "js".to_string(),
        "application/vnd.openxmlformats-officedocument.wordprocessingml.document" => {
            "docx".to_string()
        }
        "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" => "xlsx".to_string(),
        "application/vnd.openxmlformats-officedocument.presentationml.presentation" => {
            "pptx".to_string()
        }
        _ => "file".to_string(),
    }
}

fn doc_category(ext: &str) -> DocCategoryFilter {
    match ext {
        "pdf" => DocCategoryFilter::Pdf,
        "js" | "ts" | "tsx" | "jsx" | "rs" | "py" | "go" | "c" | "cpp" | "h" | "hpp" | "java"
        | "kt" | "swift" | "rb" | "php" | "json" | "toml" | "yaml" | "yml" | "html" | "css"
        | "sh" | "bat" | "ps1" | "sql" | "xml" => DocCategoryFilter::Code,
        "zip" | "tar" | "gz" | "tgz" | "bz2" | "xz" | "7z" | "rar" => DocCategoryFilter::Archives,
        "doc" | "docx" | "txt" | "md" | "rtf" | "odt" | "ppt" | "pptx" | "xls" | "xlsx" | "csv"
        | "ods" => DocCategoryFilter::Office,
        _ => DocCategoryFilter::Other,
    }
}

fn doc_badge_style(ext: &str, theme: &Theme) -> (String, Hsla) {
    let label = if ext.len() > 4 {
        ext[..4].to_ascii_uppercase()
    } else {
        ext.to_ascii_uppercase()
    };
    let color = match doc_category(ext) {
        DocCategoryFilter::Pdf => theme.danger,
        DocCategoryFilter::Code => theme.info,
        DocCategoryFilter::Archives => theme.warning,
        DocCategoryFilter::Office => {
            if matches!(ext, "csv" | "xls" | "xlsx" | "ods") {
                theme.success
            } else {
                theme.primary
            }
        }
        DocCategoryFilter::Other | DocCategoryFilter::All => theme.muted_foreground,
    };
    (label, color)
}

fn prefer_media(existing: &Option<MediaContent>, candidate: &MediaContent) -> bool {
    let Some(cur) = existing else {
        return true;
    };
    let score = |m: &MediaContent| -> u8 {
        (u8::from(m.cache_key.is_some()) << 2)
            | (u8::from(!m.data.is_empty() && !m.data_is_preview) << 1)
            | u8::from(m.preview_cache_key.is_some() || !m.data.is_empty())
    };
    score(candidate) > score(cur)
}

fn sort_items(items: &mut [MediaItemView], sort_by: SortOrder) {
    match sort_by {
        SortOrder::Newest => items.sort_by_key(|item| std::cmp::Reverse(item.timestamp_ms)),
        SortOrder::Oldest => items.sort_by_key(|item| item.timestamp_ms),
        SortOrder::Largest => items.sort_by(|a, b| {
            b.file_size
                .cmp(&a.file_size)
                .then_with(|| b.timestamp_ms.cmp(&a.timestamp_ms))
        }),
    }
}

pub struct MediaModal {
    active_tab: MediaTab,
    search_open: bool,
    search_query: String,
    search_input: Entity<TextInputState>,
    filter_menu_open: bool,
    sent_by: SentByFilter,
    sort_by: SortOrder,
    only_starred: bool,
    media_kind: MediaKindFilter,
    doc_category: DocCategoryFilter,
    only_with_preview: bool,
    select_mode: bool,
    selected_ids: HashSet<String>,
    star_overrides: HashMap<String, bool>,
    deleted_ids: HashSet<String>,
    scroll: ScrollHandle,
    pages: HashMap<MediaTab, TabPageState>,
    thumbs: IndexMap<String, ModalThumb>,
    link_thumbs: IndexMap<String, Arc<RenderImage>>,
    thumb_queue: VecDeque<ThumbJob>,
    thumb_queued: HashSet<String>,
    thumb_in_flight: HashSet<String>,
    thumb_failed: HashSet<String>,
    force_download_ids: HashSet<String>,
    thumb_worker: Option<gpui::Task<()>>,
    network_budget: usize,
    // Row context menu, inline Forward picker, Delete confirmation, toast
    row_menu: Option<RowMenuState>,
    row_menu_seq: u64,
    forward_targets: Option<Vec<ActionTarget>>,
    forward_selected_chats: HashSet<String>,
    forward_search_query: String,
    forward_search_input: Entity<TextInputState>,
    delete_targets: Option<Vec<ActionTarget>>,
    toast: Option<String>,
    toast_task: Option<gpui::Task<()>>,
    // Embedded full-window Media Viewer lightbox
    lightbox_msg_id: Option<String>,
    lightbox_items: Vec<MediaItemView>,
    lightbox_seq: u64,
    lightbox_hd: Option<(String, Arc<RenderImage>)>,
    video_player: VideoPlayer,
    audio_player: AudioPlayer,
    video_muted: bool,
    video_fullscreen: bool,
    video_pip: bool,
    video_load_seq: u64,
    video_tick_task: Option<gpui::Task<()>>,
    caption_expanded: bool,
    caption_scroll: ScrollHandle,
    // Lifecycle
    was_open: bool,
    active_account: AccountId,
}

impl MediaModal {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let forward_search_input = cx.new(|cx| TextInputState::new("Search chats...", cx));
        cx.subscribe(&forward_search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.forward_search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let active_account = stores::session(cx).read(cx).active_account();
        let timeline = stores::timeline(cx);
        let chats = stores::chats(cx);
        let nav = stores::nav(cx);
        let session = stores::session(cx);
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&nav, |this, nav, cx| {
            if !nav.read(cx).is_media_modal_open() && this.was_open {
                this.reset_modal_session(cx);
            }
        })
        .detach();
        cx.observe(&session, |this, session, cx| {
            let current = session.read(cx).active_account();
            if current != this.active_account {
                this.active_account = current;
                this.reset_modal_session(cx);
            }
            cx.notify();
        })
        .detach();

        Self {
            active_tab: MediaTab::Media,
            search_open: false,
            search_query: String::new(),
            search_input,
            filter_menu_open: false,
            sent_by: SentByFilter::All,
            sort_by: SortOrder::Newest,
            only_starred: false,
            media_kind: MediaKindFilter::All,
            doc_category: DocCategoryFilter::All,
            only_with_preview: false,
            select_mode: false,
            selected_ids: HashSet::new(),
            star_overrides: HashMap::new(),
            deleted_ids: HashSet::new(),
            scroll: ScrollHandle::new(),
            pages: HashMap::new(),
            thumbs: IndexMap::new(),
            link_thumbs: IndexMap::new(),
            thumb_queue: VecDeque::new(),
            thumb_queued: HashSet::new(),
            thumb_in_flight: HashSet::new(),
            thumb_failed: HashSet::new(),
            force_download_ids: HashSet::new(),
            thumb_worker: None,
            network_budget: NETWORK_FETCH_BUDGET_PER_PAGE,
            row_menu: None,
            row_menu_seq: 0,
            forward_targets: None,
            forward_selected_chats: HashSet::new(),
            forward_search_query: String::new(),
            forward_search_input,
            delete_targets: None,
            toast: None,
            toast_task: None,
            lightbox_msg_id: None,
            lightbox_items: Vec::new(),
            lightbox_seq: 0,
            lightbox_hd: None,
            video_player: VideoPlayer::new(),
            audio_player: AudioPlayer::new(),
            video_muted: false,
            video_fullscreen: false,
            video_pip: false,
            video_load_seq: 0,
            video_tick_task: None,
            caption_expanded: false,
            caption_scroll: ScrollHandle::new(),
            was_open: false,
            active_account,
        }
    }

    pub fn set_tab(&mut self, tab: MediaTab, cx: &mut Context<Self>) {
        if self.active_tab != tab {
            self.active_tab = tab;
            self.selected_ids.clear();
            self.row_menu = None;
            self.close_lightbox(cx);
            for j in self.thumb_queue.drain(..) {
                self.thumb_queued.remove(&j.key);
            }
            self.scroll.set_offset(point(Pixels::ZERO, Pixels::ZERO));
            cx.notify();
        }
    }

    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.delete_targets.take().is_some() {
            cx.notify();
            return true;
        }
        if self.forward_targets.take().is_some() {
            self.forward_selected_chats.clear();
            self.forward_search_query.clear();
            self.forward_search_input.update(cx, |i, cx| i.clear(cx));
            cx.notify();
            return true;
        }
        if self.row_menu.take().is_some() {
            cx.notify();
            return true;
        }
        if self.lightbox_msg_id.is_some() {
            if self.video_fullscreen {
                self.video_fullscreen = false;
                cx.notify();
            } else {
                self.close_lightbox(cx);
            }
            return true;
        }
        if self.select_mode {
            self.select_mode = false;
            self.selected_ids.clear();
            cx.notify();
            return true;
        }
        if self.search_open || self.filter_menu_open {
            self.search_open = false;
            self.filter_menu_open = false;
            cx.notify();
            return true;
        }
        false
    }

    pub(crate) fn reset_modal_session(&mut self, cx: &mut Context<Self>) {
        self.close_lightbox(cx);
        for (_, entry) in self.thumbs.drain(..) {
            crate::utils::queue_gpu_drop(entry.image);
        }
        for (_, image) in self.link_thumbs.drain(..) {
            crate::utils::queue_gpu_drop(image);
        }
        self.thumb_worker = None;
        self.thumb_queue.clear();
        self.thumb_queued.clear();
        self.thumb_in_flight.clear();
        self.thumb_failed.clear();
        self.force_download_ids.clear();
        self.pages.clear();
        self.selected_ids.clear();
        self.select_mode = false;
        self.row_menu = None;
        self.forward_targets = None;
        self.forward_selected_chats.clear();
        self.delete_targets = None;
        self.toast = None;
        self.toast_task = None;
        self.network_budget = NETWORK_FETCH_BUDGET_PER_PAGE;
        self.was_open = false;
        cx.notify();
    }

    fn show_toast(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast = Some(msg.into());
        self.toast_task = Some(cx.spawn(async move |this, cx| {
            crate::platform::sleep(Duration::from_secs(2)).await;
            let _ = this.update(cx, |m, cx| {
                m.toast = None;
                m.toast_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn store_thumb(&mut self, key: String, image: Arc<RenderImage>, is_full: bool) {
        if let Some(old) = self.thumbs.shift_remove(&key) {
            crate::utils::queue_gpu_drop(old.image);
        }
        self.thumbs.insert(key, ModalThumb { image, is_full });
        while self.thumbs.len() > MAX_MODAL_THUMBS {
            let Some((_, evicted)) = self.thumbs.shift_remove_index(0) else {
                break;
            };
            crate::utils::queue_gpu_drop(evicted.image);
        }
    }

    fn store_link_thumb(&mut self, key: String, image: Arc<RenderImage>) {
        if let Some(old) = self.link_thumbs.shift_remove(&key) {
            crate::utils::queue_gpu_drop(old);
        }
        self.link_thumbs.insert(key, image);
        while self.link_thumbs.len() > MAX_MODAL_LINK_THUMBS {
            let Some((_, evicted)) = self.link_thumbs.shift_remove_index(0) else {
                break;
            };
            crate::utils::queue_gpu_drop(evicted);
        }
    }

    fn ensure_initial_page(&mut self, tab: MediaTab, cx: &mut Context<Self>) {
        let needs = self
            .pages
            .get(&tab)
            .is_none_or(|p| !p.initialized && !p.loading);
        if needs {
            self.load_next_page(tab, cx);
        }
    }

    fn load_next_page(&mut self, tab: MediaTab, cx: &mut Context<Self>) {
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            return;
        };
        let cursor = {
            let page = self.pages.entry(tab).or_default();
            if page.loading || (page.initialized && !page.has_more) {
                return;
            }
            page.loading = true;
            page.initialized = true;
            page.cursor.clone()
        };
        let account = self.active_account;
        let wire_tab = tab.to_wire();
        cx.spawn(async move |this, cx| {
            let res = client
                .load_all_shared_media(wire_tab, cursor, PAGE_SIZE)
                .await;
            let _ = this.update(cx, |m, cx| {
                if m.active_account != account {
                    return;
                }
                let page = m.pages.entry(tab).or_default();
                page.loading = false;
                match res {
                    Ok(Ok(result)) => {
                        let mut senders = Vec::new();
                        if let Some(last) = result.items.last() {
                            page.cursor =
                                Some((last.timestamp_ms, last.seq, last.message_id.clone()));
                        }
                        for item in result.items {
                            if !is_standard_chat_jid(&item.chat_jid) {
                                continue;
                            }
                            if let Some(s) = &item.sender_jid {
                                senders.push(s.clone());
                            }
                            page.items.push(item);
                        }
                        page.has_more = result.has_more;
                        m.network_budget = m
                            .network_budget
                            .saturating_add(NETWORK_FETCH_BUDGET_PER_PAGE);
                        if !senders.is_empty() {
                            crate::hooks::sync_sender_avatars(senders, cx);
                        }
                    }
                    _ => {
                        page.has_more = false;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn enqueue_thumb(&mut self, job: ThumbJob) {
        if self.thumb_queued.contains(&job.key)
            || self.thumb_in_flight.contains(&job.key)
            || self.thumb_failed.contains(&job.key)
        {
            return;
        }
        let queued_same_kind = self
            .thumb_queue
            .iter()
            .filter(|j| j.is_link_preview == job.is_link_preview)
            .count();
        let at_cap = if job.is_link_preview {
            self.link_thumbs.len() + queued_same_kind >= MAX_MODAL_LINK_THUMBS
        } else {
            self.thumbs.len() + queued_same_kind >= MAX_MODAL_THUMBS
        };
        if at_cap {
            return;
        }
        self.thumb_queued.insert(job.key.clone());
        self.thumb_queue.push_back(job);
    }

    fn retry_thumb(&mut self, id: &str, cx: &mut Context<Self>) {
        self.thumb_failed.remove(id);
        self.thumb_queued.remove(id);
        self.force_download_ids.insert(id.to_string());
        self.network_budget = self.network_budget.saturating_add(4);
        cx.notify();
    }

    fn start_thumb_worker(&mut self, cx: &mut Context<Self>) {
        if self.thumb_worker.is_some() || self.thumb_queue.is_empty() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |m, cx| {
                    let job = m.thumb_queue.pop_front();
                    if let Some(ref j) = job {
                        m.thumb_queued.remove(&j.key);
                        m.thumb_in_flight.insert(j.key.clone());
                        cx.notify();
                    } else {
                        m.thumb_worker = None;
                    }
                    job
                });
                let Ok(Some(job)) = next else {
                    break;
                };

                let (client, connected, media_cache) = cx.update(|cx| {
                    let sess = stores::session(cx);
                    let s = sess.read(cx);
                    let client = s.client_arc();
                    let connected = matches!(s.app_state(), AppState::Connected);
                    let cache = client
                        .as_ref()
                        .map(|c| c.media_cache())
                        .or_else(crate::session::Session::retained_media_cache);
                    (client, connected, cache)
                });

                let mut got_thumb = false;
                let delegated_poster = false;

                if job.is_link_preview {
                    // 1. Inline thumbnail bytes (link_preview.thumbnail / media.data)
                    if let Some(bytes) = &job.inline_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    // 2. RAM cache
                    if !got_thumb
                        && let Some(bytes) = &job.ram_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    // 3. Daemon disk cache (full banner or preview)
                    if !got_thumb
                        && let Some(key) = &job.cache_key
                        && let Some(cache) = &media_cache
                        && let Ok(Ok(bytes)) = cache.read_deferred(key, MAX_MODAL_IMAGE_BYTES).await
                        && let Some(img) = decode_on_bg(cx, bytes).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && let Some(key) = &job.preview_cache_key
                        && let Some(cache) = &media_cache
                        && let Ok(Ok(bytes)) =
                            cache.read_deferred(key, MAX_MODAL_PREVIEW_BYTES).await
                        && let Some(img) = decode_on_bg(cx, bytes).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    // 4. Persistent GUI cache
                    if !got_thumb
                        && !job.preview_content_hash.is_empty()
                        && let Ok(Some(bytes)) = crate::session::read_persistent_media_async(
                            job.preview_content_hash.clone(),
                        )
                        .await
                        && let Some(img) = decode_on_bg(cx, Arc::new(bytes)).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && !job.content_hash.is_empty()
                        && let Ok(Some(bytes)) =
                            crate::session::read_persistent_media_async(job.content_hash.clone())
                                .await
                        && let Some(img) = decode_on_bg(cx, Arc::new(bytes)).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_link_thumb(job.key.clone(), img);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    // 5. Daemon / network fetch for HQ link banner
                    if !got_thumb
                        && let Some(dl) = job.preview_downloadable.or(job.downloadable)
                        && let Some(client) = &client
                        && connected
                    {
                        let can_fetch = this
                            .update(cx, |m, _| {
                                if m.network_budget > 0 {
                                    m.network_budget -= 1;
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if can_fetch
                            && let Ok(Ok(bytes)) =
                                client.download_downloadable_media(dl.clone()).await
                        {
                            let hash = dl.content_hash().to_vec();
                            if !hash.is_empty() {
                                crate::session::write_persistent_media_async(hash, bytes.clone());
                            }
                            if let Some(img) = decode_on_bg(cx, bytes).await {
                                let _ = this.update(cx, |m, cx| {
                                    m.store_link_thumb(job.key.clone(), img);
                                    cx.notify();
                                });
                                got_thumb = true;
                            }
                        }
                    }
                } else if job.is_video {
                    if let Some(key) = &job.preview_cache_key
                        && let Some(cache) = &media_cache
                        && let Ok(Ok(bytes)) =
                            cache.read_deferred(key, MAX_MODAL_PREVIEW_BYTES).await
                        && let Some(img) = decode_on_bg(cx, bytes).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && !job.preview_content_hash.is_empty()
                        && let Ok(Some(bytes)) = crate::session::read_persistent_media_async(
                            job.preview_content_hash.clone(),
                        )
                        .await
                        && let Some(img) = decode_on_bg(cx, Arc::new(bytes)).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && let Some(bytes) = &job.inline_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && let Some(bytes) = &job.ram_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    // Extract frame 0 directly from local video bytes into MediaModal's thumb cache.
                    if !got_thumb {
                        let mut video_bytes = cx.update(|cx| {
                            stores::timeline(cx).read(cx).downloaded_video_for(&job.key)
                        });
                        if video_bytes.is_none()
                            && let Some(key) = &job.cache_key
                            && let Some(cache) = &media_cache
                            && let Ok(Ok(bytes)) = cache
                                .read_deferred(key, crate::hooks::media_queue::MAX_VIDEO_BYTES)
                                .await
                        {
                            video_bytes = Some(bytes);
                        }
                        if video_bytes.is_none()
                            && !job.content_hash.is_empty()
                            && let Ok(Some(bytes)) = crate::session::read_persistent_media_async(
                                job.content_hash.clone(),
                            )
                            .await
                        {
                            video_bytes = Some(Arc::new(bytes));
                        }
                        if let Some(bytes) = video_bytes
                            && let Ok(decoder) = crate::video::build_decoder(cx, bytes).await
                            && let Some(img) =
                                decoder.current_frame().and_then(|f| f.poster_image())
                        {
                            let _ = this.update(cx, |m, cx| {
                                m.store_thumb(job.key.clone(), img, true);
                                cx.notify();
                            });
                            got_thumb = true;
                        }
                    }
                    if !got_thumb
                        && let Some(dl) = job.preview_downloadable
                        && let Some(client) = &client
                        && connected
                    {
                        let can_fetch = this
                            .update(cx, |m, _| {
                                if job.force_download || m.network_budget > 0 {
                                    if !job.force_download {
                                        m.network_budget -= 1;
                                    }
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if can_fetch
                            && let Ok(Ok(bytes)) = client.download_downloadable_media(dl).await
                        {
                            if !job.preview_content_hash.is_empty() {
                                crate::session::write_persistent_media_async(
                                    job.preview_content_hash,
                                    bytes.clone(),
                                );
                            }
                            if let Some(img) = decode_on_bg(cx, bytes).await {
                                let _ = this.update(cx, |m, cx| {
                                    m.store_thumb(job.key.clone(), img, true);
                                    cx.notify();
                                });
                                got_thumb = true;
                            }
                        }
                    }
                    if !got_thumb
                        && let Some(dl) = job.downloadable
                        && let Some(client) = &client
                        && connected
                        && (job.force_download || dl.file_length <= MAX_AUTO_VIDEO_THUMB_BYTES)
                    {
                        let can_fetch = this
                            .update(cx, |m, _| {
                                if job.force_download || m.network_budget > 0 {
                                    if !job.force_download {
                                        m.network_budget -= 1;
                                    }
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if can_fetch
                            && let Ok(Ok(bytes)) = client.download_downloadable_media(dl).await
                        {
                            if !job.content_hash.is_empty() {
                                crate::session::write_persistent_media_async(
                                    job.content_hash,
                                    bytes.clone(),
                                );
                            }
                            if let Ok(decoder) = crate::video::build_decoder(cx, bytes).await
                                && let Some(img) =
                                    decoder.current_frame().and_then(|f| f.poster_image())
                            {
                                let _ = this.update(cx, |m, cx| {
                                    m.store_thumb(job.key.clone(), img, true);
                                    cx.notify();
                                });
                                got_thumb = true;
                            }
                        }
                    }
                } else {
                    if let Some(bytes) = &job.ram_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && let Some(key) = &job.cache_key
                        && let Some(cache) = &media_cache
                        && let Ok(Ok(bytes)) = cache.read_deferred(key, MAX_MODAL_IMAGE_BYTES).await
                        && let Some(img) = decode_on_bg(cx, bytes).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && !job.content_hash.is_empty()
                        && let Ok(Some(bytes)) =
                            crate::session::read_persistent_media_async(job.content_hash.clone())
                                .await
                        && let Some(img) = decode_on_bg(cx, Arc::new(bytes)).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, true);
                            cx.notify();
                        });
                        got_thumb = true;
                    }

                    let mut is_full = got_thumb;
                    if !got_thumb
                        && let Some(key) = &job.preview_cache_key
                        && let Some(cache) = &media_cache
                        && let Ok(Ok(bytes)) =
                            cache.read_deferred(key, MAX_MODAL_PREVIEW_BYTES).await
                        && let Some(img) = decode_on_bg(cx, bytes).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, false);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && !job.preview_content_hash.is_empty()
                        && let Ok(Some(bytes)) = crate::session::read_persistent_media_async(
                            job.preview_content_hash.clone(),
                        )
                        .await
                        && let Some(img) = decode_on_bg(cx, Arc::new(bytes)).await
                    {
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, false);
                            cx.notify();
                        });
                        got_thumb = true;
                    }
                    if !got_thumb
                        && let Some(bytes) = &job.inline_bytes
                        && let Some(img) = decode_on_bg(cx, bytes.clone()).await
                    {
                        let inline_full = !job.inline_is_preview && job.downloadable.is_none();
                        let _ = this.update(cx, |m, cx| {
                            m.store_thumb(job.key.clone(), img, inline_full);
                            cx.notify();
                        });
                        got_thumb = true;
                        is_full = inline_full;
                    }

                    if !is_full
                        && let Some(dl) = job.downloadable
                        && let Some(client) = &client
                        && connected
                    {
                        let can_fetch = this
                            .update(cx, |m, _| {
                                if m.network_budget > 0 {
                                    m.network_budget -= 1;
                                    true
                                } else {
                                    false
                                }
                            })
                            .unwrap_or(false);
                        if can_fetch
                            && let Ok(Ok(bytes)) = client.download_downloadable_media(dl).await
                        {
                            if !job.content_hash.is_empty() {
                                crate::session::write_persistent_media_async(
                                    job.content_hash,
                                    bytes.clone(),
                                );
                            }
                            if let Some(img) = decode_on_bg(cx, bytes).await {
                                let _ = this.update(cx, |m, cx| {
                                    m.store_thumb(job.key.clone(), img, true);
                                    cx.notify();
                                });
                                got_thumb = true;
                            }
                        }
                    }
                }

                let finished = this.update(cx, |m, cx| {
                    m.thumb_in_flight.remove(&job.key);
                    m.force_download_ids.remove(&job.key);
                    if !got_thumb
                        && !delegated_poster
                        && !m.thumbs.contains_key(&job.key)
                        && !m.link_thumbs.contains_key(&job.key)
                    {
                        m.thumb_failed.insert(job.key.clone());
                    }
                    cx.notify();
                });
                if finished.is_err() {
                    break;
                }
            }
        });
        self.thumb_worker = Some(task);
    }

    // ---- Lightbox & video playback ----

    pub(crate) fn step_gallery(&mut self, step: GalleryStep, cx: &mut Context<Self>) -> bool {
        if self.video_pip
            || self.video_fullscreen
            || self.delete_targets.is_some()
            || self.forward_targets.is_some()
            || self.row_menu.is_some()
        {
            return false;
        }
        let Some(id) = self.lightbox_msg_id.as_ref() else {
            return false;
        };
        let Some(position) = self.lightbox_items.iter().position(|m| m.id == *id) else {
            return false;
        };
        if let Some(item) = step.neighbor(&self.lightbox_items, position).cloned() {
            self.open_lightbox(&item, cx);
        }
        true
    }

    fn open_lightbox(&mut self, item: &MediaItemView, cx: &mut Context<Self>) {
        self.lightbox_seq = self.lightbox_seq.wrapping_add(1);
        self.lightbox_msg_id = Some(item.id.clone());
        if let Some((_, old)) = self.lightbox_hd.take() {
            crate::utils::queue_gpu_drop(old);
        }
        self.caption_expanded = false;
        self.video_fullscreen = false;
        self.video_pip = false;
        self.video_player.unload();
        self.audio_player.stop();
        self.video_tick_task = None;

        if item.is_video {
            if let Some(media) = &item.media {
                self.start_video_for_item(item.id.clone(), media, cx);
            }
        } else if let Some(media) = &item.media {
            self.load_hd_image(item.id.clone(), media.clone(), cx);
        }
        cx.notify();
    }

    fn close_lightbox(&mut self, cx: &mut Context<Self>) {
        self.lightbox_msg_id = None;
        self.lightbox_items.clear();
        if let Some((_, old)) = self.lightbox_hd.take() {
            crate::utils::queue_gpu_drop(old);
        }
        self.video_load_seq = self.video_load_seq.wrapping_add(1);
        self.video_player.unload();
        self.audio_player.stop();
        self.video_tick_task = None;
        self.video_fullscreen = false;
        self.video_pip = false;
        cx.notify();
    }

    fn load_hd_image(&mut self, id: String, media: MediaContent, cx: &mut Context<Self>) {
        let seq = self.lightbox_seq;
        let client = stores::session(cx).read(cx).client_arc();
        let cache = client
            .as_ref()
            .map(|c| c.media_cache())
            .or_else(crate::session::Session::retained_media_cache);
        let ram_bytes = stores::timeline(cx).read(cx).downloaded_media_for(&id);
        let content_hash = media
            .downloadable
            .as_ref()
            .map(|d| d.content_hash().to_vec())
            .unwrap_or_default();
        cx.spawn(async move |this, cx| {
            let mut bytes = ram_bytes;
            if bytes.is_none()
                && let Some(key) = &media.cache_key
                && let Some(cache) = &cache
                && let Ok(Ok(b)) = cache.read_deferred(key, MAX_MODAL_IMAGE_BYTES).await
            {
                bytes = Some(b);
            }
            if bytes.is_none()
                && !content_hash.is_empty()
                && let Ok(Some(b)) =
                    crate::session::read_persistent_media_async(content_hash.clone()).await
            {
                bytes = Some(Arc::new(b));
            }
            if bytes.is_none()
                && let Some(dl) = media.downloadable.clone()
                && let Some(client) = &client
                && let Ok(Ok(b)) = client.download_downloadable_media(dl).await
            {
                if !content_hash.is_empty() {
                    crate::session::write_persistent_media_async(content_hash, b.clone());
                }
                bytes = Some(b);
            }
            let Some(bytes) = bytes else {
                return;
            };
            let img = cx
                .background_spawn(async move { crate::utils::original_photo(&bytes) })
                .await;
            if let Some(img) = img {
                let _ = this.update(cx, |m, cx| {
                    if m.lightbox_seq == seq && m.lightbox_msg_id.as_deref() == Some(id.as_str()) {
                        if let Some((_, old)) = m.lightbox_hd.replace((id, img)) {
                            crate::utils::queue_gpu_drop(old);
                        }
                        cx.notify();
                    }
                });
            }
        })
        .detach();
    }

    fn start_video_for_item(
        &mut self,
        msg_id: String,
        media: &MediaContent,
        cx: &mut Context<Self>,
    ) {
        let seq = self.video_load_seq.wrapping_add(1);
        self.video_load_seq = seq;
        let cached_bytes = stores::timeline(cx).update(cx, |tl, _| {
            tl.note_video_opened(&msg_id);
            tl.video_sources(&msg_id, media)
                .collect::<smallvec::SmallVec<[_; 3]>>()
        });
        let dl_meta = media.downloadable.clone();
        let key = media.cache_key.clone();
        let prep = self.video_player.set_downloading();
        let account = self.active_account;
        let client = stores::session(cx).read(cx).client_arc();

        cx.spawn(async move |this, cx| {
            let result = crate::hooks::media_queue::load_video(
                cx,
                cached_bytes,
                key,
                dl_meta,
                client,
                |cx, stage| {
                    this.update(cx, |m, cx| {
                        if m.video_load_seq != seq || !m.video_player.owns_preparation(&prep) {
                            return false;
                        }
                        m.video_player.set_load_stage(stage);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                },
            )
            .await;
            let _ = this.update(cx, |m, cx| {
                if m.video_load_seq != seq
                    || !m.video_player.owns_preparation(&prep)
                    || m.active_account != account
                {
                    return;
                }
                match result {
                    Ok((mut decoder, _)) => {
                        if let Some(audio) = decoder.take_audio() {
                            m.video_player.set_audio(audio);
                        }
                        m.video_player.load(decoder);
                        m.toggle_video_playback(cx);
                    }
                    Err(e) => {
                        m.video_player.set_error(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn toggle_video_playback(&mut self, cx: &mut Context<Self>) {
        if self.video_player.state().is_playing() {
            self.video_player.pause();
            self.audio_player.pause();
        } else {
            self.video_player.play();
            if !self.video_muted {
                self.video_player.start_audio(&mut self.audio_player);
            }
        }
        self.sync_video_tick(cx);
        cx.notify();
    }

    fn toggle_video_mute(&mut self, cx: &mut Context<Self>) {
        self.video_muted = !self.video_muted;
        if self.video_muted {
            self.audio_player.stop();
        } else if self.video_player.state().is_playing() {
            self.video_player.start_audio(&mut self.audio_player);
        }
        cx.notify();
    }

    fn cycle_video_speed(&mut self, cx: &mut Context<Self>) {
        let cur = self.video_player.speed();
        let next = if (cur - 1.0).abs() < 0.05 {
            1.5
        } else if (cur - 1.5).abs() < 0.05 {
            2.0
        } else if (cur - 2.0).abs() < 0.05 {
            0.5
        } else {
            1.0
        };
        self.video_player.set_speed(next);
        if self.video_player.state().is_playing() && !self.video_muted {
            self.video_player.start_audio(&mut self.audio_player);
        }
        cx.notify();
    }

    fn seek_video(&mut self, frac: f32, cx: &mut Context<Self>) {
        self.video_player.seek_fraction(frac);
        if self.video_player.state().is_playing() && !self.video_muted {
            self.video_player.start_audio(&mut self.audio_player);
        }
        self.sync_video_tick(cx);
        cx.notify();
    }

    fn sync_video_tick(&mut self, cx: &mut Context<Self>) {
        let need = self.video_player.state().is_playing()
            || (self.video_player.state().is_paused() && self.video_player.needs_frame());
        if !need {
            self.video_tick_task = None;
            return;
        }
        if self.video_tick_task.is_some() {
            return;
        }
        self.video_tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                crate::platform::sleep(Duration::from_millis(33)).await;
                let keep = this
                    .update(cx, |m, cx| {
                        let was_playing = m.video_player.state().is_playing();
                        let changed = m.video_player.update();
                        if was_playing && !m.video_player.state().is_playing() {
                            m.audio_player.stop();
                        }
                        let keep = m.video_player.state().is_playing()
                            || (m.video_player.state().is_paused() && m.video_player.needs_frame());
                        if !keep {
                            m.video_tick_task = None;
                        }
                        if changed || !keep {
                            cx.notify();
                        }
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        }));
    }

    // ---- Message Actions ----

    fn go_to_message(&mut self, chat_jid: String, msg_id: String, cx: &mut Context<Self>) {
        self.close_lightbox(cx);
        self.row_menu = None;
        stores::timeline(cx).update(cx, |tl, cx| {
            tl.request_jump_to_message(chat_jid.clone(), msg_id, cx);
        });
        stores::nav(cx).update(cx, |n, cx| {
            n.open_page(stores::NavPage::Chats, cx);
        });
        crate::hooks::select_chat(Some(chat_jid), cx);
    }

    fn reply_to_item(&mut self, item: &MediaItemView, privately: bool, cx: &mut Context<Self>) {
        let target_chat = if privately {
            let Some(sender) = item.sender_jid.clone() else {
                return;
            };
            sender
        } else {
            item.chat_jid.clone()
        };
        let kind = if item.is_video {
            Some(QuotedKind::Video)
        } else if item
            .media
            .as_ref()
            .is_some_and(|m| m.media_type == MediaType::Image)
        {
            Some(QuotedKind::Image)
        } else if item
            .media
            .as_ref()
            .is_some_and(|m| m.media_type == MediaType::Document)
        {
            Some(QuotedKind::Document)
        } else {
            None
        };
        let quoted = QuotedMessage {
            remote_jid: privately.then(|| item.chat_jid.clone()),
            message_id: item.id.clone(),
            sender: item
                .sender_jid
                .clone()
                .unwrap_or_else(|| item.chat_jid.clone()),
            sender_name: item.sender_label.clone(),
            preview: item.caption.clone().unwrap_or_else(|| item.title.clone()),
            kind,
            thumbnail: None,
            duration_secs: item.duration_secs,
            is_animated: false,
        };
        self.close_lightbox(cx);
        self.row_menu = None;
        stores::timeline(cx).update(cx, |tl, cx| {
            tl.set_reply_target(&target_chat, quoted, cx);
        });
        stores::nav(cx).update(cx, |n, cx| {
            n.open_page(stores::NavPage::Chats, cx);
        });
        crate::hooks::select_chat(Some(target_chat), cx);
    }

    fn toggle_star_targets(&mut self, targets: Vec<ActionTarget>, cx: &mut Context<Self>) {
        let all_starred = !targets.is_empty() && targets.iter().all(|t| t.starred);
        let next = !all_starred;
        for t in targets {
            self.star_overrides.insert(t.id.clone(), next);
            crate::hooks::star_message(t.chat_jid, t.id, next, cx);
        }
        self.show_toast(if next { "Starred" } else { "Unstarred" }, cx);
        cx.notify();
    }

    fn save_targets(&mut self, targets: Vec<ActionTarget>, cx: &mut Context<Self>) {
        let client = stores::session(cx).read(cx).client_arc();
        let cache = client
            .as_ref()
            .map(|c| c.media_cache())
            .or_else(crate::session::Session::retained_media_cache);
        let count = targets.len();
        if count == 0 {
            return;
        }
        self.show_toast(
            if count == 1 {
                "Saving file..."
            } else {
                "Saving selected files..."
            },
            cx,
        );
        for target in targets {
            let Some(media) = target.media else {
                continue;
            };
            let file_name = media
                .file_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| {
                    let ext = extract_extension(None, Some(&media.mime_type));
                    format!("oxidezap-{}.{ext}", target.id)
                });
            let ram = stores::timeline(cx)
                .read(cx)
                .downloaded_media_for(&target.id);
            let client_c = client.clone();
            let cache_c = cache.clone();
            let content_hash = media
                .downloadable
                .as_ref()
                .map(|d| d.content_hash().to_vec())
                .unwrap_or_default();
            cx.spawn(async move |_, cx| {
                let mut bytes = ram;
                if bytes.is_none()
                    && let Some(key) = &media.cache_key
                    && let Some(c) = &cache_c
                    && let Ok(Ok(b)) = c.read_deferred(key, MAX_MODAL_IMAGE_BYTES).await
                {
                    bytes = Some(b);
                }
                if bytes.is_none()
                    && !content_hash.is_empty()
                    && let Ok(Some(b)) =
                        crate::session::read_persistent_media_async(content_hash.clone()).await
                {
                    bytes = Some(Arc::new(b));
                }
                if bytes.is_none()
                    && let Some(dl) = media.downloadable.clone()
                    && let Some(c) = &client_c
                    && let Ok(Ok(b)) = c.download_downloadable_media(dl).await
                {
                    if !content_hash.is_empty() {
                        crate::session::write_persistent_media_async(content_hash, b.clone());
                    }
                    bytes = Some(b);
                }
                if let Some(bytes) = bytes {
                    let fut = cx.update(|cx| {
                        crate::platform::download::save_with_dialog(cx, &file_name, bytes)
                    });
                    if let Err(err) = fut.await {
                        log::warn!("[media_modal] save failed: {err}");
                    }
                }
            })
            .detach();
        }
    }

    fn execute_forward(&mut self, cx: &mut Context<Self>) {
        let Some(targets) = self.forward_targets.take() else {
            return;
        };
        let dest_chats: Vec<String> = self.forward_selected_chats.drain().collect();
        self.forward_search_query.clear();
        self.forward_search_input.update(cx, |i, cx| i.clear(cx));
        if dest_chats.is_empty() || targets.is_empty() {
            cx.notify();
            return;
        }
        let Some(client) = stores::session(cx).read(cx).client_arc() else {
            self.show_toast("Not connected", cx);
            return;
        };
        let mut by_source: HashMap<String, Vec<String>> = HashMap::new();
        for t in targets {
            by_source.entry(t.chat_jid).or_default().push(t.id);
        }
        for dest in &dest_chats {
            for (source, ids) in &by_source {
                drop(client.forward_messages(source.clone(), ids.clone(), dest.clone()));
            }
        }
        self.select_mode = false;
        self.selected_ids.clear();
        self.show_toast(
            if dest_chats.len() == 1 {
                "Forwarded"
            } else {
                "Forwarded to selected chats"
            },
            cx,
        );
    }

    fn execute_delete(&mut self, for_everyone: bool, cx: &mut Context<Self>) {
        let Some(targets) = self.delete_targets.take() else {
            return;
        };
        for t in targets {
            self.deleted_ids.insert(t.id.clone());
            self.selected_ids.remove(&t.id);
            if self.lightbox_msg_id.as_deref() == Some(t.id.as_str()) {
                self.close_lightbox(cx);
            }
            crate::hooks::revoke_message(t.chat_jid, t.id, for_everyone && t.is_from_me, cx);
        }
        if self.selected_ids.is_empty() {
            self.select_mode = false;
        }
        self.show_toast(
            if for_everyone {
                "Deleted for everyone"
            } else {
                "Deleted for you"
            },
            cx,
        );
        cx.notify();
    }

    // ---- Rendering helpers for overlays ----

    fn render_row_menu(
        &self,
        menu: &RowMenuState,
        viewport: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let this = cx.entity();
        let item = menu.item.clone();
        let can_reply_privately =
            item.chat_jid.ends_with("@g.us") && !item.is_from_me && item.sender_jid.is_some();

        let e_sel = this.clone();
        let e_go = this.clone();
        let e_rep = this.clone();
        let e_priv = this.clone();
        let e_fwd = this.clone();
        let e_star = this.clone();
        let e_del = this.clone();
        let e_close = this;

        let menu_row = |id: &'static str,
                        icon: IconName,
                        label: &'static str,
                        danger: bool,
                        on_c: Box<dyn Fn(&mut Window, &mut App) + 'static>| {
            let color = if danger {
                theme.danger
            } else {
                theme.foreground
            };
            div()
                .id(id)
                .w_full()
                .px(metrics.space_md())
                .py(metrics.space_sm())
                .rounded(theme.radius_sm)
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| on_c(w, cx))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    svg()
                        .path(icon.path())
                        .size(metrics.icon_small())
                        .text_color(color),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(color)
                        .child(label),
                )
        };

        let i_sel = item.clone();
        let i_go = item.clone();
        let i_rep = item.clone();
        let i_priv = item.clone();
        let i_fwd = ActionTarget::from(&item);
        let i_star = ActionTarget::from(&item);
        let i_del = ActionTarget::from(&item);
        let star_label = if item.starred { "Unstar" } else { "Star" };

        let slide_px = f32::from(metrics.motion_page_offset());
        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("mm-row-menu-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_close.update(cx, |m, cx| {
                                m.row_menu = None;
                                cx.notify();
                            });
                        })
                        .child(
                            anchored()
                                .position(menu.position)
                                .snap_to_window_with_margin(metrics.space_md())
                                .child(
                                    div()
                                        .id("mm-row-menu")
                                        .w(stores::LayoutMode::clamp_extent(
                                            metrics.gallery_col_date() + metrics.space_lg(),
                                            viewport.width,
                                            metrics,
                                        ))
                                        .p(metrics.space_xs())
                                        .rounded(theme.radius_lg)
                                        .bg(theme.elevated)
                                        .border_1()
                                        .border_color(theme.border)
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .flex()
                                        .flex_col()
                                        .child(menu_row(
                                            "mm-rm-select",
                                            IconName::CheckSquare,
                                            "Select",
                                            false,
                                            Box::new(move |_, cx| {
                                                e_sel.update(cx, |m, cx| {
                                                    m.row_menu = None;
                                                    m.select_mode = true;
                                                    m.selected_ids.insert(i_sel.id.clone());
                                                    cx.notify();
                                                });
                                            }),
                                        ))
                                        .child(div().py(metrics.space_xxs()).child(Divider::new()))
                                        .child(menu_row(
                                            "mm-rm-goto",
                                            IconName::MessageSquare,
                                            "Go to message",
                                            false,
                                            Box::new(move |_, cx| {
                                                e_go.update(cx, |m, cx| {
                                                    m.go_to_message(
                                                        i_go.chat_jid.clone(),
                                                        i_go.id.clone(),
                                                        cx,
                                                    );
                                                });
                                            }),
                                        ))
                                        .child(menu_row(
                                            "mm-rm-reply",
                                            IconName::Reply,
                                            "Reply",
                                            false,
                                            Box::new(move |_, cx| {
                                                e_rep.update(cx, |m, cx| {
                                                    m.reply_to_item(&i_rep, false, cx);
                                                });
                                            }),
                                        ))
                                        .when(can_reply_privately, |el| {
                                            el.child(menu_row(
                                                "mm-rm-reply-priv",
                                                IconName::User,
                                                "Reply privately",
                                                false,
                                                Box::new(move |_, cx| {
                                                    e_priv.update(cx, |m, cx| {
                                                        m.reply_to_item(&i_priv, true, cx);
                                                    });
                                                }),
                                            ))
                                        })
                                        .child(menu_row(
                                            "mm-rm-forward",
                                            IconName::Forward,
                                            "Forward",
                                            false,
                                            Box::new(move |_, cx| {
                                                e_fwd.update(cx, |m, cx| {
                                                    m.row_menu = None;
                                                    m.forward_targets = Some(vec![i_fwd.clone()]);
                                                    m.forward_selected_chats.clear();
                                                    cx.notify();
                                                });
                                            }),
                                        ))
                                        .child(menu_row(
                                            "mm-rm-star",
                                            IconName::Star,
                                            star_label,
                                            false,
                                            Box::new(move |_, cx| {
                                                e_star.update(cx, |m, cx| {
                                                    m.row_menu = None;
                                                    m.toggle_star_targets(vec![i_star.clone()], cx);
                                                });
                                            }),
                                        ))
                                        .child(div().py(metrics.space_xxs()).child(Divider::new()))
                                        .child(menu_row(
                                            "mm-rm-delete",
                                            IconName::Trash,
                                            "Delete",
                                            true,
                                            Box::new(move |_, cx| {
                                                e_del.update(cx, |m, cx| {
                                                    m.row_menu = None;
                                                    m.delete_targets = Some(vec![i_del.clone()]);
                                                    cx.notify();
                                                });
                                            }),
                                        ))
                                        .with_animation(
                                            SharedString::from(format!(
                                                "mm-row-menu-anim-{}",
                                                menu.seq
                                            )),
                                            Animation::new(Duration::from_millis(FAST_MS))
                                                .with_easing(ease_out_cubic),
                                            move |el, delta| {
                                                let dy = (1.0 - delta) * -slide_px;
                                                el.relative().top(Pixels::from(dy)).opacity(delta)
                                            },
                                        ),
                                ),
                        ),
                ),
        )
        .with_priority(35)
        .into_any_element()
    }

    fn render_forward_picker(
        &self,
        viewport: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let this = cx.entity();
        let q = self.forward_search_query.trim().to_lowercase();
        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let chat_rows: Vec<(String, String, Option<ImageSource>)> = {
            let chats = stores::chats(cx);
            let cs = chats.read(cx);
            cs.media_chat_jids()
                .into_iter()
                .filter_map(|jid| {
                    let chat = cs.chat_by_jid(&jid)?;
                    let name = cs.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                    if !q.is_empty() && !name.to_lowercase().contains(&q) {
                        return None;
                    }
                    let av_key = cs.avatar_key_for_sender(&jid);
                    let av = crate::hooks::resolve_avatar_image(av_key.as_deref(), cx);
                    Some((jid, name, av))
                })
                .collect()
        };
        let count = self.forward_selected_chats.len();
        let e_cancel = this.clone();
        let e_close = this.clone();
        let e_send = this.clone();

        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("mm-fwd-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(theme.scrim)
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(metrics.space_xl())
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_close.update(cx, |m, cx| {
                                m.forward_targets = None;
                                m.forward_selected_chats.clear();
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .id("mm-fwd-panel")
                                .w(stores::LayoutMode::clamp_extent(
                                    metrics.sidebar_width() + metrics.space_xxxl() * 2.0,
                                    viewport.width,
                                    metrics,
                                ))
                                .max_w_full()
                                .max_h(stores::LayoutMode::clamp_extent(
                                    metrics.modal_max_height() * 0.8,
                                    viewport.height,
                                    metrics,
                                ))
                                .max_h_full()
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .overflow_hidden()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .px(metrics.space_lg())
                                        .py(metrics.space_md())
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(Heading::subtitle("Forward to"))
                                        .child(
                                            IconButton::new("mm-fwd-close", IconName::X)
                                                .circular()
                                                .on_click(move |_, cx| {
                                                    e_cancel.update(cx, |m, cx| {
                                                        m.forward_targets = None;
                                                        m.forward_selected_chats.clear();
                                                        cx.notify();
                                                    });
                                                }),
                                        ),
                                )
                                .child(Divider::new())
                                .child(
                                    div().px(metrics.space_lg()).py(metrics.space_sm()).child(
                                        TextInput::new(
                                            "mm-fwd-search",
                                            self.forward_search_input.clone(),
                                        )
                                        .pill()
                                        .leading_icon(IconName::Search),
                                    ),
                                )
                                .child(
                                    div()
                                        .id("mm-fwd-list")
                                        .flex_1()
                                        .min_h(Pixels::ZERO)
                                        .overflow_y_scroll()
                                        .px(metrics.space_sm())
                                        .pb(metrics.space_sm())
                                        .flex()
                                        .flex_col()
                                        .children(chat_rows.into_iter().map(|(jid, name, av)| {
                                            let selected =
                                                self.forward_selected_chats.contains(&jid);
                                            let j_click = jid.clone();
                                            let e_row = this.clone();
                                            let mut avatar = Avatar::from_name(&name).small();
                                            if av.is_some() {
                                                avatar = avatar.photo(av);
                                            }
                                            div()
                                                .id(SharedString::from(format!(
                                                    "mm-fwd-chat-{jid}"
                                                )))
                                                .w_full()
                                                .px(metrics.space_md())
                                                .py(metrics.space_sm())
                                                .rounded(theme.radius_md)
                                                .cursor_pointer()
                                                .hover(|s| s.bg(theme.list_hover))
                                                .on_click(move |_, _, cx| {
                                                    e_row.update(cx, |m, cx| {
                                                        if !m
                                                            .forward_selected_chats
                                                            .remove(&j_click)
                                                        {
                                                            m.forward_selected_chats
                                                                .insert(j_click.clone());
                                                        }
                                                        cx.notify();
                                                    });
                                                })
                                                .flex()
                                                .items_center()
                                                .gap(metrics.space_md())
                                                .child(
                                                    div()
                                                        .size(metrics.checkbox_size_sm())
                                                        .rounded(theme.radius_sm)
                                                        .bg(if selected {
                                                            theme.primary
                                                        } else {
                                                            theme.elevated
                                                        })
                                                        .border_1()
                                                        .border_color(if selected {
                                                            theme.primary
                                                        } else {
                                                            theme.border
                                                        })
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .when(selected, |el| {
                                                            el.child(
                                                                svg()
                                                                    .path(IconName::Check.path())
                                                                    .size(metrics.icon_micro())
                                                                    .text_color(
                                                                        theme.primary_foreground,
                                                                    ),
                                                            )
                                                        }),
                                                )
                                                .child(avatar)
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w(Pixels::ZERO)
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .whitespace_nowrap()
                                                        .text_size(metrics.text_body())
                                                        .text_color(theme.foreground)
                                                        .child(name),
                                                )
                                        })),
                                )
                                .child(Divider::new())
                                .child(
                                    div()
                                        .px(metrics.space_lg())
                                        .py(metrics.space_md())
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            Text::new(format!("{count} selected"))
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        )
                                        .child(
                                            Button::new("mm-fwd-send", "Forward")
                                                .primary()
                                                .disabled(count == 0)
                                                .on_click(move |_, cx| {
                                                    e_send
                                                        .update(cx, |m, cx| m.execute_forward(cx));
                                                }),
                                        ),
                                ),
                        ),
                ),
        )
        .with_priority(45)
        .into_any_element()
    }

    fn render_delete_dialog(
        &self,
        targets: &[ActionTarget],
        viewport: gpui::Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let this = cx.entity();
        let can_everyone = !targets.is_empty() && targets.iter().all(|t| t.is_from_me);
        let label = if targets.len() == 1 {
            format!("Delete \"{}\"? ", targets[0].title)
        } else {
            format!("Delete {} selected items?", targets.len())
        };
        let e_bg = this.clone();
        let e_cancel = this.clone();
        let e_me = this.clone();
        let e_all = this;

        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("mm-del-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(theme.scrim)
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .p(metrics.space_xl())
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_bg.update(cx, |m, cx| {
                                m.delete_targets = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .id("mm-del-panel")
                                .w(stores::LayoutMode::clamp_extent(
                                    metrics.sidebar_width() + metrics.space_xxxl(),
                                    viewport.width,
                                    metrics,
                                ))
                                .max_w_full()
                                .max_h_full()
                                .overflow_y_scroll()
                                .p(metrics.space_xl())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_lg())
                                .child(Heading::subtitle("Delete message"))
                                .child(
                                    Text::new(label)
                                        .scale(TextScale::Body)
                                        .relevancy(Relevancy::Muted),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(metrics.space_sm())
                                        .child(
                                            Button::new("mm-del-cancel", "Cancel")
                                                .ghost()
                                                .on_click(move |_, cx| {
                                                    e_cancel.update(cx, |m, cx| {
                                                        m.delete_targets = None;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .child(
                                            Button::new("mm-del-me", "Delete for me")
                                                .danger()
                                                .on_click(move |_, cx| {
                                                    e_me.update(cx, |m, cx| {
                                                        m.execute_delete(false, cx)
                                                    });
                                                }),
                                        )
                                        .when(can_everyone, |el| {
                                            el.child(
                                                Button::new("mm-del-all", "Delete for everyone")
                                                    .danger()
                                                    .on_click(move |_, cx| {
                                                        e_all.update(cx, |m, cx| {
                                                            m.execute_delete(true, cx)
                                                        });
                                                    }),
                                            )
                                        }),
                                ),
                        ),
                ),
        )
        .with_priority(46)
        .into_any_element()
    }
}

async fn decode_on_bg(cx: &mut gpui::AsyncApp, bytes: Arc<Vec<u8>>) -> Option<Arc<RenderImage>> {
    cx.background_spawn(async move { crate::utils::media_modal_thumb(&bytes) })
        .await
}

fn tab_button(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id(id)
        .h_full()
        .px(metrics.space_lg())
        .border_b_2()
        .border_color(if active {
            theme.primary
        } else {
            theme.surface.opacity(0.0)
        })
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .items_center()
        .justify_center()
        .child(
            div()
                .text_size(metrics.text_strong())
                .font_weight(if active {
                    FontWeight::SEMIBOLD
                } else {
                    FontWeight::MEDIUM
                })
                .text_color(if active {
                    theme.primary
                } else {
                    theme.muted_foreground
                })
                .child(label),
        )
        .into_any_element()
}

fn filter_pill(
    id: &'static str,
    label: &'static str,
    active: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .id(id)
        .px(metrics.space_md())
        .py(metrics.space_xxs())
        .rounded_full()
        .bg(if active {
            theme.primary_soft
        } else {
            theme.elevated
        })
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .text_size(metrics.text_small())
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::NORMAL
        })
        .text_color(if active {
            theme.primary
        } else {
            theme.foreground
        })
        .child(label)
        .into_any_element()
}

fn bucket_header(heading: String, subtitle: String, cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    div()
        .w_full()
        .pt(metrics.space_sm())
        .pb(metrics.space_xs())
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .child(
            Text::new(heading)
                .scale(TextScale::Body)
                .semibold()
                .relevancy(Relevancy::Primary),
        )
        .when(!subtitle.is_empty(), |el| {
            el.child(
                Text::new(subtitle)
                    .scale(TextScale::Meta)
                    .relevancy(Relevancy::Muted),
            )
        })
}

fn row_action_btn(
    id: SharedString,
    icon: IconName,
    cx: &App,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let group_name = SharedString::from(format!("{id}-grp"));
    div()
        .id(id)
        .group(group_name.clone())
        .size(metrics.avatar_inline())
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_color(theme.surface.opacity(0.0))
        .cursor_pointer()
        .hover(|s| s.bg(theme.elevated).border_color(theme.border))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |ev, w, cx| {
            cx.stop_propagation();
            on_click(ev, w, cx);
        })
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(icon.path())
                .size(metrics.icon_small())
                .text_color(theme.muted_foreground)
                .group_hover(group_name, |s| s.text_color(theme.foreground)),
        )
        .into_any_element()
}

fn render_media_tile(
    item: MediaItemView,
    tile_h: Pixels,
    select_mode: bool,
    selected_ids: &HashSet<String>,
    e_sel: &Entity<MediaModal>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let is_sel = selected_ids.contains(&item.id);
    let item_id = item.id.clone();
    let item_for_open = item.clone();
    let e_item = e_sel.clone();
    let e_retry = e_sel.clone();
    let retry_id = item.id.clone();

    div()
        .id(SharedString::from(format!("media-tile-{item_id}")))
        .flex_1()
        .min_w(Pixels::ZERO)
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            if select_mode {
                e_item.update(cx, |m, cx| {
                    if !m.selected_ids.remove(&item_id) {
                        m.selected_ids.insert(item_id.clone());
                    }
                    cx.notify();
                });
            } else {
                e_item.update(cx, |m, cx| m.open_lightbox(&item_for_open, cx));
            }
        })
        .child(
            div()
                .relative()
                .w_full()
                .h(tile_h)
                .rounded(theme.radius_md)
                .bg(theme.inset)
                .border_1()
                .border_color(if is_sel {
                    theme.primary
                } else {
                    theme.border_subtle
                })
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(if let Some(src) = item.thumb {
                    div()
                        .relative()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(img(src).size_full().object_fit(ObjectFit::Cover))
                        .when(item.is_video, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .size(metrics.icon_media_large())
                                    .rounded_full()
                                    .bg(theme.scrim)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::Play.path())
                                            .size(metrics.icon_small())
                                            .text_color(theme.on_scrim),
                                    ),
                            )
                        })
                        .when(item.thumb_upgrading, |el| {
                            el.child(
                                div()
                                    .absolute()
                                    .top(metrics.space_xs())
                                    .left(metrics.space_xs())
                                    .p(metrics.space_xxs())
                                    .rounded_full()
                                    .bg(theme.scrim)
                                    .child(Spinner::new(SharedString::from(format!(
                                        "media-up-spin-{}",
                                        item.id
                                    )))),
                            )
                        })
                        .into_any_element()
                } else if item.thumb_loading {
                    div()
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .rounded_full()
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(Spinner::new(SharedString::from(format!(
                            "media-spin-{}",
                            item.id
                        ))))
                        .child(
                            div()
                                .text_size(metrics.text_micro())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.muted_foreground)
                                .child("Loading"),
                        )
                        .into_any_element()
                } else {
                    let dl_label = (item.file_size > 0)
                        .then(|| crate::utils::format_file_size(item.file_size));
                    div()
                        .id(SharedString::from(format!("media-dl-{retry_id}")))
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .rounded_full()
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            e_retry.update(cx, |m, cx| m.retry_thumb(&retry_id, cx));
                        })
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            svg()
                                .path(IconName::Download.path())
                                .size(metrics.icon_micro())
                                .text_color(theme.foreground),
                        )
                        .when_some(dl_label, |el, lbl| {
                            el.child(
                                div()
                                    .text_size(metrics.text_micro())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(lbl),
                            )
                        })
                        .into_any_element()
                })
                .when(select_mode, |el| {
                    el.child(
                        div()
                            .absolute()
                            .top(metrics.space_xs())
                            .right(metrics.space_xs())
                            .size(metrics.checkbox_size_sm())
                            .rounded(theme.radius_sm)
                            .bg(if is_sel {
                                theme.primary
                            } else {
                                theme.elevated
                            })
                            .border_1()
                            .border_color(if is_sel { theme.primary } else { theme.border })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(is_sel, |b| {
                                b.child(
                                    svg()
                                        .path(IconName::Check.path())
                                        .size(metrics.icon_micro())
                                        .text_color(theme.primary_foreground),
                                )
                            }),
                    )
                })
                .when_some(item.duration_label, |el, dur| {
                    el.child(
                        div()
                            .absolute()
                            .bottom(metrics.space_xs())
                            .left(metrics.space_xs())
                            .px(metrics.space_xs())
                            .py(metrics.space_xxs())
                            .rounded(theme.radius_sm)
                            .bg(theme.scrim.opacity(0.6))
                            .flex()
                            .items_center()
                            .gap(metrics.space_xxs())
                            .child(
                                svg()
                                    .path(IconName::Video.path())
                                    .size(metrics.icon_micro())
                                    .text_color(theme.on_scrim),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_micro())
                                    .text_color(theme.on_scrim)
                                    .child(dur),
                            ),
                    )
                }),
        )
        .child(
            div()
                .w_full()
                .px(metrics.space_xxs())
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(metrics.text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(item.sender_label),
                )
                .when(item.starred, |el| {
                    el.child(
                        svg()
                            .path(IconName::Star.path())
                            .size(metrics.icon_micro())
                            .text_color(theme.warning),
                    )
                }),
        )
        .into_any_element()
}

fn render_media_rows(
    items: Vec<MediaItemView>,
    tile_h: Pixels,
    select_mode: bool,
    selected_ids: &HashSet<String>,
    e_sel: &Entity<MediaModal>,
    cx: &App,
) -> Vec<gpui::AnyElement> {
    let metrics = cx.product().metrics;
    items
        .chunks(5)
        .map(|chunk| {
            let fillers = 5usize.saturating_sub(chunk.len());
            div()
                .w_full()
                .flex()
                .flex_row()
                .gap(metrics.space_xs())
                .children(chunk.iter().cloned().map(|item| {
                    render_media_tile(item, tile_h, select_mode, selected_ids, e_sel, cx)
                }))
                .children((0..fillers).map(|_| div().flex_1()))
                .into_any_element()
        })
        .collect()
}

fn render_table_header(
    first_col: &'static str,
    second_col: &'static str,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .w_full()
        .px(metrics.space_xl())
        .py(metrics.space_sm())
        .bg(theme.surface)
        .border_b_1()
        .border_color(theme.border_subtle)
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_basis(relative(0.46))
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(first_col),
        )
        .child(
            div()
                .flex_basis(relative(0.24))
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(second_col),
        )
        .child(
            div()
                .flex_basis(relative(0.20))
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child("Sent by"),
        )
        .child(div().flex_1())
}

fn render_doc_row(
    item: MediaItemView,
    today: NaiveDate,
    select_mode: bool,
    selected: bool,
    this: &Entity<MediaModal>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let (badge_label, badge_color) = doc_badge_style(&item.file_ext, theme);
    let size_label = if item.file_size > 0 {
        format!(
            "{} • {}",
            crate::utils::format_file_size(item.file_size),
            badge_label
        )
    } else {
        badge_label.clone()
    };
    let mut avatar = Avatar::from_name(&item.sender_label).small();
    if item.sender_avatar.is_some() {
        avatar = avatar.photo(item.sender_avatar.clone());
    }
    let caption_text = item.caption.clone().filter(|s| !s.trim().is_empty());
    let ts_label = format_compact_timestamp(item.timestamp_ms, today);

    let e_row = this.clone();
    let e_dl = this.clone();
    let e_menu = this.clone();
    let id_sel = item.id.clone();
    let jid_go = item.chat_jid.clone();
    let target_dl = ActionTarget::from(&item);
    let item_for_menu = item.clone();

    div()
        .id(SharedString::from(format!("media-doc-{}", item.id)))
        .w_full()
        .px(metrics.space_sm())
        .py(metrics.space_sm())
        .border_b_1()
        .border_color(theme.border_subtle)
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, _, cx| {
            e_row.update(cx, |m, cx| {
                if select_mode {
                    if !m.selected_ids.remove(&id_sel) {
                        m.selected_ids.insert(id_sel.clone());
                    }
                    cx.notify();
                } else {
                    m.go_to_message(jid_go.clone(), id_sel.clone(), cx);
                }
            });
        })
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_basis(relative(0.46))
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .when(select_mode, |el| {
                    el.child(
                        div()
                            .size(metrics.checkbox_size_sm())
                            .flex_shrink_0()
                            .rounded(theme.radius_sm)
                            .bg(if selected {
                                theme.primary
                            } else {
                                theme.elevated
                            })
                            .border_1()
                            .border_color(if selected {
                                theme.primary
                            } else {
                                theme.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |b| {
                                b.child(
                                    svg()
                                        .path(IconName::Check.path())
                                        .size(metrics.icon_micro())
                                        .text_color(theme.primary_foreground),
                                )
                            }),
                    )
                })
                .child(
                    div()
                        .size(metrics.avatar_row())
                        .flex_shrink_0()
                        .rounded(theme.radius_md)
                        .bg(badge_color.opacity(0.14))
                        .border_1()
                        .border_color(badge_color.opacity(0.32))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(metrics.text_micro())
                        .font_weight(FontWeight::BOLD)
                        .text_color(badge_color)
                        .child(badge_label),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(metrics.text_body())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(item.title),
                                )
                                .when(item.starred, |el| {
                                    el.child(
                                        svg()
                                            .path(IconName::Star.path())
                                            .size(metrics.icon_micro())
                                            .text_color(theme.warning),
                                    )
                                }),
                        )
                        .child(
                            Text::new(size_label)
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        ),
                ),
        )
        .child(
            div()
                .flex_basis(relative(0.24))
                .min_w(Pixels::ZERO)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(metrics.text_small())
                .text_color(if caption_text.is_some() {
                    theme.foreground
                } else {
                    theme.muted_foreground
                })
                .child(caption_text.unwrap_or_else(|| "No caption".to_string())),
        )
        .child(
            div()
                .flex_basis(relative(0.20))
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(item.sender_label),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_micro())
                                .text_color(theme.muted_foreground)
                                .child(ts_label),
                        ),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("mm-doc-actions-{}", item.id)))
                .flex_1()
                .flex()
                .items_center()
                .justify_end()
                .gap(metrics.space_xxs())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(row_action_btn(
                    SharedString::from(format!("mm-doc-dl-{}", item.id)),
                    IconName::Download,
                    cx,
                    move |_, _, cx| {
                        e_dl.update(cx, |m, cx| m.save_targets(vec![target_dl.clone()], cx));
                    },
                ))
                .child(row_action_btn(
                    SharedString::from(format!("mm-doc-more-{}", item.id)),
                    IconName::ChevronDown,
                    cx,
                    move |ev, _, cx| {
                        let pos = ev.position();
                        e_menu.update(cx, |m, cx| {
                            m.row_menu_seq = m.row_menu_seq.wrapping_add(1);
                            m.row_menu = Some(RowMenuState {
                                item: item_for_menu.clone(),
                                position: pos,
                                seq: m.row_menu_seq,
                            });
                            cx.notify();
                        });
                    },
                )),
        )
        .into_any_element()
}

fn render_link_row(
    item: MediaItemView,
    today: NaiveDate,
    select_mode: bool,
    selected: bool,
    this: &Entity<MediaModal>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let url = item.title.clone();
    let display_title = item
        .caption
        .clone()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| url.clone());
    // When there's a link preview title, show message snippet (if distinct from URL) in Message column.
    let mut avatar = Avatar::from_name(&item.sender_label).small();
    if item.sender_avatar.is_some() {
        avatar = avatar.photo(item.sender_avatar.clone());
    }
    let ts_label = format_compact_timestamp(item.timestamp_ms, today);

    let e_row = this.clone();
    let e_copy = this.clone();
    let e_menu = this.clone();
    let id_sel = item.id.clone();
    let url_open = url.clone();
    let url_open_btn = url.clone();
    let url_copy = url.clone();
    let item_for_menu = item.clone();

    div()
        .id(SharedString::from(format!("media-link-{}", item.id)))
        .w_full()
        .px(metrics.space_sm())
        .py(metrics.space_sm())
        .border_b_1()
        .border_color(theme.border_subtle)
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, _, cx| {
            if select_mode {
                e_row.update(cx, |m, cx| {
                    if !m.selected_ids.remove(&id_sel) {
                        m.selected_ids.insert(id_sel.clone());
                    }
                    cx.notify();
                });
            } else {
                cx.open_url(&url_open);
            }
        })
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_basis(relative(0.46))
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .when(select_mode, |el| {
                    el.child(
                        div()
                            .size(metrics.checkbox_size_sm())
                            .flex_shrink_0()
                            .rounded(theme.radius_sm)
                            .bg(if selected {
                                theme.primary
                            } else {
                                theme.elevated
                            })
                            .border_1()
                            .border_color(if selected {
                                theme.primary
                            } else {
                                theme.border
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .when(selected, |b| {
                                b.child(
                                    svg()
                                        .path(IconName::Check.path())
                                        .size(metrics.icon_micro())
                                        .text_color(theme.primary_foreground),
                                )
                            }),
                    )
                })
                .child(
                    div()
                        .size(metrics.avatar_row())
                        .flex_shrink_0()
                        .rounded(theme.radius_md)
                        .overflow_hidden()
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(if let Some(src) = item.thumb {
                            img(src)
                                .size_full()
                                .object_fit(ObjectFit::Cover)
                                .into_any_element()
                        } else if item.thumb_loading {
                            Spinner::new(SharedString::from(format!("mm-lp-spin-{}", item.id)))
                                .into_any_element()
                        } else {
                            svg()
                                .path(IconName::Link.path())
                                .size(metrics.icon_small())
                                .text_color(theme.muted_foreground)
                                .into_any_element()
                        }),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(metrics.text_body())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(display_title),
                                )
                                .when(item.starred, |el| {
                                    el.child(
                                        svg()
                                            .path(IconName::Star.path())
                                            .size(metrics.icon_micro())
                                            .text_color(theme.warning),
                                    )
                                }),
                        )
                        .child(
                            Text::new(item.domain)
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        ),
                ),
        )
        .child(
            div()
                .flex_basis(relative(0.24))
                .min_w(Pixels::ZERO)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(metrics.text_small())
                .text_color(if item.file_ext.is_empty() {
                    theme.muted_foreground
                } else {
                    theme.foreground
                })
                .child(if item.file_ext.is_empty() {
                    "No caption".to_string()
                } else {
                    item.file_ext
                }),
        )
        .child(
            div()
                .flex_basis(relative(0.20))
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(avatar)
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.foreground)
                                .child(item.sender_label),
                        )
                        .child(
                            div()
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .text_size(metrics.text_micro())
                                .text_color(theme.muted_foreground)
                                .child(ts_label),
                        ),
                ),
        )
        .child(
            div()
                .id(SharedString::from(format!("mm-link-actions-{}", item.id)))
                .flex_1()
                .flex()
                .items_center()
                .justify_end()
                .gap(metrics.space_xxs())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(|_, _, cx| cx.stop_propagation())
                .child(row_action_btn(
                    SharedString::from(format!("mm-link-copy-{}", item.id)),
                    IconName::Copy,
                    cx,
                    move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(url_copy.clone()));
                        e_copy.update(cx, |m, cx| m.show_toast("Link copied", cx));
                    },
                ))
                .child(row_action_btn(
                    SharedString::from(format!("mm-link-open-{}", item.id)),
                    IconName::Globe,
                    cx,
                    move |_, _, cx| {
                        cx.open_url(&url_open_btn);
                    },
                ))
                .child(row_action_btn(
                    SharedString::from(format!("mm-link-more-{}", item.id)),
                    IconName::ChevronDown,
                    cx,
                    move |ev, _, cx| {
                        let pos = ev.position();
                        e_menu.update(cx, |m, cx| {
                            m.row_menu_seq = m.row_menu_seq.wrapping_add(1);
                            m.row_menu = Some(RowMenuState {
                                item: item_for_menu.clone(),
                                position: pos,
                                seq: m.row_menu_seq,
                            });
                            cx.notify();
                        });
                    },
                )),
        )
        .into_any_element()
}

impl Render for MediaModal {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::MediaModal,
        );
        self.was_open = true;
        self.ensure_initial_page(self.active_tab, cx);

        // Automatic scroll-triggered SQLite pagination.
        let scrolled = (-f32::from(self.scroll.offset().y)).max(0.0);
        let max_y = f32::from(self.scroll.max_offset().y).max(0.0);
        if self
            .pages
            .get(&self.active_tab)
            .is_some_and(|p| p.initialized && p.has_more && !p.loading)
            && (max_y <= 0.0 || (max_y - scrolled) <= AUTO_PAGE_THRESHOLD_PX)
        {
            self.load_next_page(self.active_tab, cx);
        }

        let metrics = cx.product().metrics;
        let this = cx.entity();

        let vw = f32::from(window.viewport_size().width);
        let vh = f32::from(window.viewport_size().height);
        let modal_w = f32::from(stores::LayoutMode::clamp_extent(
            Pixels::from((vw - f32::from(metrics.space_xxxl()) * 2.0).clamp(
                f32::from(metrics.modal_min_width()).min(vw),
                f32::from(metrics.modal_max_width()),
            )),
            Pixels::from(vw),
            metrics,
        ));
        let modal_h = f32::from(stores::LayoutMode::clamp_extent(
            Pixels::from((vh - f32::from(metrics.space_xxxl()) * 2.0).clamp(
                f32::from(metrics.modal_min_height()).min(vh),
                f32::from(metrics.modal_max_height()),
            )),
            Pixels::from(vh),
            metrics,
        ));

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };
        let q = self.search_query.trim().to_lowercase();
        let today = oxidezap_core::time::now_utc()
            .with_timezone(&Local)
            .date_naive();

        let mut candidates: Vec<CandidateEntry> = Vec::new();
        let mut by_id: HashMap<String, usize> = HashMap::new();

        // 1. Live messages in TimelineStore (strictly standard 1:1 & group chats only).
        for entry in stores::timeline(cx).read(cx).all_messages_snapshot() {
            if !is_standard_chat_jid(&entry.chat_jid) {
                continue;
            }
            let msg = &entry.message;
            if self.deleted_ids.contains(&msg.id) {
                continue;
            }
            let idx = candidates.len();
            by_id.insert(msg.id.clone(), idx);
            let starred = self
                .star_overrides
                .get(&msg.id)
                .copied()
                .unwrap_or(msg.starred);
            candidates.push(CandidateEntry {
                id: msg.id.clone(),
                chat_jid: entry.chat_jid,
                kind: if msg.is_text {
                    "text".to_string()
                } else {
                    String::new()
                },
                sender_jid: (!msg.sender.is_empty()).then(|| msg.sender.clone()),
                sender_name: msg.sender_name.clone(),
                is_from_me: msg.is_from_me,
                starred,
                timestamp_ms: msg.timestamp.timestamp_millis(),
                date: msg.timestamp.with_timezone(&Local).date_naive(),
                content: msg.content.clone(),
                links: msg
                    .link_preview
                    .as_ref()
                    .map(|p| vec![p.url.clone()])
                    .unwrap_or_default(),
                link_preview: msg.link_preview.clone(),
                media: msg.media.clone(),
            });
        }

        // 2. Merge paginated cross-chat SQLite rows + ChatsStore cached rows.
        let mut merge_shared = |item: &SharedMediaItem| {
            if !is_standard_chat_jid(&item.chat_jid) || self.deleted_ids.contains(&item.message_id)
            {
                return;
            }
            let local_dt = DateTime::<Utc>::from_timestamp_millis(item.timestamp_ms)
                .unwrap_or_else(oxidezap_core::time::now_utc)
                .with_timezone(&Local);
            let starred = self
                .star_overrides
                .get(&item.message_id)
                .copied()
                .unwrap_or(item.starred);
            if let Some(&idx) = by_id.get(&item.message_id) {
                let existing = &mut candidates[idx];
                if let Some(m) = &item.media
                    && prefer_media(&existing.media, m)
                {
                    existing.media = Some(m.clone());
                }
                if existing.sender_jid.is_none() && item.sender_jid.is_some() {
                    existing.sender_jid = item.sender_jid.clone();
                }
                if existing.link_preview.is_none() && item.link_preview.is_some() {
                    existing.link_preview = item.link_preview.clone();
                }
                if existing.links.is_empty() && !item.links.is_empty() {
                    existing.links = item.links.clone();
                }
                if existing.kind.is_empty() && !item.kind.is_empty() {
                    existing.kind = item.kind.clone();
                }
                existing.starred = starred;
            } else {
                let idx = candidates.len();
                by_id.insert(item.message_id.clone(), idx);
                candidates.push(CandidateEntry {
                    id: item.message_id.clone(),
                    chat_jid: item.chat_jid.clone(),
                    kind: item.kind.clone(),
                    sender_jid: item.sender_jid.clone(),
                    sender_name: item.sender_name.clone(),
                    is_from_me: item.is_from_me,
                    starred,
                    timestamp_ms: item.timestamp_ms,
                    date: local_dt.date_naive(),
                    content: item.text.clone(),
                    links: item.links.clone(),
                    link_preview: item.link_preview.clone(),
                    media: item.media.clone(),
                });
            }
        };

        if let Some(page) = self.pages.get(&self.active_tab) {
            for item in &page.items {
                merge_shared(item);
            }
        }
        {
            let chats = stores::chats(cx);
            let chat_store = chats.read(cx);
            for jid in chat_store.media_chat_jids() {
                if !is_standard_chat_jid(&jid) {
                    continue;
                }
                for item in chat_store.shared_media_for(&jid) {
                    merge_shared(item);
                }
            }
        }

        let mut media_items: Vec<MediaItemView> = Vec::new();
        let mut doc_items: Vec<MediaItemView> = Vec::new();
        let mut link_items: Vec<MediaItemView> = Vec::new();
        let mut jobs_to_enqueue: Vec<ThumbJob> = Vec::new();

        {
            let tl_store = stores::timeline(cx);
            let tl = tl_store.read(cx);
            let chats = stores::chats(cx);
            let chat_store = chats.read(cx);
            for entry in candidates {
                if self.only_starred && !entry.starred {
                    continue;
                }
                match self.sent_by {
                    SentByFilter::All => {}
                    SentByFilter::You if !entry.is_from_me => continue,
                    SentByFilter::Others if entry.is_from_me => continue,
                    _ => {}
                }

                let sender_label = if entry.is_from_me {
                    "You".to_string()
                } else {
                    entry
                        .sender_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty() && !s.contains("@lid"))
                        .map(str::to_owned)
                        .or_else(|| {
                            chat_store.chat_by_jid(&entry.chat_jid).map(|chat| {
                                chat_store.display_name_for(
                                    &chat,
                                    own_jid.as_deref(),
                                    own_lid.as_deref(),
                                )
                            })
                        })
                        .unwrap_or_else(|| "Contact".to_string())
                };
                let avatar_key = if entry.is_from_me {
                    stores::session(cx)
                        .read(cx)
                        .account_avatar_key()
                        .map(str::to_owned)
                } else {
                    entry
                        .sender_jid
                        .as_deref()
                        .and_then(|j| chat_store.avatar_key_for_sender(j))
                        .or_else(|| chat_store.avatar_key_for_sender(&entry.chat_jid))
                };
                let sender_avatar = crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);

                match self.active_tab {
                    MediaTab::Media => {
                        let Some(media) = &entry.media else {
                            continue;
                        };
                        // Link preview banners on text messages belong to the Links tab, not Media.
                        if entry.kind == "text"
                            || !matches!(media.media_type, MediaType::Image | MediaType::Video)
                        {
                            continue;
                        }
                        let file_size = media
                            .downloadable
                            .as_ref()
                            .map(|d| d.file_length)
                            .filter(|&n| n > 0)
                            .unwrap_or(media.data.len() as u64);
                        let is_video = media.media_type == MediaType::Video;
                        match self.media_kind {
                            MediaKindFilter::All => {}
                            MediaKindFilter::Photos if is_video => continue,
                            MediaKindFilter::Videos if !is_video => continue,
                            _ => {}
                        }
                        let title = media
                            .caption
                            .clone()
                            .or_else(|| media.file_name.clone())
                            .unwrap_or_else(|| {
                                if is_video {
                                    "Video".to_string()
                                } else {
                                    "Photo".to_string()
                                }
                            });
                        if !q.is_empty()
                            && !sender_label.to_lowercase().contains(&q)
                            && !title.to_lowercase().contains(&q)
                        {
                            continue;
                        }

                        let cached_thumb = self.thumbs.get(&entry.id);
                        let thumb = cached_thumb
                            .map(|t| ImageSource::from(t.image.clone()))
                            .or_else(|| is_video.then(|| tl.video_poster_for(&entry.id)).flatten());
                        let needs_job = thumb.is_none()
                            || cached_thumb
                                .is_some_and(|t| !t.is_full && media.downloadable.is_some());
                        let queued_media = self
                            .thumb_queue
                            .iter()
                            .filter(|j| !j.is_link_preview)
                            .count();
                        if needs_job
                            && !self.thumb_queued.contains(&entry.id)
                            && !self.thumb_in_flight.contains(&entry.id)
                            && !self.thumb_failed.contains(&entry.id)
                            && self.thumbs.len() + queued_media + jobs_to_enqueue.len()
                                < MAX_MODAL_THUMBS
                        {
                            jobs_to_enqueue.push(ThumbJob {
                                key: entry.id.clone(),
                                chat_jid: entry.chat_jid.clone(),
                                is_video,
                                is_link_preview: false,
                                force_download: self.force_download_ids.contains(&entry.id),
                                ram_bytes: tl.downloaded_media_for(&entry.id),
                                inline_bytes: (!media.data.is_empty()).then(|| media.data.clone()),
                                inline_is_preview: media.data_is_preview,
                                cache_key: media.cache_key.clone(),
                                preview_cache_key: media.preview_cache_key.clone(),
                                content_hash: media
                                    .downloadable
                                    .as_ref()
                                    .map(|d| d.content_hash().to_vec())
                                    .unwrap_or_default(),
                                preview_content_hash: media
                                    .preview_downloadable
                                    .as_ref()
                                    .map(|d| d.content_hash().to_vec())
                                    .unwrap_or_default(),
                                downloadable: media.downloadable.clone(),
                                preview_downloadable: media.preview_downloadable.clone(),
                            });
                        }

                        media_items.push(MediaItemView {
                            id: entry.id.clone(),
                            chat_jid: entry.chat_jid.clone(),
                            sender_jid: entry.sender_jid.clone(),
                            sender_label,
                            sender_avatar,
                            is_from_me: entry.is_from_me,
                            starred: entry.starred,
                            date: entry.date,
                            timestamp_ms: entry.timestamp_ms,
                            file_size,
                            is_video,
                            duration_secs: media.duration_secs,
                            duration_label: media.duration_secs.map(format_duration),
                            title,
                            caption: media.caption.clone(),
                            file_ext: String::new(),
                            domain: String::new(),
                            thumb,
                            thumb_loading: self.thumb_queued.contains(&entry.id)
                                || self.thumb_in_flight.contains(&entry.id),
                            thumb_upgrading: cached_thumb.is_some()
                                && self.thumb_in_flight.contains(&entry.id),
                            thumb_failed: self.thumb_failed.contains(&entry.id),
                            has_link_preview: false,
                            media: Some(media.clone()),
                        });
                    }
                    MediaTab::Docs => {
                        let Some(media) = &entry.media else {
                            continue;
                        };
                        if media.media_type != MediaType::Document {
                            continue;
                        }
                        let file_size = media
                            .downloadable
                            .as_ref()
                            .map(|d| d.file_length)
                            .filter(|&n| n > 0)
                            .unwrap_or(media.data.len() as u64);
                        let file_ext =
                            extract_extension(media.file_name.as_deref(), Some(&media.mime_type));
                        if self.doc_category != DocCategoryFilter::All
                            && doc_category(&file_ext) != self.doc_category
                        {
                            continue;
                        }
                        let title = media
                            .file_name
                            .clone()
                            .filter(|s| !s.trim().is_empty())
                            .unwrap_or_else(|| "Document".to_string());
                        if !q.is_empty()
                            && !sender_label.to_lowercase().contains(&q)
                            && !title.to_lowercase().contains(&q)
                            && !file_ext.contains(&q)
                        {
                            continue;
                        }
                        doc_items.push(MediaItemView {
                            id: entry.id.clone(),
                            chat_jid: entry.chat_jid.clone(),
                            sender_jid: entry.sender_jid.clone(),
                            sender_label,
                            sender_avatar,
                            is_from_me: entry.is_from_me,
                            starred: entry.starred,
                            date: entry.date,
                            timestamp_ms: entry.timestamp_ms,
                            file_size,
                            is_video: false,
                            duration_secs: None,
                            duration_label: None,
                            title,
                            caption: media.caption.clone(),
                            file_ext,
                            domain: String::new(),
                            thumb: None,
                            thumb_loading: false,
                            thumb_upgrading: false,
                            thumb_failed: false,
                            has_link_preview: false,
                            media: Some(media.clone()),
                        });
                    }
                    MediaTab::Links => {
                        let link_url = entry
                            .link_preview
                            .as_ref()
                            .map(|p| p.url.clone())
                            .or_else(|| entry.links.first().cloned())
                            .or_else(|| extract_url(&entry.content));
                        let Some(url) = link_url else {
                            continue;
                        };
                        let has_preview = entry.link_preview.is_some();
                        if self.only_with_preview && !has_preview {
                            continue;
                        }
                        let domain = extract_domain(&url);
                        let lp_title = entry
                            .link_preview
                            .as_ref()
                            .and_then(|p| p.title.clone())
                            .filter(|s| !s.trim().is_empty());
                        let lp_desc = entry
                            .link_preview
                            .as_ref()
                            .and_then(|p| p.description.clone())
                            .filter(|s| !s.trim().is_empty());
                        let caption = link_message_caption(&entry.content, &url);
                        let msg_snippet = if !caption.is_empty() {
                            caption
                        } else {
                            lp_desc.unwrap_or_default()
                        };
                        if !q.is_empty()
                            && !url.to_lowercase().contains(&q)
                            && !domain.to_lowercase().contains(&q)
                            && !sender_label.to_lowercase().contains(&q)
                            && !lp_title
                                .as_deref()
                                .is_some_and(|t| t.to_lowercase().contains(&q))
                            && !msg_snippet.to_lowercase().contains(&q)
                        {
                            continue;
                        }

                        let lp_key = format!("lp:{}", entry.id);
                        let lp_thumb = self
                            .link_thumbs
                            .get(&lp_key)
                            .map(|img| ImageSource::from(img.clone()));
                        let queued_links = self
                            .thumb_queue
                            .iter()
                            .filter(|j| j.is_link_preview)
                            .count();
                        if lp_thumb.is_none()
                            && !self.thumb_queued.contains(&lp_key)
                            && !self.thumb_in_flight.contains(&lp_key)
                            && !self.thumb_failed.contains(&lp_key)
                            && self.link_thumbs.len() + queued_links + jobs_to_enqueue.len()
                                < MAX_MODAL_LINK_THUMBS
                        {
                            let inline_bytes = entry
                                .link_preview
                                .as_ref()
                                .and_then(|p| p.thumbnail.as_ref())
                                .filter(|b| !b.is_empty())
                                .map(|b| Arc::new(b.clone()))
                                .or_else(|| {
                                    entry
                                        .media
                                        .as_ref()
                                        .filter(|m| !m.data.is_empty())
                                        .map(|m| m.data.clone())
                                });
                            let ram_bytes = tl.downloaded_media_for(&entry.id);
                            let cache_key = entry.media.as_ref().and_then(|m| m.cache_key.clone());
                            let preview_cache_key = entry
                                .media
                                .as_ref()
                                .and_then(|m| m.preview_cache_key.clone());
                            let downloadable =
                                entry.media.as_ref().and_then(|m| m.downloadable.clone());
                            let preview_downloadable = entry
                                .media
                                .as_ref()
                                .and_then(|m| m.preview_downloadable.clone());
                            let has_any_source = inline_bytes.is_some()
                                || ram_bytes.is_some()
                                || cache_key.is_some()
                                || preview_cache_key.is_some()
                                || downloadable.is_some()
                                || preview_downloadable.is_some();
                            if has_any_source {
                                jobs_to_enqueue.push(ThumbJob {
                                    key: lp_key.clone(),
                                    chat_jid: entry.chat_jid.clone(),
                                    is_video: false,
                                    is_link_preview: true,
                                    force_download: false,
                                    ram_bytes,
                                    inline_bytes,
                                    inline_is_preview: false,
                                    cache_key,
                                    preview_cache_key,
                                    content_hash: downloadable
                                        .as_ref()
                                        .map(|d| d.content_hash().to_vec())
                                        .unwrap_or_default(),
                                    preview_content_hash: preview_downloadable
                                        .as_ref()
                                        .map(|d| d.content_hash().to_vec())
                                        .unwrap_or_default(),
                                    downloadable,
                                    preview_downloadable,
                                });
                            }
                        }

                        let thumb_loading = self.thumb_queued.contains(&lp_key)
                            || self.thumb_in_flight.contains(&lp_key);
                        link_items.push(MediaItemView {
                            id: entry.id,
                            chat_jid: entry.chat_jid,
                            sender_jid: entry.sender_jid,
                            sender_label,
                            sender_avatar,
                            is_from_me: entry.is_from_me,
                            starred: entry.starred,
                            date: entry.date,
                            timestamp_ms: entry.timestamp_ms,
                            file_size: 0,
                            is_video: false,
                            duration_secs: None,
                            duration_label: None,
                            title: url,
                            caption: lp_title,
                            file_ext: msg_snippet,
                            domain,
                            thumb: lp_thumb,
                            thumb_loading,
                            thumb_upgrading: false,
                            thumb_failed: false,
                            has_link_preview: has_preview,
                            media: None,
                        });
                    }
                }
            }
        }

        if !jobs_to_enqueue.is_empty() {
            for job in jobs_to_enqueue {
                self.enqueue_thumb(job);
            }
            self.start_thumb_worker(cx);
        }

        sort_items(&mut media_items, self.sort_by);
        sort_items(&mut doc_items, self.sort_by);
        sort_items(&mut link_items, self.sort_by);

        let active_items_for_bulk: Vec<ActionTarget> = match self.active_tab {
            MediaTab::Media => media_items
                .iter()
                .filter(|i| self.selected_ids.contains(&i.id))
                .map(ActionTarget::from)
                .collect(),
            MediaTab::Docs => doc_items
                .iter()
                .filter(|i| self.selected_ids.contains(&i.id))
                .map(ActionTarget::from)
                .collect(),
            MediaTab::Links => link_items
                .iter()
                .filter(|i| self.selected_ids.contains(&i.id))
                .map(ActionTarget::from)
                .collect(),
        };

        let page_loading = self.pages.get(&self.active_tab).is_some_and(|p| p.loading);

        // Build embedded lightbox overlay if active.
        self.lightbox_items.clear();
        let lightbox_overlay = self.lightbox_msg_id.as_ref().and_then(|active_id| {
            let pos = media_items.iter().position(|m| &m.id == active_id)?;
            let active = media_items[pos].clone();
            self.lightbox_items.clone_from(&media_items);
            let filmstrip: Vec<MediaFilmstripItem> = media_items
                .iter()
                .map(|m| MediaFilmstripItem {
                    message_id: m.id.clone(),
                    thumb: m.thumb.clone(),
                    is_video: m.is_video,
                    duration_secs: m.duration_secs,
                    active: m.id == active.id,
                })
                .collect();
            let display_image = if active.is_video {
                self.video_player
                    .current_frame()
                    .map(crate::video::video_image)
                    .or_else(|| active.thumb.clone())
            } else {
                self.lightbox_hd
                    .as_ref()
                    .filter(|(id, _)| id == &active.id)
                    .map(|(_, img)| ImageSource::from(img.clone()))
                    .or_else(|| active.thumb.clone())
            };
            let props = MediaViewerProps {
                view_once: false,
                open_seq: self.lightbox_seq,
                message_id: active.id.clone(),
                sender_name: active.sender_label.clone(),
                sender_phone: None,
                sender_avatar: active.sender_avatar.clone(),
                timestamp_label: format_viewer_timestamp(active.timestamp_ms, today),
                caption: active.caption.clone(),
                is_video: active.is_video,
                is_sticker: false,
                sticker_sound: None,
                sticker_favorite: None,
                sticker_pack_label: None,
                caption_expanded: self.caption_expanded,
                caption_scroll: self.caption_scroll.clone(),
                is_starred: active.starred,
                is_channel: false,
                media_image: display_image,
                video_state: self.video_player.state(),
                video_progress: self.video_player.progress(),
                video_elapsed: self.video_player.current_time(),
                video_duration: self.video_player.duration(),
                video_error: self.video_player.error().map(str::to_string),
                video_muted: self.video_muted,
                video_speed: self.video_player.speed(),
                video_fullscreen: self.video_fullscreen,
                video_pip: self.video_pip,
                album_position: None,
                can_prev: pos > 0,
                can_next: pos + 1 < media_items.len(),
                filmstrip,
            };
            let e_close = this.clone();
            let e_prev = this.clone();
            let e_next = this.clone();
            let e_sel = this.clone();
            let e_play = this.clone();
            let e_mute = this.clone();
            let e_speed = this.clone();
            let e_fs = this.clone();
            let e_pip = this.clone();
            let e_seek = this.clone();
            let e_goto = this.clone();
            let e_reply = this.clone();
            let e_star = this.clone();
            let e_del = this.clone();
            let e_dl = this.clone();
            let e_cap = this.clone();
            let e_cap_col = this.clone();
            let active_goto = (active.chat_jid.clone(), active.id.clone());
            let active_reply = active.clone();
            let active_star = ActionTarget::from(&active);
            let active_del = ActionTarget::from(&active);
            let active_dl = ActionTarget::from(&active);
            let cb = MediaViewerCallbacks {
                on_close: Rc::new(move |_, cx| {
                    e_close.update(cx, |m, cx| m.close_lightbox(cx));
                }),
                on_prev: Rc::new(move |_, cx| {
                    e_prev.update(cx, |m, cx| m.step_gallery(GalleryStep::Previous, cx));
                }),
                on_next: Rc::new(move |_, cx| {
                    e_next.update(cx, |m, cx| m.step_gallery(GalleryStep::Next, cx));
                }),
                on_select: Rc::new(move |id, _, cx| {
                    e_sel.update(cx, |m, cx| {
                        if let Some(target) = m.lightbox_items.iter().find(|i| i.id == id).cloned()
                        {
                            m.open_lightbox(&target, cx);
                        }
                    });
                }),
                on_toggle_play: Rc::new(move |_, cx| {
                    e_play.update(cx, |m, cx| m.toggle_video_playback(cx));
                }),
                on_toggle_mute: Rc::new(move |_, cx| {
                    e_mute.update(cx, |m, cx| m.toggle_video_mute(cx));
                }),
                on_cycle_speed: Rc::new(move |_, cx| {
                    e_speed.update(cx, |m, cx| m.cycle_video_speed(cx));
                }),
                on_toggle_fullscreen: Rc::new(move |_, cx| {
                    e_fs.update(cx, |m, cx| {
                        m.video_fullscreen = !m.video_fullscreen;
                        if m.video_fullscreen {
                            m.video_pip = false;
                        }
                        cx.notify();
                    });
                }),
                on_toggle_pip: Rc::new(move |_, cx| {
                    e_pip.update(cx, |m, cx| {
                        m.video_pip = !m.video_pip;
                        if m.video_pip {
                            m.video_fullscreen = false;
                        }
                        cx.notify();
                    });
                }),
                on_seek: Rc::new(move |frac, _, cx| {
                    e_seek.update(cx, |m, cx| m.seek_video(frac, cx));
                }),
                on_go_to_message: Some(Rc::new(move |_, cx| {
                    e_goto.update(cx, |m, cx| {
                        m.go_to_message(active_goto.0.clone(), active_goto.1.clone(), cx);
                    });
                })),
                on_reply: Rc::new(move |_, cx| {
                    e_reply.update(cx, |m, cx| m.reply_to_item(&active_reply, false, cx));
                }),
                on_toggle_star: Rc::new(move |_, cx| {
                    e_star.update(cx, |m, cx| {
                        m.toggle_star_targets(vec![active_star.clone()], cx);
                    });
                }),
                on_toggle_sticker_favorite: Rc::new(|_, _| {}),
                on_pin: Rc::new(|_, _| {}),
                on_react: Rc::new(|_, _| {}),
                on_delete: Rc::new(move |_, cx| {
                    e_del.update(cx, |m, cx| {
                        m.delete_targets = Some(vec![active_del.clone()]);
                        cx.notify();
                    });
                }),
                on_download: Rc::new(move |_, cx| {
                    e_dl.update(cx, |m, cx| {
                        m.save_targets(vec![active_dl.clone()], cx);
                    });
                }),
                on_toggle_caption: Rc::new(move |_, cx| {
                    e_cap.update(cx, |m, cx| {
                        m.caption_expanded = !m.caption_expanded;
                        cx.notify();
                    });
                }),
                on_collapse_caption: Rc::new(move |_, cx| {
                    e_cap_col.update(cx, |m, cx| {
                        m.caption_expanded = false;
                        cx.notify();
                    });
                }),
            };
            Some(render_media_viewer(props, cb, window, cx))
        });

        let row_menu_overlay = self
            .row_menu
            .as_ref()
            .map(|m| self.render_row_menu(m, window.viewport_size(), cx));
        let forward_overlay = self
            .forward_targets
            .is_some()
            .then(|| self.render_forward_picker(window.viewport_size(), cx));
        let delete_overlay = self
            .delete_targets
            .as_ref()
            .map(|t| self.render_delete_dialog(t, window.viewport_size(), cx));

        let theme = cx.theme();
        let tile_h = Pixels::from(
            ((modal_w - f32::from(metrics.space_xl()) * 2.0 - f32::from(metrics.space_xs()) * 4.0)
                / 5.0)
                .clamp(
                    f32::from(metrics.thumb_lg()),
                    f32::from(metrics.thumb_lg()) * 2.0,
                ),
        );

        let body: gpui::AnyElement = match self.active_tab {
            MediaTab::Media => {
                if media_items.is_empty() && !page_loading {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoMediaYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    let select_mode = self.select_mode;
                    let selected_ids = &self.selected_ids;
                    match self.sort_by {
                        SortOrder::Largest => div()
                            .w_full()
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xs())
                            .children(render_media_rows(
                                media_items,
                                tile_h,
                                select_mode,
                                selected_ids,
                                &this,
                                cx,
                            ))
                            .when(page_loading, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .py(metrics.space_lg())
                                        .flex()
                                        .justify_center()
                                        .child(Spinner::new("mm-page-spinner")),
                                )
                            })
                            .into_any_element(),
                        SortOrder::Newest | SortOrder::Oldest => {
                            let mut grouped: BTreeMap<TimeBucket, Vec<MediaItemView>> =
                                BTreeMap::new();
                            for item in media_items {
                                grouped
                                    .entry(time_bucket(item.date, today))
                                    .or_default()
                                    .push(item);
                            }
                            let groups: Vec<(TimeBucket, Vec<MediaItemView>)> =
                                if self.sort_by == SortOrder::Newest {
                                    grouped.into_iter().rev().collect()
                                } else {
                                    grouped.into_iter().collect()
                                };
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xl())
                                .children(groups.into_iter().map(|(bucket, items)| {
                                    let dates: Vec<NaiveDate> =
                                        items.iter().map(|i| i.date).collect();
                                    let (heading, subtitle) = bucket_labels(bucket, &dates, today);
                                    div()
                                        .w_full()
                                        .flex()
                                        .flex_col()
                                        .gap(metrics.space_sm())
                                        .child(bucket_header(heading, subtitle, cx))
                                        .children(render_media_rows(
                                            items,
                                            tile_h,
                                            select_mode,
                                            selected_ids,
                                            &this,
                                            cx,
                                        ))
                                }))
                                .when(page_loading, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .py(metrics.space_lg())
                                            .flex()
                                            .justify_center()
                                            .child(Spinner::new("mm-page-spinner")),
                                    )
                                })
                                .into_any_element()
                        }
                    }
                }
            }
            MediaTab::Docs => {
                if doc_items.is_empty() && !page_loading {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoDocsYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    let mut grouped: BTreeMap<TimeBucket, Vec<MediaItemView>> = BTreeMap::new();
                    for item in doc_items {
                        grouped
                            .entry(time_bucket(item.date, today))
                            .or_default()
                            .push(item);
                    }
                    let groups: Vec<(TimeBucket, Vec<MediaItemView>)> =
                        if self.sort_by == SortOrder::Oldest {
                            grouped.into_iter().collect()
                        } else {
                            grouped.into_iter().rev().collect()
                        };
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .children(groups.into_iter().map(|(bucket, items)| {
                            let dates: Vec<NaiveDate> = items.iter().map(|i| i.date).collect();
                            let (heading, subtitle) = bucket_labels(bucket, &dates, today);
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .child(bucket_header(heading, subtitle, cx))
                                .children(items.into_iter().map(|item| {
                                    let sel = self.selected_ids.contains(&item.id);
                                    render_doc_row(item, today, self.select_mode, sel, &this, cx)
                                }))
                        }))
                        .when(page_loading, |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .py(metrics.space_lg())
                                    .flex()
                                    .justify_center()
                                    .child(Spinner::new("mm-page-spinner")),
                            )
                        })
                        .into_any_element()
                }
            }
            MediaTab::Links => {
                if link_items.is_empty() && !page_loading {
                    div()
                        .size_full()
                        .py(metrics.space_xxxl())
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Text::new(crate::tr!(NoLinksYet))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Muted),
                        )
                        .into_any_element()
                } else {
                    let mut grouped: BTreeMap<TimeBucket, Vec<MediaItemView>> = BTreeMap::new();
                    for item in link_items {
                        grouped
                            .entry(time_bucket(item.date, today))
                            .or_default()
                            .push(item);
                    }
                    let groups: Vec<(TimeBucket, Vec<MediaItemView>)> =
                        if self.sort_by == SortOrder::Oldest {
                            grouped.into_iter().collect()
                        } else {
                            grouped.into_iter().rev().collect()
                        };
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .children(groups.into_iter().map(|(bucket, items)| {
                            let dates: Vec<NaiveDate> = items.iter().map(|i| i.date).collect();
                            let (heading, subtitle) = bucket_labels(bucket, &dates, today);
                            div()
                                .w_full()
                                .flex()
                                .flex_col()
                                .child(bucket_header(heading, subtitle, cx))
                                .children(items.into_iter().map(|item| {
                                    let sel = self.selected_ids.contains(&item.id);
                                    render_link_row(item, today, self.select_mode, sel, &this, cx)
                                }))
                        }))
                        .when(page_loading, |el| {
                            el.child(
                                div()
                                    .w_full()
                                    .py(metrics.space_lg())
                                    .flex()
                                    .justify_center()
                                    .child(Spinner::new("mm-page-spinner")),
                            )
                        })
                        .into_any_element()
                }
            }
        };

        let e_t1 = this.clone();
        let e_t2 = this.clone();
        let e_t3 = this.clone();
        let e_s = this.clone();
        let e_f = this.clone();
        let e_sel = this.clone();
        let has_active_filter = self.sent_by != SentByFilter::All
            || self.sort_by != SortOrder::Newest
            || self.only_starred
            || self.media_kind != MediaKindFilter::All
            || self.doc_category != DocCategoryFilter::All
            || self.only_with_preview;

        div()
            .absolute()
            .inset_0()
            .size_full()
            .child(
                deferred(
                    anchored()
                        .position(point(Pixels::ZERO, Pixels::ZERO))
                        .child(
                            div()
                                .id("media-modal-backdrop")
                                .w(Pixels::from(vw))
                                .h(Pixels::from(vh))
                                .bg(theme.scrim)
                                .occlude()
                                .flex()
                                .items_center()
                                .justify_center()
                                .p(metrics.space_xl())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    stores::nav(cx).update(cx, |n, cx| n.close_media_modal(cx));
                                })
                                .child(
                                    div()
                                        .id("media-modal-panel")
                                        .relative()
                                        .w(Pixels::from(modal_w))
                                        .h(Pixels::from(modal_h))
                                        .rounded(metrics.radius_xl())
                                        .bg(theme.elevated)
                                        .border_1()
                                        .border_color(theme.border)
                                        .overflow_hidden()
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .flex()
                                        .flex_col()
                                        .min_h(Pixels::ZERO)
                                        .child(
                                            div()
                                                .w_full()
                                                .h(metrics.header_height())
                                                .px(metrics.space_xl())
                                                .flex()
                                                .items_center()
                                                .justify_between()
                                                .gap(metrics.space_lg())
                                                .child(
                                                    div()
                                                        .flex()
                                                        .flex_col()
                                                        .justify_center()
                                                        .child(Heading::subtitle(crate::tr!(Media)))
                                                        .child(
                                                            Text::new(self.active_tab.subtitle())
                                                                .scale(TextScale::Meta)
                                                                .relevancy(Relevancy::Muted),
                                                        ),
                                                )
                                                .child(
                                                    div()
                                                        .h_full()
                                                        .flex()
                                                        .items_center()
                                                        .child(tab_button(
                                                            "media-tab-media",
                                                            crate::tr!(TabMedia),
                                                            self.active_tab == MediaTab::Media,
                                                            cx,
                                                            move |_, cx| {
                                                                e_t1.update(cx, |m, cx| {
                                                                    m.set_tab(MediaTab::Media, cx)
                                                                });
                                                            },
                                                        ))
                                                        .child(tab_button(
                                                            "media-tab-docs",
                                                            crate::tr!(TabDocs),
                                                            self.active_tab == MediaTab::Docs,
                                                            cx,
                                                            move |_, cx| {
                                                                e_t2.update(cx, |m, cx| {
                                                                    m.set_tab(MediaTab::Docs, cx)
                                                                });
                                                            },
                                                        ))
                                                        .child(tab_button(
                                                            "media-tab-links",
                                                            crate::tr!(TabLinks),
                                                            self.active_tab == MediaTab::Links,
                                                            cx,
                                                            move |_, cx| {
                                                                e_t3.update(cx, |m, cx| {
                                                                    m.set_tab(MediaTab::Links, cx)
                                                                });
                                                            },
                                                        )),
                                                )
                                                .child(
                                                    div()
                                                        .flex()
                                                        .items_center()
                                                        .gap(metrics.space_xs())
                                                        .child(
                                                            IconButton::new(
                                                                "media-search-btn",
                                                                IconName::Search,
                                                            )
                                                            .circular()
                                                            .active(self.search_open)
                                                            .on_click(move |_, cx| {
                                                                e_s.update(cx, |m, cx| {
                                                                    m.search_open = !m.search_open;
                                                                    cx.notify();
                                                                });
                                                            }),
                                                        )
                                                        .child(
                                                            IconButton::new(
                                                                "media-filter-btn",
                                                                IconName::FilterLines,
                                                            )
                                                            .circular()
                                                            .active(
                                                                self.filter_menu_open
                                                                    || has_active_filter,
                                                            )
                                                            .on_click(move |_, cx| {
                                                                e_f.update(cx, |m, cx| {
                                                                    m.filter_menu_open =
                                                                        !m.filter_menu_open;
                                                                    cx.notify();
                                                                });
                                                            }),
                                                        )
                                                        .child(
                                                            IconButton::new(
                                                                "media-select-btn",
                                                                IconName::CheckSquare,
                                                            )
                                                            .circular()
                                                            .active(self.select_mode)
                                                            .on_click(move |_, cx| {
                                                                e_sel.update(cx, |m, cx| {
                                                                    m.select_mode = !m.select_mode;
                                                                    if !m.select_mode {
                                                                        m.selected_ids.clear();
                                                                    }
                                                                    cx.notify();
                                                                });
                                                            }),
                                                        )
                                                        .child(
                                                            IconButton::new(
                                                                "media-close-btn",
                                                                IconName::X,
                                                            )
                                                            .circular()
                                                            .on_click(|_, cx| {
                                                                stores::nav(cx)
                                                                    .update(cx, |n, cx| {
                                                                        n.close_media_modal(cx)
                                                                    });
                                                            }),
                                                        ),
                                                ),
                                        )
                                        .child(Divider::new())
                                        .when(self.filter_menu_open, |el| {
                                            let tf = this.clone();
                                            let e_all = tf.clone();
                                            let e_you = tf.clone();
                                            let e_oth = tf.clone();
                                            let e_new = tf.clone();
                                            let e_old = tf.clone();
                                            let e_big = tf.clone();
                                            let e_star = tf.clone();
                                            let e_mk_all = tf.clone();
                                            let e_mk_ph = tf.clone();
                                            let e_mk_vid = tf.clone();
                                            let e_dc_all = tf.clone();
                                            let e_dc_pdf = tf.clone();
                                            let e_dc_code = tf.clone();
                                            let e_dc_arc = tf.clone();
                                            let e_dc_off = tf.clone();
                                            let e_dc_oth = tf.clone();
                                            let e_lp = tf;

                                            el.child(
                                        div()
                                            .px(metrics.space_xl())
                                            .py(metrics.space_sm())
                                            .bg(theme.surface)
                                            .border_b_1()
                                            .border_color(theme.border_subtle)
                                            .flex()
                                            .flex_col()
                                            .gap(metrics.space_sm())
                                            .child(
                                                div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(metrics.space_md())
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(metrics.space_xs())
                                                            .child(
                                                                div()
                                                                    .text_size(metrics.text_micro())
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child("Sent by:"),
                                                            )
                                                            .child(filter_pill(
                                                                "mf-all",
                                                                "All",
                                                                self.sent_by == SentByFilter::All,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_all.update(cx, |m, cx| {
                                                                        m.sent_by =
                                                                            SentByFilter::All;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            ))
                                                            .child(filter_pill(
                                                                "mf-you",
                                                                "You",
                                                                self.sent_by == SentByFilter::You,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_you.update(cx, |m, cx| {
                                                                        m.sent_by =
                                                                            SentByFilter::You;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            ))
                                                            .child(filter_pill(
                                                                "mf-others",
                                                                "Others",
                                                                self.sent_by
                                                                    == SentByFilter::Others,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_oth.update(cx, |m, cx| {
                                                                        m.sent_by =
                                                                            SentByFilter::Others;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            ))
                                                            .child(filter_pill(
                                                                "mf-starred",
                                                                "Starred",
                                                                self.only_starred,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_star.update(cx, |m, cx| {
                                                                        m.only_starred =
                                                                            !m.only_starred;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(metrics.space_xs())
                                                            .child(
                                                                div()
                                                                    .text_size(metrics.text_micro())
                                                                    .text_color(
                                                                        theme.muted_foreground,
                                                                    )
                                                                    .child("Sort by:"),
                                                            )
                                                            .child(filter_pill(
                                                                "ms-newest",
                                                                "Newest",
                                                                self.sort_by == SortOrder::Newest,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_new.update(cx, |m, cx| {
                                                                        m.sort_by =
                                                                            SortOrder::Newest;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            ))
                                                            .child(filter_pill(
                                                                "ms-oldest",
                                                                "Oldest",
                                                                self.sort_by == SortOrder::Oldest,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_old.update(cx, |m, cx| {
                                                                        m.sort_by =
                                                                            SortOrder::Oldest;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            ))
                                                            .child(filter_pill(
                                                                "ms-largest",
                                                                "Largest",
                                                                self.sort_by == SortOrder::Largest,
                                                                cx,
                                                                move |_, cx| {
                                                                    e_big.update(cx, |m, cx| {
                                                                        m.sort_by =
                                                                            SortOrder::Largest;
                                                                        cx.notify();
                                                                    });
                                                                },
                                                            )),
                                                    ),
                                            )
                                            .child(match self.active_tab {
                                                MediaTab::Media => div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_xs())
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_micro())
                                                            .text_color(theme.muted_foreground)
                                                            .child("Type:"),
                                                    )
                                                    .child(filter_pill(
                                                        "mmk-all",
                                                        "All",
                                                        self.media_kind == MediaKindFilter::All,
                                                        cx,
                                                        move |_, cx| {
                                                            e_mk_all.update(cx, |m, cx| {
                                                                m.media_kind = MediaKindFilter::All;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mmk-photos",
                                                        "Photos",
                                                        self.media_kind == MediaKindFilter::Photos,
                                                        cx,
                                                        move |_, cx| {
                                                            e_mk_ph.update(cx, |m, cx| {
                                                                m.media_kind =
                                                                    MediaKindFilter::Photos;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mmk-videos",
                                                        "Videos",
                                                        self.media_kind == MediaKindFilter::Videos,
                                                        cx,
                                                        move |_, cx| {
                                                            e_mk_vid.update(cx, |m, cx| {
                                                                m.media_kind =
                                                                    MediaKindFilter::Videos;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .into_any_element(),
                                                MediaTab::Docs => div()
                                                    .flex()
                                                    .flex_wrap()
                                                    .items_center()
                                                    .gap(metrics.space_xs())
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_micro())
                                                            .text_color(theme.muted_foreground)
                                                            .child("Category:"),
                                                    )
                                                    .child(filter_pill(
                                                        "mdc-all",
                                                        "All",
                                                        self.doc_category == DocCategoryFilter::All,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_all.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::All;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mdc-pdf",
                                                        "PDF",
                                                        self.doc_category == DocCategoryFilter::Pdf,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_pdf.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::Pdf;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mdc-code",
                                                        "Code",
                                                        self.doc_category
                                                            == DocCategoryFilter::Code,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_code.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::Code;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mdc-archives",
                                                        "Archives",
                                                        self.doc_category
                                                            == DocCategoryFilter::Archives,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_arc.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::Archives;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mdc-office",
                                                        "Office",
                                                        self.doc_category
                                                            == DocCategoryFilter::Office,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_off.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::Office;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .child(filter_pill(
                                                        "mdc-other",
                                                        "Other",
                                                        self.doc_category
                                                            == DocCategoryFilter::Other,
                                                        cx,
                                                        move |_, cx| {
                                                            e_dc_oth.update(cx, |m, cx| {
                                                                m.doc_category =
                                                                    DocCategoryFilter::Other;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .into_any_element(),
                                                MediaTab::Links => div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_xs())
                                                    .child(filter_pill(
                                                        "mlp-preview",
                                                        "With preview",
                                                        self.only_with_preview,
                                                        cx,
                                                        move |_, cx| {
                                                            e_lp.update(cx, |m, cx| {
                                                                m.only_with_preview =
                                                                    !m.only_with_preview;
                                                                cx.notify();
                                                            });
                                                        },
                                                    ))
                                                    .into_any_element(),
                                            }),
                                    )
                                        })
                                        .when(self.search_open, |el| {
                                            el.child(
                                                div()
                                                    .px(metrics.space_xl())
                                                    .py(metrics.space_sm())
                                                    .child(
                                                        TextInput::new(
                                                            "media-search-input",
                                                            self.search_input.clone(),
                                                        )
                                                        .pill()
                                                        .leading_icon(IconName::Search),
                                                    ),
                                            )
                                        })
                                        .when(self.active_tab == MediaTab::Docs, |el| {
                                            el.child(render_table_header("Doc", "Caption", cx))
                                        })
                                        .when(self.active_tab == MediaTab::Links, |el| {
                                            el.child(render_table_header("Link", "Message", cx))
                                        })
                                        .child(
                                            div()
                                                .relative()
                                                .flex_1()
                                                .min_h(Pixels::ZERO)
                                                .w_full()
                                                .child(
                                                    div()
                                                        .id("media-modal-scroll")
                                                        .size_full()
                                                        .overflow_y_scroll()
                                                        .track_scroll(&self.scroll)
                                                        .px(metrics.space_xl())
                                                        .py(metrics.space_md())
                                                        .child(body),
                                                )
                                                .child(CustomScrollbar::vertical(
                                                    "media-modal-scrollbar",
                                                    self.scroll.clone(),
                                                )),
                                        )
                                        .when_some(self.toast.clone(), |el, msg| {
                                            el.child(
                                                div()
                                                    .absolute()
                                                    .bottom(metrics.space_xl())
                                                    .right(metrics.space_xl())
                                                    .px(metrics.space_lg())
                                                    .py(metrics.space_sm())
                                                    .rounded_full()
                                                    .bg(theme.scrim)
                                                    .text_size(metrics.text_small())
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.on_scrim)
                                                    .child(msg),
                                            )
                                        })
                                        .when(self.select_mode, |el| {
                                            let count = active_items_for_bulk.len();
                                            let t_del = active_items_for_bulk.clone();
                                            let t_star = active_items_for_bulk.clone();
                                            let t_dl = active_items_for_bulk.clone();
                                            let t_fwd = active_items_for_bulk;
                                            let e_del = this.clone();
                                            let e_star = this.clone();
                                            let e_dl = this.clone();
                                            let e_fwd = this.clone();
                                            el.child(
                                                div()
                                                    .w_full()
                                                    .h(metrics.header_height())
                                                    .flex_shrink_0()
                                                    .px(metrics.space_xl())
                                                    .bg(theme.surface)
                                                    .border_t_1()
                                                    .border_color(theme.border_subtle)
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .child(
                                                        IconButton::new(
                                                            "mm-sel-trash",
                                                            IconName::Trash,
                                                        )
                                                        .circular()
                                                        .disabled(count == 0)
                                                        .on_click(move |_, cx| {
                                                            e_del.update(cx, |m, cx| {
                                                                m.delete_targets =
                                                                    Some(t_del.clone());
                                                                cx.notify();
                                                            });
                                                        }),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_body())
                                                            .font_weight(FontWeight::MEDIUM)
                                                            .text_color(theme.muted_foreground)
                                                            .child(format!("{count} selected")),
                                                    )
                                                    .child(
                                                        div()
                                                            .flex()
                                                            .items_center()
                                                            .gap(metrics.space_xs())
                                                            .child(
                                                                IconButton::new(
                                                                    "mm-sel-star",
                                                                    IconName::Star,
                                                                )
                                                                .circular()
                                                                .disabled(count == 0)
                                                                .on_click(move |_, cx| {
                                                                    e_star.update(cx, |m, cx| {
                                                                        m.toggle_star_targets(
                                                                            t_star.clone(),
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                            )
                                                            .child(
                                                                IconButton::new(
                                                                    "mm-sel-dl",
                                                                    IconName::Download,
                                                                )
                                                                .circular()
                                                                .disabled(
                                                                    count == 0
                                                                        || self.active_tab
                                                                            == MediaTab::Links,
                                                                )
                                                                .on_click(move |_, cx| {
                                                                    e_dl.update(cx, |m, cx| {
                                                                        m.save_targets(
                                                                            t_dl.clone(),
                                                                            cx,
                                                                        );
                                                                    });
                                                                }),
                                                            )
                                                            .child(
                                                                IconButton::new(
                                                                    "mm-sel-fwd",
                                                                    IconName::Forward,
                                                                )
                                                                .circular()
                                                                .disabled(count == 0)
                                                                .on_click(move |_, cx| {
                                                                    e_fwd.update(cx, |m, cx| {
                                                                        m.forward_targets =
                                                                            Some(t_fwd.clone());
                                                                        m.forward_selected_chats
                                                                            .clear();
                                                                        cx.notify();
                                                                    });
                                                                }),
                                                            ),
                                                    ),
                                            )
                                        }),
                                ),
                        ),
                )
                .with_priority(30),
            )
            .when_some(lightbox_overlay, |el, ov| el.child(ov))
            .when_some(row_menu_overlay, |el, ov| el.child(ov))
            .when_some(forward_overlay, |el, ov| el.child(ov))
            .when_some(delete_overlay, |el, ov| el.child(ov))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_png_bytes() -> Vec<u8> {
        let img = image::RgbaImage::from_pixel(4, 4, image::Rgba([20, 140, 220, 255]));
        let mut bytes = Vec::new();
        image::DynamicImage::ImageRgba8(img)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("encode test png");
        bytes
    }

    fn sample_item(id: &str, timestamp_ms: i64, file_size: u64) -> MediaItemView {
        MediaItemView {
            id: id.to_string(),
            chat_jid: "peer@s.whatsapp.net".to_string(),
            sender_jid: Some("peer@s.whatsapp.net".to_string()),
            sender_label: "Peer".to_string(),
            sender_avatar: None,
            is_from_me: false,
            starred: false,
            date: NaiveDate::from_ymd_opt(2026, 1, 1).unwrap(),
            timestamp_ms,
            file_size,
            is_video: false,
            duration_secs: None,
            duration_label: None,
            title: id.to_string(),
            caption: None,
            file_ext: String::new(),
            domain: String::new(),
            thumb: None,
            thumb_loading: false,
            thumb_upgrading: false,
            thumb_failed: false,
            has_link_preview: false,
            media: None,
        }
    }

    #[gpui::test]
    fn media_hub_keys_follow_the_filtered_order_and_yield_to_other_dialogs(
        cx: &mut gpui::TestAppContext,
    ) {
        let modal = cx.update(|cx| {
            stores::init(cx);
            cx.new(MediaModal::new)
        });
        modal.update(cx, |m, cx| {
            let first = sample_item("a", 101, 500);
            m.open_lightbox(&first, cx);
            m.lightbox_items = vec![first, sample_item("c", 100, 100)];
            assert!(m.step_gallery(GalleryStep::Next, cx));
            assert_eq!(m.lightbox_msg_id.as_deref(), Some("c"));
            m.forward_targets = Some(vec![]);
            assert!(!m.step_gallery(GalleryStep::Previous, cx));
            m.forward_targets = None;
            assert!(m.step_gallery(GalleryStep::Previous, cx));
            assert_eq!(m.lightbox_msg_id.as_deref(), Some("a"));
            m.close_lightbox(cx);
            assert!(m.lightbox_items.is_empty());
            assert!(!m.step_gallery(GalleryStep::Next, cx));
        });
    }

    #[test]
    fn standard_chat_jid_excludes_status_channels_and_broadcasts() {
        assert!(is_standard_chat_jid("12345@s.whatsapp.net"));
        assert!(is_standard_chat_jid("12345@lid"));
        assert!(is_standard_chat_jid("120363000000@g.us"));
        assert!(!is_standard_chat_jid("status@broadcast"));
        assert!(!is_standard_chat_jid("120363000000@newsletter"));
        assert!(!is_standard_chat_jid("1700000000@broadcast"));
    }

    #[test]
    fn time_bucket_classifies_today_yesterday_last_week_and_older() {
        let today = NaiveDate::from_ymd_opt(2026, 12, 30).unwrap();
        assert_eq!(time_bucket(today, today), TimeBucket::Today);
        assert_eq!(
            time_bucket(NaiveDate::from_ymd_opt(2026, 12, 29).unwrap(), today),
            TimeBucket::Yesterday
        );
        assert_eq!(
            time_bucket(NaiveDate::from_ymd_opt(2026, 12, 23).unwrap(), today),
            TimeBucket::LastWeek
        );
        assert_eq!(
            time_bucket(NaiveDate::from_ymd_opt(2026, 11, 15).unwrap(), today),
            TimeBucket::MonthYear(2026, 11)
        );
    }

    #[test]
    fn extract_domain_strips_scheme_www_and_path() {
        assert_eq!(
            extract_domain("https://www.github.com/oxidezap/client/pull/377"),
            "github.com"
        );
        assert_eq!(extract_domain("http://x.com/user?a=1#b"), "x.com");
    }

    #[test]
    fn link_message_caption_hides_bare_urls_and_keeps_commentary() {
        assert_eq!(
            link_message_caption(
                "https://github.com/oxidezap/client/pull/377",
                "https://github.com"
            ),
            ""
        );
        assert_eq!(
            link_message_caption(
                "  https://github.com/oxidezap/client/pull/377  ",
                "https://github.com/oxidezap/client/pull/377"
            ),
            ""
        );
        assert_eq!(
            link_message_caption(
                "  https://mr-boxington.jdx.dev/ or kache are mandatory  ",
                "https://mr-boxington.jdx.dev/"
            ),
            "https://mr-boxington.jdx.dev/ or kache are mandatory"
        );
    }

    #[test]
    fn format_file_size_uses_human_units() {
        assert_eq!(crate::utils::format_file_size(0), "0 B");
        assert_eq!(crate::utils::format_file_size(512), "512 B");
        assert_eq!(crate::utils::format_file_size(3_072), "3 KB");
        assert_eq!(crate::utils::format_file_size(2 * 1024 * 1024), "2.0 MB");
        assert_eq!(crate::utils::format_file_size(15 * 1024 * 1024), "15 MB");
        assert_eq!(
            crate::utils::format_file_size(3 * 1024 * 1024 * 1024 / 2),
            "1.50 GB"
        );
    }

    #[test]
    fn doc_categories_match_extensions() {
        assert_eq!(doc_category("pdf"), DocCategoryFilter::Pdf);
        assert_eq!(doc_category("js"), DocCategoryFilter::Code);
        assert_eq!(doc_category("tar"), DocCategoryFilter::Archives);
        assert_eq!(doc_category("xlsx"), DocCategoryFilter::Office);
        assert_eq!(doc_category("bin"), DocCategoryFilter::Other);
    }

    #[test]
    fn sort_items_respects_newest_oldest_and_largest() {
        let base = vec![
            sample_item("a", 100, 500),
            sample_item("b", 300, 100),
            sample_item("c", 200, 900),
        ];

        let mut newest = base.clone();
        sort_items(&mut newest, SortOrder::Newest);
        assert_eq!(
            newest.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["b", "c", "a"]
        );

        let mut oldest = base.clone();
        sort_items(&mut oldest, SortOrder::Oldest);
        assert_eq!(
            oldest.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["a", "c", "b"]
        );

        let mut largest = base;
        sort_items(&mut largest, SortOrder::Largest);
        assert_eq!(
            largest.iter().map(|i| i.id.as_str()).collect::<Vec<_>>(),
            vec!["c", "a", "b"]
        );
    }

    #[gpui::test]
    fn local_image_decodes_into_modal_thumbs_and_resets_on_close(cx: &mut gpui::TestAppContext) {
        let bytes = Arc::new(test_png_bytes());
        let modal = cx.update(|cx| {
            stores::init(cx);
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.apply_media_downloaded("img-1".to_string(), bytes.clone(), cx);
            });
            cx.new(MediaModal::new)
        });

        cx.update(|cx| {
            let job = ThumbJob {
                key: "img-1".to_string(),
                chat_jid: "peer@s.whatsapp.net".to_string(),
                is_video: false,
                is_link_preview: false,
                force_download: false,
                ram_bytes: stores::timeline(cx).read(cx).downloaded_media_for("img-1"),
                inline_bytes: None,
                inline_is_preview: false,
                cache_key: None,
                preview_cache_key: None,
                content_hash: Vec::new(),
                preview_content_hash: Vec::new(),
                downloadable: None,
                preview_downloadable: None,
            };
            modal.update(cx, |m, cx| {
                m.was_open = true;
                m.enqueue_thumb(job);
                m.start_thumb_worker(cx);
            });
        });

        cx.run_until_parked();

        cx.update(|cx| {
            let has_thumb = modal.read(cx).thumbs.contains_key("img-1");
            assert!(has_thumb, "expected decoded local thumbnail in modal cache");
            modal.update(cx, |m, cx| m.reset_modal_session(cx));
            assert!(modal.read(cx).thumbs.is_empty());
            assert!(modal.read(cx).thumb_queue.is_empty());
            assert!(!modal.read(cx).was_open);
        });
    }

    #[gpui::test]
    fn link_preview_thumb_decodes_even_when_media_thumbs_full(cx: &mut gpui::TestAppContext) {
        let bytes = Arc::new(test_png_bytes());
        let decoded = crate::utils::media_modal_thumb(&bytes).expect("valid test png");
        let modal = cx.update(|cx| {
            stores::init(cx);
            cx.new(MediaModal::new)
        });

        cx.update(|cx| {
            modal.update(cx, |m, cx| {
                m.was_open = true;
                for i in 0..MAX_MODAL_THUMBS {
                    m.store_thumb(format!("img-{i}"), decoded.clone(), true);
                }
                assert_eq!(m.thumbs.len(), MAX_MODAL_THUMBS);
                m.enqueue_thumb(ThumbJob {
                    key: "lp:link-1".to_string(),
                    chat_jid: "peer@s.whatsapp.net".to_string(),
                    is_video: false,
                    is_link_preview: true,
                    force_download: false,
                    ram_bytes: None,
                    inline_bytes: Some(bytes.clone()),
                    inline_is_preview: false,
                    cache_key: None,
                    preview_cache_key: None,
                    content_hash: Vec::new(),
                    preview_content_hash: Vec::new(),
                    downloadable: None,
                    preview_downloadable: None,
                });
                m.start_thumb_worker(cx);
            });
        });

        cx.run_until_parked();

        cx.update(|cx| {
            assert!(
                modal.read(cx).link_thumbs.contains_key("lp:link-1"),
                "link preview thumb should decode independently of full media thumb cache"
            );
            modal.update(cx, |m, cx| m.reset_modal_session(cx));
            assert!(modal.read(cx).link_thumbs.is_empty());
        });
    }
}
