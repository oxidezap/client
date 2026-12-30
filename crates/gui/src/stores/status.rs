//! Headless Status feed, privacy, mute, viewer, and composer state store.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use gpui::Context;
use oxidezap_core::{
    Chat, ChatMessage, MediaType, OutgoingMedia, STATUS_BROADCAST_JID, StatusFeed,
};
use oxidezap_ipc::{PageCursor, StatusPrivacyDto};

use super::chats::ChatsStore;

/// Default auto-play duration for text and static image status slides.
pub const DEFAULT_STATUS_DURATION_MS: u64 = 5_000;

/// Sub-page displayed inside the Status left column.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusSubPage {
    #[default]
    Main,
    Privacy,
}

/// Audience privacy option on the Status Privacy sub-page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusPrivacyOption {
    #[default]
    MyContacts,
    MyContactsExcept,
    OnlyShareWith,
    CloseFriends,
}

impl StatusPrivacyOption {
    /// Map to the wire-protocol mode string expected by `set_status_privacy`.
    pub fn daemon_mode(self) -> &'static str {
        match self {
            Self::MyContacts => "contacts",
            Self::MyContactsExcept => "blacklist",
            Self::OnlyShareWith => "allowlist",
            Self::CloseFriends => "close_friends",
        }
    }

    /// Parse a daemon `StatusPrivacyDto.mode` string.
    pub fn from_daemon_mode(mode: &str) -> Option<Self> {
        match mode {
            "blacklist" => Some(Self::MyContactsExcept),
            "allowlist" => Some(Self::OnlyShareWith),
            "close_friends" => Some(Self::CloseFriends),
            "contacts" => Some(Self::MyContacts),
            _ => None,
        }
    }
}

/// Filter preset inside the Photo & Video Status Composer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum StatusMediaFilter {
    #[default]
    None,
    Pop,
    Bw,
    Cool,
    Chrome,
    Film,
}

impl StatusMediaFilter {
    pub const ALL: [Self; 6] = [
        Self::None,
        Self::Pop,
        Self::Bw,
        Self::Cool,
        Self::Chrome,
        Self::Film,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::None => crate::tr!(StatusFilterNone),
            Self::Pop => crate::tr!(StatusFilterPop),
            Self::Bw => crate::tr!(StatusFilterBw),
            Self::Cool => crate::tr!(StatusFilterCool),
            Self::Chrome => crate::tr!(StatusFilterChrome),
            Self::Film => crate::tr!(StatusFilterFilm),
        }
    }
}

/// Active editing tool inside the Photo & Video Status Composer toolbar.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusMediaTool {
    Crop,
    Filters,
    Draw,
    Text,
    Shapes,
    Blur,
    Emoji,
    Sticker,
}

/// A picked photo or video queued inside the Status Media Composer.
#[derive(Clone, Debug)]
pub struct PickedStatusMedia {
    pub file_name: String,
    pub mime_type: String,
    pub kind: OutgoingMedia,
    pub bytes: Arc<Vec<u8>>,
    pub filter: StatusMediaFilter,
    pub rotation_quarters: u8,
    pub text_overlay: String,
    pub hd: bool,
}

impl PickedStatusMedia {
    /// Short pixel dimension hint if this is a decodable image.
    pub fn image_dimensions(&self) -> Option<(u32, u32)> {
        if self.kind != OutgoingMedia::Image {
            return None;
        }
        image::load_from_memory(&self.bytes)
            .ok()
            .map(|img| (img.width(), img.height()))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PostTarget {
    Personal,
    Channel(String),
}

impl PostTarget {
    pub fn resolve(
        for_channel: bool,
        selected: Option<&str>,
        admin_channels: &[Arc<Chat>],
    ) -> Option<Self> {
        match (for_channel, selected) {
            (false, None) => Some(Self::Personal),
            (true, Some(jid)) if admin_channels.iter().any(|c| c.jid == jid) => {
                Some(Self::Channel(jid.into()))
            }
            _ => None,
        }
    }
}

/// State of the full-window Status Composer overlay.
#[derive(Clone, Debug)]
pub enum StatusComposerState {
    Text {
        for_channel: bool,
        selected_channel_jid: Option<String>,
        bg_index: usize,
        font_index: usize,
        channel_picker_open: bool,
        emoji_open: bool,
    },
    Media {
        for_channel: bool,
        selected_channel_jid: Option<String>,
        items: Vec<PickedStatusMedia>,
        active_index: usize,
        active_tool: Option<StatusMediaTool>,
        hd_warning: Option<String>,
        channel_picker_open: bool,
        emoji_open: bool,
    },
}

/// State of the full-window auto-playing Status Viewer overlay.
#[derive(Clone, Debug)]
pub struct StatusViewerState {
    pub author_jid: String,
    pub message_id: String,
    pub paused: bool,
    pub muted: bool,
    pub caption_expanded: bool,
    pub menu_open: bool,
    pub emoji_open: bool,
    pub progress_ms: u64,
    pub duration_ms: u64,
    pub reply_toast: Option<String>,
    pub viewing_mine: bool,
    pub viewers_sheet_open: bool,
    pub open_seq: u64,
    pub slide_seq: u64,
    pub slide_forward: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum PrivacyState {
    Unloaded,
    Loading,
    Ready,
    Saving,
    SaveFailed,
}

enum FeedPage {
    Latest,
    Older(PageCursor),
    RefreshAfterLoss(PageCursor),
}

#[derive(Default)]
enum FeedRequest {
    #[default]
    Idle,
    Loading {
        page: FeedPage,
        refresh_pending: bool,
    },
    Ready,
    Failed(FeedPage),
}

pub struct FeedChanged;
impl gpui::EventEmitter<FeedChanged> for StatusStore {}

/// Pure headless GPUI entity holding all Status-page state.
pub struct StatusStore {
    sub_page: StatusSubPage,
    privacy_mode: Option<StatusPrivacyOption>,
    excluded_jids: Vec<String>,
    included_jids: Vec<String>,
    close_friends_jids: Vec<String>,
    account_generation: u64,
    privacy_state: PrivacyState,
    mutes_requested: bool,
    muted_authors: HashSet<String>,
    watched_ids: HashSet<String>,
    liked_ids: HashSet<String>,
    viewers_by_msg: HashMap<String, Vec<oxidezap_ipc::wire::dto::MessageReceiptDto>>,
    viewer: Option<StatusViewerState>,
    viewer_open_seq: u64,
    viewer_slide_seq: u64,
    media_pick_seq: u64,
    drafts_suspended: bool,
    parked_privacy: Option<(StatusPrivacyOption, Vec<String>)>,
    composer: Option<StatusComposerState>,
    privacy_picker_mode: Option<StatusPrivacyOption>,
    privacy_picker_draft: Vec<String>,
    status_loaded: bool,
    feed_request: FeedRequest,
    pub(crate) pending_avatar: Option<String>,
}

impl StatusStore {
    pub fn new() -> Self {
        Self {
            sub_page: StatusSubPage::Main,
            privacy_mode: None,
            excluded_jids: Vec::new(),
            included_jids: Vec::new(),
            close_friends_jids: Vec::new(),
            account_generation: 0,
            privacy_state: PrivacyState::Unloaded,
            mutes_requested: false,
            muted_authors: HashSet::new(),
            watched_ids: HashSet::new(),
            liked_ids: HashSet::new(),
            viewers_by_msg: HashMap::new(),
            viewer: None,
            pending_avatar: None,
            viewer_open_seq: 0,
            viewer_slide_seq: 0,
            media_pick_seq: 0,
            drafts_suspended: false,
            parked_privacy: None,
            composer: None,
            privacy_picker_mode: None,
            privacy_picker_draft: Vec::new(),
            status_loaded: false,
            feed_request: FeedRequest::Idle,
        }
    }

    /// True ONLY when `msg` carries audible media (`Video` or `Audio`).
    /// Text statuses, static images, stickers, etc. are always muted & locked.
    pub fn is_audible_media(msg: &ChatMessage) -> bool {
        msg.media
            .as_ref()
            .is_some_and(|m| matches!(m.media_type, MediaType::Video | MediaType::Audio))
    }

    /// Playback duration in milliseconds for a status slide.
    pub fn slide_duration_ms(msg: &ChatMessage) -> u64 {
        if let Some(secs) = msg.media.as_ref().and_then(|m| m.duration_secs)
            && secs > 0
            && Self::is_audible_media(msg)
        {
            return (u64::from(secs) * 1000).clamp(3_000, 90_000);
        }
        DEFAULT_STATUS_DURATION_MS
    }

    pub fn sub_page(&self) -> StatusSubPage {
        self.sub_page
    }

    pub fn set_sub_page(&mut self, page: StatusSubPage, cx: &mut Context<Self>) {
        if self.sub_page != page {
            self.begin_media_pick();
            self.sub_page = page;
            cx.notify();
        }
    }

    pub fn privacy_mode(&self) -> Option<StatusPrivacyOption> {
        self.privacy_mode
    }

    pub fn excluded_jids(&self) -> &[String] {
        &self.excluded_jids
    }

    pub fn included_jids(&self) -> &[String] {
        &self.included_jids
    }

    pub fn close_friends_jids(&self) -> &[String] {
        &self.close_friends_jids
    }

    pub fn account_generation(&self) -> u64 {
        self.account_generation
    }

    pub fn privacy_state(&self) -> PrivacyState {
        self.privacy_state
    }

    pub fn privacy_loaded(&self) -> bool {
        matches!(
            self.privacy_state,
            PrivacyState::Ready | PrivacyState::SaveFailed
        )
    }

    pub fn can_retry_privacy(&self) -> bool {
        self.privacy_state == PrivacyState::Unloaded
            || (self.privacy_state == PrivacyState::Ready
                && self.privacy_mode.is_none()
                && self.privacy_picker_mode.is_none()
                && self.parked_privacy.is_none())
    }

    pub fn mark_privacy_requested(&mut self, cx: &mut Context<Self>) -> u64 {
        self.privacy_state = PrivacyState::Loading;
        cx.notify();
        self.account_generation
    }

    pub fn finish_privacy_load(
        &mut self,
        generation: u64,
        dto: Option<StatusPrivacyDto>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.account_generation || self.privacy_state != PrivacyState::Loading {
            return;
        }
        if let Some(dto) = dto {
            self.apply_privacy_dto(dto, cx);
        } else {
            self.privacy_state = PrivacyState::Unloaded;
            cx.notify();
        }
    }

    pub fn begin_privacy_save(&mut self, cx: &mut Context<Self>) -> Option<u64> {
        if !self.privacy_loaded() {
            return None;
        }
        self.privacy_state = PrivacyState::Saving;
        cx.notify();
        Some(self.account_generation)
    }

    pub fn finish_privacy_save(
        &mut self,
        generation: u64,
        selection: Option<(StatusPrivacyOption, Vec<String>)>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.account_generation || self.privacy_state != PrivacyState::Saving {
            return;
        }
        if let Some((option, user_jids)) = selection {
            self.set_privacy_selection(option, user_jids, cx);
        } else {
            self.privacy_state = PrivacyState::SaveFailed;
            cx.notify();
        }
    }

    pub fn mutes_requested(&self) -> bool {
        self.mutes_requested
    }

    pub fn mark_mutes_requested(&mut self) {
        self.mutes_requested = true;
    }

    /// Match a chat list row (across `@lid` / `@s.whatsapp.net` aliases) to an active status author.
    pub fn author_for_chat<'a>(
        feed: &'a StatusFeed,
        chat: &Chat,
        chats: &ChatsStore,
    ) -> Option<&'a oxidezap_core::StatusAuthor> {
        let bare = super::chats::bare_jid(&chat.jid);
        feed.author(&bare).or_else(|| {
            feed.authors().iter().find(|author| {
                let candidate = super::chats::bare_jid(&author.jid);
                bare == candidate || chats.status_alias_matches(&bare, &candidate)
            })
        })
    }

    pub fn privacy_picker_mode(&self) -> Option<StatusPrivacyOption> {
        if self.drafts_suspended {
            None
        } else {
            self.privacy_picker_mode
        }
    }

    pub fn privacy_picker_draft(&self) -> &[String] {
        &self.privacy_picker_draft
    }

    pub fn status_requested(&self) -> bool {
        matches!(
            self.feed_request,
            FeedRequest::Loading { .. } | FeedRequest::Ready
        )
    }

    pub fn status_loaded(&self) -> bool {
        self.status_loaded
    }

    pub fn loading_page(&self) -> bool {
        matches!(self.feed_request, FeedRequest::Loading { .. })
    }

    pub fn failed_page(&self) -> Option<Option<&PageCursor>> {
        match &self.feed_request {
            FeedRequest::Failed(FeedPage::Latest) => Some(None),
            FeedRequest::Failed(FeedPage::Older(cursor) | FeedPage::RefreshAfterLoss(cursor)) => {
                Some(Some(cursor))
            }
            _ => None,
        }
    }

    pub fn mark_status_requested(&mut self, before: Option<PageCursor>, cx: &mut Context<Self>) {
        // A refresh can fail too. Retry the older page first in that case,
        // then fetch the latest statuses once after the retry finishes.
        let (page, refresh_pending) = match (before, std::mem::take(&mut self.feed_request)) {
            (
                None,
                FeedRequest::Failed(FeedPage::Older(cursor) | FeedPage::RefreshAfterLoss(cursor)),
            ) => (FeedPage::RefreshAfterLoss(cursor), false),
            (None, _) => (FeedPage::Latest, false),
            (Some(cursor), previous) => {
                let refresh = matches!(
                    previous,
                    FeedRequest::Loading {
                        refresh_pending: true,
                        ..
                    } | FeedRequest::Failed(FeedPage::RefreshAfterLoss(_))
                );
                (FeedPage::Older(cursor), refresh)
            }
        };
        self.feed_request = FeedRequest::Loading {
            page,
            refresh_pending,
        };
        cx.notify();
    }

    pub fn defer_status_refresh(&mut self) -> bool {
        let FeedRequest::Loading {
            refresh_pending, ..
        } = &mut self.feed_request
        else {
            return false;
        };
        *refresh_pending = true;
        true
    }

    pub fn finish_status_page(&mut self, cx: &mut Context<Self>) -> bool {
        let previous = std::mem::replace(&mut self.feed_request, FeedRequest::Ready);
        self.status_loaded = true;
        cx.emit(FeedChanged);
        cx.notify();
        matches!(
            previous,
            FeedRequest::Loading {
                refresh_pending: true,
                ..
            }
        )
    }

    pub fn lose_status_page(&mut self, cx: &mut Context<Self>) -> bool {
        self.pending_avatar = None;
        let FeedRequest::Loading {
            page,
            refresh_pending,
        } = &mut self.feed_request
        else {
            return false;
        };
        let refresh = *refresh_pending;
        self.feed_request = FeedRequest::Failed(std::mem::replace(page, FeedPage::Latest));
        cx.notify();
        refresh
    }

    pub fn mark_status_loaded(&mut self, cx: &mut Context<Self>) {
        cx.emit(FeedChanged);
        if !self.status_loaded {
            self.status_loaded = true;
            cx.notify();
        }
    }

    pub fn viewer(&self) -> Option<&StatusViewerState> {
        self.viewer.as_ref()
    }

    pub fn composer(&self) -> Option<&StatusComposerState> {
        if self.drafts_suspended {
            return None;
        }
        let composer = self.composer.as_ref()?;
        let personal = matches!(
            composer,
            StatusComposerState::Text {
                for_channel: false,
                ..
            } | StatusComposerState::Media {
                for_channel: false,
                ..
            }
        );
        (!personal || self.sub_page != StatusSubPage::Privacy).then_some(composer)
    }

    pub fn is_liked(&self, msg_id: &str) -> bool {
        self.liked_ids.contains(msg_id)
    }

    pub fn viewers_for(&self, msg_id: &str) -> &[oxidezap_ipc::wire::dto::MessageReceiptDto] {
        self.viewers_by_msg
            .get(msg_id)
            .map(Vec::as_slice)
            .unwrap_or(&[])
    }

    pub fn apply_status_viewers(
        &mut self,
        msg_id: String,
        receipts: Vec<oxidezap_ipc::wire::dto::MessageReceiptDto>,
        cx: &mut Context<Self>,
    ) {
        self.viewers_by_msg.insert(msg_id, receipts);
        cx.notify();
    }

    pub fn is_watched(&self, msg_id: &str) -> bool {
        self.watched_ids.contains(msg_id)
    }

    pub fn is_author_muted(&self, jid: &str) -> bool {
        let bare = super::chats::bare_jid(jid);
        self.muted_authors.contains(&bare)
    }

    /// The session cannot resolve a custom list for an implicit publish.
    pub fn can_publish_personal(&self) -> bool {
        self.privacy_state == PrivacyState::Ready
            && match self.privacy_mode {
                Some(StatusPrivacyOption::MyContacts | StatusPrivacyOption::MyContactsExcept) => {
                    true
                }
                Some(StatusPrivacyOption::OnlyShareWith) => !self.included_jids.is_empty(),
                Some(StatusPrivacyOption::CloseFriends) | None => false,
            }
    }

    /// Short privacy pill label shown in the Status Composers.
    pub fn privacy_pill_label(&self) -> String {
        match self.privacy_state {
            PrivacyState::Loading => return crate::tr!(Loading).into(),
            PrivacyState::Unloaded => return crate::tr!(StatusPrivacyLoadFailed).into(),
            PrivacyState::Saving => return crate::tr!(Saving).into(),
            PrivacyState::SaveFailed => return crate::tr!(StatusPrivacySaveFailed).into(),
            PrivacyState::Ready => {}
        }
        match self.privacy_mode {
            Some(StatusPrivacyOption::MyContacts) => {
                crate::tr!(StatusPrivacyMyContactsPill).to_string()
            }
            Some(StatusPrivacyOption::MyContactsExcept) => {
                crate::tr!(status_privacy_excluded_pill, self.excluded_jids.len())
            }
            Some(StatusPrivacyOption::OnlyShareWith) if !self.included_jids.is_empty() => {
                crate::tr!(status_privacy_included_pill, self.included_jids.len())
            }
            _ => crate::tr!(ChooseAudienceToPost).into(),
        }
    }

    /// Build a live LID-free [`StatusFeed`] from `status@broadcast` messages.
    pub fn build_feed(
        &self,
        status_messages: &[Arc<ChatMessage>],
        chats: &ChatsStore,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
        now: DateTime<Utc>,
    ) -> StatusFeed {
        let mut synthetic = Chat::new(STATUS_BROADCAST_JID.to_string());
        synthetic.is_status = true;
        synthetic.messages = status_messages
            .iter()
            .filter(|m| m.view_once.is_none())
            .filter(|m| m.is_from_me || !self.is_author_muted(&m.sender))
            .map(|arc_m| {
                let mut m = (**arc_m).clone();
                if self.watched_ids.contains(&m.id) {
                    m.is_read = true;
                }
                m
            })
            .collect();

        StatusFeed::from_chat_with_names(&synthetic, now, |jid| {
            Some(
                chats
                    .sender_display_name(jid, None, false, own_jid, own_lid)
                    .0,
            )
        })
    }

    /// Whether there are any unseen status updates from non-muted peers.
    pub fn has_unseen(
        &self,
        status_messages: &[Arc<ChatMessage>],
        chats: &ChatsStore,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
        now: DateTime<Utc>,
    ) -> bool {
        self.build_feed(status_messages, chats, own_jid, own_lid, now)
            .authors()
            .iter()
            .any(|a| a.unseen > 0)
    }

    fn apply_privacy_dto(&mut self, dto: StatusPrivacyDto, cx: &mut Context<Self>) {
        self.privacy_mode = StatusPrivacyOption::from_daemon_mode(&dto.mode);
        if let Some(list) = dto
            .custom_lists
            .into_iter()
            .find(|l| l.list_id.as_deref() == Some("close_friends"))
        {
            self.close_friends_jids = list.user_jids;
        } else if self.privacy_mode == Some(StatusPrivacyOption::CloseFriends) {
            self.close_friends_jids = dto.user_jids.clone();
        }
        match self.privacy_mode {
            Some(StatusPrivacyOption::MyContactsExcept) => self.excluded_jids = dto.user_jids,
            Some(StatusPrivacyOption::OnlyShareWith) => self.included_jids = dto.user_jids,
            _ => {}
        }
        self.privacy_state = PrivacyState::Ready;
        cx.notify();
    }

    pub fn set_privacy_selection(
        &mut self,
        option: StatusPrivacyOption,
        user_jids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        self.parked_privacy = None;
        self.privacy_mode = Some(option);
        match option {
            StatusPrivacyOption::MyContactsExcept => self.excluded_jids = user_jids,
            StatusPrivacyOption::OnlyShareWith => self.included_jids = user_jids,
            StatusPrivacyOption::CloseFriends => self.close_friends_jids = user_jids,
            StatusPrivacyOption::MyContacts => {}
        }
        self.privacy_state = PrivacyState::Ready;
        if self.composer.is_some() {
            self.sub_page = StatusSubPage::Main;
        }
        self.privacy_picker_mode = None;
        self.privacy_picker_draft.clear();
        cx.notify();
    }

    pub fn open_privacy_picker(&mut self, option: StatusPrivacyOption, cx: &mut Context<Self>) {
        if self.privacy_state == PrivacyState::Saving {
            return;
        }
        self.parked_privacy = None;
        let seed = match option {
            StatusPrivacyOption::MyContactsExcept => self.excluded_jids.clone(),
            StatusPrivacyOption::OnlyShareWith => self.included_jids.clone(),
            StatusPrivacyOption::CloseFriends => self.close_friends_jids.clone(),
            StatusPrivacyOption::MyContacts => Vec::new(),
        };
        self.begin_media_pick();
        self.drafts_suspended = false;
        self.privacy_picker_mode = Some(option);
        self.privacy_picker_draft = seed;
        cx.notify();
    }

    pub fn close_privacy_picker(&mut self, cx: &mut Context<Self>) {
        if self.privacy_picker_mode.take().is_some() {
            self.privacy_picker_draft.clear();
            cx.notify();
        }
    }

    pub fn toggle_privacy_draft_jid(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self.privacy_state == PrivacyState::Saving {
            return;
        }
        let bare = super::chats::bare_jid(jid);
        if let Some(pos) = self
            .privacy_picker_draft
            .iter()
            .position(|item| super::chats::bare_jid(item) == bare)
        {
            self.privacy_picker_draft.remove(pos);
        } else {
            self.privacy_picker_draft.push(bare);
        }
        cx.notify();
    }

    pub fn toggle_visible_privacy_contacts(&mut self, visible: &[String], cx: &mut Context<Self>) {
        if self.privacy_state == PrivacyState::Saving || visible.is_empty() {
            return;
        }
        let mut selected: HashSet<_> = self
            .privacy_picker_draft
            .iter()
            .map(|j| super::chats::bare_jid(j))
            .collect();
        if visible.iter().all(|j| selected.contains(j)) {
            let filtered: HashSet<_> = visible.iter().map(String::as_str).collect();
            self.privacy_picker_draft
                .retain(|j| !filtered.contains(super::chats::bare_jid(j).as_str()));
        } else {
            self.privacy_picker_draft.extend(
                visible
                    .iter()
                    .filter(|j| selected.insert((*j).clone()))
                    .cloned(),
            );
        }
        cx.notify();
    }

    pub fn finish_mutes_load(
        &mut self,
        generation: u64,
        mutes: Option<Vec<String>>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.account_generation {
            return;
        }
        let Some(mutes) = mutes else {
            self.mutes_requested = false;
            return;
        };
        self.muted_authors
            .extend(mutes.into_iter().map(|j| super::chats::bare_jid(&j)));
        cx.emit(FeedChanged);
        cx.notify();
    }

    pub fn hide_author(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.muted_authors.insert(super::chats::bare_jid(jid));
        cx.emit(FeedChanged);
        cx.notify();
    }

    pub fn mark_watched(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let mut changed = false;
        for id in ids {
            if self.watched_ids.insert(id.clone()) {
                changed = true;
            }
        }
        if changed {
            cx.emit(FeedChanged);
            cx.notify();
        }
    }

    /// Roll back optimistically watched IDs when the daemon emits `StatusViewLost`.
    pub fn revert_watched(&mut self, ids: &[String], cx: &mut Context<Self>) {
        let mut changed = false;
        for id in ids {
            if self.watched_ids.remove(id) {
                changed = true;
            }
        }
        if changed {
            cx.emit(FeedChanged);
            cx.notify();
        }
    }

    pub fn toggle_like(&mut self, msg_id: &str, cx: &mut Context<Self>) {
        if !self.liked_ids.remove(msg_id) {
            self.liked_ids.insert(msg_id.to_string());
        }
        cx.notify();
    }

    pub fn open_viewer(
        &mut self,
        author_jid: String,
        message_id: String,
        duration_ms: u64,
        viewing_mine: bool,
        cx: &mut Context<Self>,
    ) {
        self.step_or_open_viewer(
            author_jid,
            message_id,
            duration_ms,
            viewing_mine,
            true,
            true,
            cx,
        );
    }

    #[allow(clippy::too_many_arguments)]
    pub fn step_or_open_viewer(
        &mut self,
        author_jid: String,
        message_id: String,
        duration_ms: u64,
        viewing_mine: bool,
        is_new_open: bool,
        forward: bool,
        cx: &mut Context<Self>,
    ) {
        self.begin_media_pick();
        if is_new_open || self.viewer.is_none() {
            self.viewer_open_seq = self.viewer_open_seq.wrapping_add(1);
        }
        self.viewer_slide_seq = self.viewer_slide_seq.wrapping_add(1);
        let prev_muted = self.viewer.as_ref().is_some_and(|v| v.muted);
        self.pending_avatar = None;
        self.viewer = Some(StatusViewerState {
            author_jid,
            message_id,
            paused: false,
            muted: prev_muted,
            caption_expanded: false,
            menu_open: false,
            emoji_open: false,
            progress_ms: 0,
            duration_ms: duration_ms.max(1_000),
            reply_toast: None,
            viewing_mine,
            viewers_sheet_open: false,
            open_seq: self.viewer_open_seq,
            slide_seq: self.viewer_slide_seq,
            slide_forward: forward,
        });
        cx.notify();
    }

    pub fn update_viewer(
        &mut self,
        f: impl FnOnce(&mut StatusViewerState),
        cx: &mut Context<Self>,
    ) {
        if let Some(ref mut v) = self.viewer {
            f(v);
            cx.notify();
        }
    }

    pub fn close_viewer(&mut self, cx: &mut Context<Self>) {
        self.pending_avatar = None;
        if self.viewer.take().is_some() {
            cx.notify();
        }
    }

    pub fn suspend_drafts(&mut self, cx: &mut Context<Self>) {
        self.begin_media_pick();
        if self.composer.is_none()
            && let Some(mode) = self.privacy_picker_mode.take()
        {
            self.parked_privacy = Some((mode, std::mem::take(&mut self.privacy_picker_draft)));
            cx.notify();
        } else if self.composer.is_some() {
            self.drafts_suspended = true;
            cx.notify();
        }
    }

    pub fn can_resume_privacy(&self) -> bool {
        self.parked_privacy.is_some()
            && self.composer.is_none()
            && self.viewer.is_none()
            && self.privacy_picker_mode.is_none()
    }

    pub fn resume_drafts(&mut self, cx: &mut Context<Self>) {
        if self.drafts_suspended {
            self.resume_post(cx);
        } else if self.can_resume_privacy()
            && let Some((mode, draft)) = self.parked_privacy.take()
        {
            self.privacy_picker_mode = Some(mode);
            self.privacy_picker_draft = draft;
            cx.notify();
        }
    }

    pub fn resume_post(&mut self, cx: &mut Context<Self>) -> bool {
        if self.composer.is_none() || self.composer().is_some() {
            return false;
        }
        self.drafts_suspended = false;
        if self.privacy_picker_mode.is_none() {
            self.sub_page = StatusSubPage::Main;
        }
        cx.notify();
        true
    }

    pub fn begin_media_pick(&mut self) -> u64 {
        self.media_pick_seq = self.media_pick_seq.wrapping_add(1);
        self.media_pick_seq
    }

    pub fn accept_media_pick(&mut self, ticket: u64) -> bool {
        if self.media_pick_seq != ticket {
            return false;
        }
        self.begin_media_pick();
        true
    }

    pub fn open_text_composer(&mut self, for_channel: bool, cx: &mut Context<Self>) -> bool {
        if self.resume_post(cx) || self.composer.is_some() {
            return false;
        }
        self.begin_media_pick();
        self.sub_page = StatusSubPage::Main;
        self.composer = Some(StatusComposerState::Text {
            for_channel,
            selected_channel_jid: None,
            bg_index: 1, // soft lavender default matching screenshot
            font_index: 0,
            channel_picker_open: for_channel,
            emoji_open: false,
        });
        cx.notify();
        true
    }

    pub fn open_media_composer(
        &mut self,
        for_channel: bool,
        items: Vec<PickedStatusMedia>,
        cx: &mut Context<Self>,
    ) {
        if items.is_empty() || self.resume_post(cx) {
            return;
        }
        self.sub_page = StatusSubPage::Main;
        if let Some(StatusComposerState::Media {
            for_channel: current_mode,
            items: existing,
            active_index,
            ..
        }) = &mut self.composer
            && *current_mode == for_channel
        {
            let next_ix = existing.len();
            existing.extend(items);
            *active_index = next_ix;
        } else if self.composer.is_none() {
            self.composer = Some(StatusComposerState::Media {
                for_channel,
                selected_channel_jid: None,
                items,
                active_index: 0,
                active_tool: None,
                hd_warning: None,
                channel_picker_open: for_channel,
                emoji_open: false,
            });
        }
        cx.notify();
    }

    pub fn update_composer(
        &mut self,
        f: impl FnOnce(&mut StatusComposerState),
        cx: &mut Context<Self>,
    ) {
        if let Some(ref mut c) = self.composer {
            f(c);
            cx.notify();
        }
    }

    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        self.begin_media_pick();
        self.drafts_suspended = false;
        if self.composer.take().is_some() {
            cx.notify();
        }
    }

    pub fn active_recipient_jids(
        &self,
        chats: &ChatsStore,
        own_jid: Option<&str>,
        own_lid: Option<&str>,
    ) -> Vec<String> {
        let all_contacts: Vec<String> = chats
            .contacts_for_new_chat(own_jid, own_lid, "")
            .into_iter()
            .map(|c| c.jid.clone())
            .collect();
        match self.privacy_mode {
            None => Vec::new(),
            Some(StatusPrivacyOption::MyContacts) => all_contacts,
            Some(StatusPrivacyOption::MyContactsExcept) => {
                let excluded: HashSet<String> = self
                    .excluded_jids
                    .iter()
                    .map(|j| super::chats::bare_jid(j))
                    .collect();
                all_contacts
                    .into_iter()
                    .filter(|j| !excluded.contains(&super::chats::bare_jid(j)))
                    .collect()
            }
            Some(StatusPrivacyOption::OnlyShareWith) => self.included_jids.clone(),
            Some(StatusPrivacyOption::CloseFriends) => self.close_friends_jids.clone(),
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        let media_pick_seq = self.begin_media_pick();
        *self = Self {
            account_generation: self.account_generation.wrapping_add(1),
            viewer_open_seq: self.viewer_open_seq,
            viewer_slide_seq: self.viewer_slide_seq,
            media_pick_seq,
            ..Self::new()
        };
        cx.notify();
    }
}

impl Default for StatusStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::AppContext as _;
    use oxidezap_core::{MediaContent, fixtures};

    #[gpui::test]
    fn selecting_filtered_contacts_keeps_hidden_privacy_choices(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            let visible = vec!["10042@s.whatsapp.net".to_owned()];
            s.toggle_visible_privacy_contacts(&visible, cx);
            assert!(
                s.privacy_picker_draft()
                    .iter()
                    .any(|id| id == fixtures::PEER)
            );
            assert!(s.privacy_picker_draft().contains(&visible[0]));
            s.toggle_visible_privacy_contacts(&visible, cx);
            assert_eq!(s.privacy_picker_draft(), &[fixtures::PEER.to_string()]);
        });
    }

    #[gpui::test]
    fn audience_edit_keeps_the_post_and_waits_for_confirmation(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            s.set_privacy_selection(StatusPrivacyOption::MyContacts, vec![], cx);
            s.open_text_composer(false, cx);
            s.set_sub_page(StatusSubPage::Privacy, cx);
            assert!(s.composer().is_none());
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            let ticket = s.begin_privacy_save(cx).unwrap();
            assert!(s.begin_privacy_save(cx).is_none());
            s.toggle_visible_privacy_contacts(&[fixtures::PEER.into()], cx);
            assert_eq!(s.privacy_picker_draft().len(), 1);
            s.finish_privacy_save(
                ticket,
                Some((
                    StatusPrivacyOption::OnlyShareWith,
                    vec![fixtures::PEER.into()],
                )),
                cx,
            );
            assert_eq!(s.privacy_mode(), Some(StatusPrivacyOption::OnlyShareWith));
            assert!(s.composer().is_some());
            assert_eq!(s.sub_page(), StatusSubPage::Main);
        });
    }

    #[gpui::test]
    fn account_reset_rejects_old_audience_and_mute_replies(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            let old = s.mark_privacy_requested(cx);
            s.clear(cx);
            let new = s.mark_privacy_requested(cx);
            s.finish_privacy_load(
                old,
                Some(StatusPrivacyDto {
                    mode: "allowlist".into(),
                    user_jids: vec![fixtures::PEER.into()],
                    custom_lists: vec![],
                }),
                cx,
            );
            s.finish_mutes_load(old, Some(vec![fixtures::PEER.into()]), cx);
            assert!(s.included_jids().is_empty());
            assert!(!s.is_author_muted(fixtures::PEER));
            assert!(s.privacy_state() == PrivacyState::Loading);
            s.finish_privacy_load(new, None, cx);
            assert!(s.privacy_state() == PrivacyState::Unloaded);
        });
    }

    #[gpui::test]
    fn late_privacy_fetch_cannot_replace_a_newer_selection(cx: &mut gpui::TestAppContext) {
        let status = cx.new(|_| StatusStore::new());
        status.update(cx, |s, cx| {
            let generation = s.mark_privacy_requested(cx);
            s.set_privacy_selection(
                StatusPrivacyOption::OnlyShareWith,
                vec![fixtures::PEER.to_owned()],
                cx,
            );
            s.finish_privacy_load(
                generation,
                Some(StatusPrivacyDto {
                    mode: "contacts".into(),
                    user_jids: vec![],
                    custom_lists: vec![],
                }),
                cx,
            );
            assert_eq!(s.privacy_mode(), Some(StatusPrivacyOption::OnlyShareWith));
        });
    }

    #[gpui::test]
    fn lost_refresh_preserves_the_failed_older_page_for_retry(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            let older = PageCursor::new("older");
            s.mark_status_requested(Some(older.clone()), cx);
            assert!(s.defer_status_refresh());
            assert!(s.lose_status_page(cx));
            s.mark_status_requested(None, cx);
            assert!(!s.lose_status_page(cx));
            assert_eq!(s.failed_page(), Some(Some(&older)));
            s.mark_status_requested(Some(older), cx);
            assert!(s.finish_status_page(cx));
            s.mark_status_requested(None, cx);
            assert!(!s.finish_status_page(cx));
            assert!(s.failed_page().is_none());
        });
    }

    #[gpui::test]
    fn refresh_survives_continuations_and_is_consumed_once_on_failure(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            s.mark_status_requested(None, cx);
            assert!(s.defer_status_refresh());
            s.mark_status_requested(Some(PageCursor::new("second")), cx);
            let third = PageCursor::new("third");
            s.mark_status_requested(Some(third.clone()), cx);
            assert!(s.lose_status_page(cx));
            assert_eq!(s.failed_page(), Some(Some(&third)));
            assert!(!s.lose_status_page(cx));
            s.mark_status_requested(None, cx);
            assert!(!s.finish_status_page(cx));
        });
    }

    #[gpui::test]
    fn a_new_privacy_choice_retires_the_parked_draft(cx: &mut gpui::TestAppContext) {
        let status = cx.new(|_| StatusStore::new());
        status.update(cx, |s, cx| {
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            s.suspend_drafts(cx);
            s.open_text_composer(true, cx);
            s.suspend_drafts(cx);
            s.resume_drafts(cx);
            s.close_composer(cx);
            s.set_privacy_selection(StatusPrivacyOption::MyContacts, Vec::new(), cx);
            s.resume_drafts(cx);
            assert_eq!(s.privacy_mode(), Some(StatusPrivacyOption::MyContacts));
            assert!(s.privacy_picker_mode().is_none());
            assert!(s.privacy_picker_draft().is_empty());
        });
    }

    #[gpui::test]
    fn standalone_privacy_draft_does_not_block_a_channel_post(cx: &mut gpui::TestAppContext) {
        let status = cx.new(|_| StatusStore::new());
        status.update(cx, |s, cx| {
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            s.suspend_drafts(cx);
            assert!(s.open_text_composer(true, cx));
            assert!(matches!(
                s.composer(),
                Some(StatusComposerState::Text {
                    for_channel: true,
                    ..
                })
            ));
            assert!(s.privacy_picker_mode().is_none());
            s.close_composer(cx);
            s.resume_drafts(cx);
            assert_eq!(s.privacy_picker_draft(), [fixtures::PEER]);
            assert_eq!(
                s.privacy_picker_mode(),
                Some(StatusPrivacyOption::OnlyShareWith)
            );
        });
    }

    #[test]
    fn channel_mode_never_falls_back_to_personal_status() {
        let channel = "123@newsletter";
        assert_eq!(PostTarget::resolve(true, None, &[]), None);
        assert_eq!(PostTarget::resolve(true, Some(channel), &[]), None);
        assert_eq!(PostTarget::resolve(false, Some(channel), &[]), None);
        assert_eq!(
            PostTarget::resolve(false, None, &[]),
            Some(PostTarget::Personal)
        );
        let channels = [Arc::new(Chat::new(channel.into()))];
        assert_eq!(
            PostTarget::resolve(true, Some(channel), &channels),
            Some(PostTarget::Channel(channel.into()))
        );
    }

    fn make_media(
        media_type: MediaType,
        mime_type: &str,
        duration_secs: Option<u32>,
    ) -> MediaContent {
        MediaContent {
            sticker_audio: None,
            media_type,
            data: Arc::new(Vec::new()),
            cache_key: None,
            preview_cache_key: None,
            preview_downloadable: None,
            data_is_server_preview: false,
            mime_type: mime_type.into(),
            width: None,
            height: None,
            caption: None,
            file_name: None,
            downloadable: None,
            is_animated: false,
            duration_secs,
            data_is_preview: false,
            waveform: None,
        }
    }

    #[test]
    fn is_audible_media_is_false_for_text_and_image_and_true_for_video_and_audio() {
        let text = fixtures::message("T1", STATUS_BROADCAST_JID, "hello status");
        assert!(!StatusStore::is_audible_media(&text));

        let mut image = fixtures::message("I1", STATUS_BROADCAST_JID, "photo");
        image.media = Some(make_media(MediaType::Image, "image/jpeg", None));
        assert!(!StatusStore::is_audible_media(&image));

        let mut video = fixtures::message("V1", STATUS_BROADCAST_JID, "clip");
        video.media = Some(make_media(MediaType::Video, "video/mp4", Some(12)));
        assert!(StatusStore::is_audible_media(&video));
        assert_eq!(StatusStore::slide_duration_ms(&video), 12_000);

        let mut audio = fixtures::message("A1", STATUS_BROADCAST_JID, "voice");
        audio.media = Some(make_media(MediaType::Audio, "audio/ogg", None));
        assert!(StatusStore::is_audible_media(&audio));
    }

    fn edited_photo() -> PickedStatusMedia {
        PickedStatusMedia {
            file_name: "photo.jpg".into(),
            mime_type: "image/jpeg".into(),
            kind: OutgoingMedia::Image,
            bytes: Arc::new(vec![1, 2, 3]),
            filter: StatusMediaFilter::None,
            rotation_quarters: 1,
            text_overlay: "caption".into(),
            hd: true,
        }
    }

    #[gpui::test]
    fn channel_actions_resume_the_personal_post_hidden_by_privacy(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            let photo = edited_photo();
            s.open_media_composer(false, vec![photo.clone()], cx);
            for text in [true, false] {
                s.set_sub_page(StatusSubPage::Privacy, cx);
                s.resume_drafts(cx);
                assert!(s.composer().is_none());
                if text {
                    assert!(!s.open_text_composer(true, cx));
                } else {
                    s.open_media_composer(true, vec![photo.clone()], cx);
                }
                let Some(StatusComposerState::Media {
                    for_channel: false,
                    items,
                    ..
                }) = s.composer()
                else {
                    panic!("lost personal post")
                };
                assert_eq!(items.len(), 1);
                assert_eq!(items[0].text_overlay, "caption");
                assert!(Arc::ptr_eq(&items[0].bytes, &photo.bytes));
                assert!(!s.open_text_composer(true, cx));
                s.open_media_composer(true, vec![photo.clone()], cx);
                assert!(matches!(
                    s.composer(),
                    Some(StatusComposerState::Media {
                        for_channel: false,
                        ..
                    })
                ));
            }
        });
    }

    #[gpui::test]
    fn suspended_post_keeps_edited_media_and_audience(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            let photo = edited_photo();
            s.open_media_composer(true, vec![photo], cx);
            s.update_composer(
                |state| {
                    if let StatusComposerState::Media {
                        selected_channel_jid,
                        ..
                    } = state
                    {
                        *selected_channel_jid = Some("123@newsletter".into());
                    }
                },
                cx,
            );
            s.suspend_drafts(cx);
            assert!(s.composer().is_none());
            s.open_text_composer(true, cx);
            let Some(StatusComposerState::Media {
                selected_channel_jid,
                items,
                ..
            }) = s.composer()
            else {
                panic!("lost draft")
            };
            assert_eq!(selected_channel_jid.as_deref(), Some("123@newsletter"));
            assert_eq!(items[0].rotation_quarters, 1);
            assert_eq!(items[0].text_overlay, "caption");
            assert_eq!(*items[0].bytes, [1, 2, 3]);
        });
    }

    #[gpui::test]
    fn stale_file_selection_cannot_replace_a_new_composer(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| StatusStore::new());
        store.update(cx, |s, cx| {
            let old = s.begin_media_pick();
            let new = s.begin_media_pick();
            assert!(!s.accept_media_pick(old));
            assert!(s.accept_media_pick(new));
            assert!(!s.accept_media_pick(new));
            let old = s.begin_media_pick();
            s.open_text_composer(false, cx);
            assert!(!s.accept_media_pick(old));
            let old = s.begin_media_pick();
            s.close_composer(cx);
            assert!(!s.accept_media_pick(old));
        });
    }

    #[gpui::test]
    fn status_feed_groups_mine_recent_viewed_and_rolls_back_status_view_lost(
        cx: &mut gpui::TestAppContext,
    ) {
        let chats = cx.new(|_| ChatsStore::new());
        let status = cx.new(|_| StatusStore::new());
        let now = oxidezap_core::time::now_utc();

        let mut mine = fixtures::message("M_MINE", STATUS_BROADCAST_JID, "my update");
        mine.is_from_me = true;
        mine.timestamp = now - chrono::Duration::minutes(5);

        let mut unseen = fixtures::message("M_UNSEEN", STATUS_BROADCAST_JID, "fresh update");
        unseen.is_from_me = false;
        unseen.sender = fixtures::PEER.into();
        unseen.is_read = false;
        unseen.timestamp = now - chrono::Duration::minutes(10);

        let mut seen = fixtures::message("M_SEEN", STATUS_BROADCAST_JID, "old update");
        seen.is_from_me = false;
        seen.sender = "552100000002@s.whatsapp.net".into();
        seen.is_read = true;
        seen.timestamp = now - chrono::Duration::minutes(20);

        let messages: Vec<Arc<ChatMessage>> =
            vec![Arc::new(mine), Arc::new(unseen), Arc::new(seen)];

        chats.update(cx, |c, cx| {
            let mut peer = fixtures::chat(fixtures::PEER, 0);
            peer.name = "Alice".into();
            c.set_test_chats(vec![peer], cx);
        });

        let (mine_len, unseen_count, viewed_count) = cx.read(|cx| {
            let feed = status
                .read(cx)
                .build_feed(&messages, chats.read(cx), None, None, now);
            let authors = feed.authors();
            let u = authors.iter().filter(|a| a.unseen > 0).count();
            let v = authors.iter().filter(|a| a.unseen == 0).count();
            (feed.mine().map_or(0, |m| m.updates.len()), u, v)
        });
        assert_eq!(mine_len, 1);
        assert_eq!(unseen_count, 1);
        assert_eq!(viewed_count, 1);

        // Optimistically mark watched -> moves to viewed
        status.update(cx, |s, cx| s.mark_watched(&["M_UNSEEN".into()], cx));
        let unseen_after = cx.read(|cx| {
            status
                .read(cx)
                .build_feed(&messages, chats.read(cx), None, None, now)
                .authors()
                .iter()
                .filter(|a| a.unseen > 0)
                .count()
        });
        assert_eq!(unseen_after, 0);

        // Daemon emits StatusViewLost -> reverts back to unseen
        status.update(cx, |s, cx| s.revert_watched(&["M_UNSEEN".into()], cx));
        let unseen_reverted = cx.read(|cx| {
            status
                .read(cx)
                .build_feed(&messages, chats.read(cx), None, None, now)
                .authors()
                .iter()
                .filter(|a| a.unseen > 0)
                .count()
        });
        assert_eq!(unseen_reverted, 1);
    }

    #[gpui::test]
    fn an_unknown_audience_is_not_advertised_as_all_contacts(cx: &mut gpui::TestAppContext) {
        let status = cx.new(|_| StatusStore::new());
        status.update(cx, |s, cx| {
            let generation = s.mark_privacy_requested(cx);
            s.finish_privacy_load(
                generation,
                Some(StatusPrivacyDto {
                    mode: "unknown".into(),
                    user_jids: vec![],
                    custom_lists: vec![],
                }),
                cx,
            );
            assert!(!s.can_publish_personal());
            assert_ne!(
                s.privacy_pill_label(),
                crate::tr!(StatusPrivacyMyContactsPill)
            );
            assert!(s.can_retry_privacy());
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            assert!(!s.can_retry_privacy());
            s.close_privacy_picker(cx);
            assert!(s.can_retry_privacy());
            let generation = s.mark_privacy_requested(cx);
            assert!(!s.can_retry_privacy());
            s.finish_privacy_load(
                generation,
                Some(StatusPrivacyDto {
                    mode: "contacts".into(),
                    user_jids: vec![],
                    custom_lists: vec![],
                }),
                cx,
            );
            assert!(s.can_publish_personal());
            assert!(!s.can_retry_privacy());
        });
    }

    #[gpui::test]
    fn close_friends_mode_round_trips_and_loads_custom_lists(cx: &mut gpui::TestAppContext) {
        assert_eq!(
            StatusPrivacyOption::CloseFriends.daemon_mode(),
            "close_friends"
        );
        assert_eq!(
            StatusPrivacyOption::from_daemon_mode("close_friends"),
            Some(StatusPrivacyOption::CloseFriends)
        );

        let status = cx.new(|_| StatusStore::new());
        status.update(cx, |s, cx| {
            assert!(s.privacy_state() == PrivacyState::Unloaded);
            assert!(!s.mutes_requested());
            s.mark_privacy_requested(cx);
            s.mark_mutes_requested();
            assert!(s.privacy_state() == PrivacyState::Loading);
            assert!(s.mutes_requested());

            s.apply_privacy_dto(
                StatusPrivacyDto {
                    mode: "close_friends".into(),
                    user_jids: vec!["10042@s.whatsapp.net".into()],
                    custom_lists: vec![oxidezap_ipc::StatusPrivacyCustomListDto {
                        list_id: Some("close_friends".into()),
                        name: Some("Close friends".into()),
                        emoji: None,
                        user_jids: vec![fixtures::PEER.into()],
                        is_selected: true,
                    }],
                },
                cx,
            );
        });

        status.read_with(cx, |s, _| {
            assert_eq!(s.privacy_mode(), Some(StatusPrivacyOption::CloseFriends));
            assert_eq!(s.close_friends_jids(), &[fixtures::PEER.to_string()]);
        });
    }
}
