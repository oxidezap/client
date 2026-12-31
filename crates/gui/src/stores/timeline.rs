//! Headless per-conversation message timeline, pagination cursors, and drafts store.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use gpui::{AppContext as _, Context};
use indexmap::IndexMap;
use oxidezap_core::{ChatMessage, MessageStatus, QuotedMessage, ReceiptType, SystemNotice};
use oxidezap_ipc::PageCursor;

#[derive(Clone, Copy, PartialEq, Eq)]
enum DownloadOutcome {
    Loaded,
    Failed(DownloadFailure),
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DownloadFailure {
    Transient,
    Permanent,
}

pub struct PreviewChanged;

impl gpui::EventEmitter<PreviewChanged> for TimelineStore {}

const MAX_DOWNLOADED_MEDIA_BYTES: u64 = 6 * 1024 * 1024;
const MAX_DOWNLOADED_MEDIA_ENTRIES: usize = 32;
const MAX_DOWNLOADED_VIDEOS: usize = 1;
const MAX_DOWNLOADED_AUDIO_BYTES: u64 = 2 * 1024 * 1024;
const MAX_DOWNLOADED_AUDIO_ENTRIES: usize = 8;
pub(crate) const MAX_VIDEO_POSTERS: usize = 16;
pub(crate) const AUTO_DOWNLOAD_WINDOW: usize = 18;
const MAX_LOADED_CHATS: usize = 10;
const MAX_INACTIVE_CHAT_MESSAGES: usize = 50;

#[derive(Clone, Copy, PartialEq, Eq)]
enum PosterRequest {
    Pending(u64),
    Deferred,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct TimelineMemoryStats {
    pub chats: usize,
    pub messages: usize,
    pub dl_media_count: usize,
    pub dl_media_bytes: u64,
    pub dl_video_count: usize,
    pub dl_video_bytes: u64,
    pub dl_audio_count: usize,
    pub dl_audio_bytes: u64,
    pub video_posters: usize,
}

fn evict_byte_map(map: &mut IndexMap<String, Arc<Vec<u8>>>, max_bytes: u64, max_entries: usize) {
    let mut total: u64 = map.values().map(|b| b.len() as u64).sum();
    while (total > max_bytes && map.len() > 1) || map.len() > max_entries {
        let Some((_, removed)) = map.shift_remove_index(0) else {
            break;
        };
        total = total.saturating_sub(removed.len() as u64);
    }
}

/// Snapshot entry pairing a loaded message with the chat JID it belongs to.
#[derive(Debug, Clone)]
pub struct MediaHubEntry {
    pub chat_jid: String,
    pub message: Arc<ChatMessage>,
}

#[derive(Clone, Copy)]
pub enum HistoryRemoval {
    Clear,
    Delete,
}

#[derive(Eq, PartialEq, Hash)]
struct RowKey {
    id: String,
    author: Option<String>,
}

impl RowKey {
    fn author(scoped: bool, message: &ChatMessage) -> Option<String> {
        (!message.is_from_me).then(|| {
            if scoped {
                super::chats::bare_jid(&message.sender)
            } else {
                String::new()
            }
        })
    }

    fn scoped(jid: &str) -> bool {
        jid.ends_with("@g.us") || jid == oxidezap_core::STATUS_BROADCAST_JID
    }

    fn new(jid: &str, message: &ChatMessage) -> Self {
        Self {
            id: message.id.clone(),
            author: Self::author(Self::scoped(jid), message),
        }
    }
}

fn merge_row(slot: &mut Arc<ChatMessage>, message: ChatMessage, videos: &mut VideoCache) {
    if slot.media.is_some() && (message.revoked || message.media.is_none()) {
        videos.forget(&slot.id);
    }
    if !slot.revoked || message.revoked {
        Arc::make_mut(slot).merge(message);
    }
}

struct PendingRemoval {
    generation: u64,
    arrivals: HashSet<RowKey>,
}

#[derive(Clone, Copy, Eq, Ord, PartialEq, PartialOrd)]
pub(crate) enum PosterPriority {
    Inactive,
    Replaceable,
    Verified,
    Recent,
    Viewed,
}

struct VideoPoster {
    image: gpui::ImageSource,
    verified: smallvec::SmallVec<[std::sync::Weak<Vec<u8>>; 2]>,
    validation: Option<gpui::Task<()>>,
}

#[derive(Default)]
struct VideoCache {
    last_viewed: Option<String>,
    payloads: IndexMap<String, Arc<Vec<u8>>>,
    posters: IndexMap<String, VideoPoster>,
    requests: HashMap<String, PosterRequest>,
}

impl VideoCache {
    fn forget(&mut self, id: &str) {
        if self.last_viewed.as_deref() == Some(id) {
            self.last_viewed = None;
        }
        self.requests.remove(id);
        self.posters.shift_remove(id);
        self.payloads.shift_remove(id);
    }
}

/// Headless GPUI entity holding loaded messages per chat JID, cursors,
/// loading indicators, and unsent composer drafts.
pub struct TimelineStore {
    active_jid: Option<String>,
    messages: HashMap<String, Vec<Arc<ChatMessage>>>,
    cursors: HashMap<String, Option<PageCursor>>,
    loading_jid: Option<String>,
    request_seq: u64,
    removals: HashMap<String, PendingRemoval>,
    pending_pages: HashMap<String, u64>,
    drafts: HashMap<String, String>,
    reply_targets: HashMap<String, QuotedMessage>,
    pending_jump: Option<(String, String)>,
    downloaded_media: IndexMap<String, Arc<Vec<u8>>>,
    videos: VideoCache,
    downloaded_audio: IndexMap<String, Arc<Vec<u8>>>,
    poster_retry_through: u64,
    download_epoch: u64,
    settled_media: IndexMap<String, DownloadOutcome>,
    requested_downloads: std::collections::HashSet<String>,
    downloading_media: std::collections::HashSet<String>,
    local_seq: u64,
}

pub(crate) fn own_reactor(sender: &str, account: Option<&oxidezap_ipc::AccountIdentity>) -> bool {
    let Some(account) = account else {
        return sender == "me";
    };
    let sender = super::chats::bare_jid(sender);
    sender == "me"
        || [account.jid.as_deref(), account.lid.as_deref()]
            .into_iter()
            .flatten()
            .any(|id| super::chats::bare_jid(id) == sender)
}

impl TimelineStore {
    pub fn new() -> Self {
        Self {
            active_jid: None,
            messages: HashMap::new(),
            cursors: HashMap::new(),
            loading_jid: None,
            request_seq: 0,
            removals: HashMap::new(),
            pending_pages: HashMap::new(),
            drafts: HashMap::new(),
            reply_targets: HashMap::new(),
            pending_jump: None,
            downloaded_media: IndexMap::new(),
            videos: VideoCache::default(),
            downloaded_audio: IndexMap::new(),
            poster_retry_through: 0,
            download_epoch: 0,
            settled_media: IndexMap::new(),
            requested_downloads: std::collections::HashSet::new(),
            downloading_media: std::collections::HashSet::new(),
            local_seq: 1,
        }
    }

    pub fn active_jid(&self) -> Option<&str> {
        self.active_jid.as_deref()
    }

    pub fn messages_for(&self, jid: &str) -> Vec<Arc<ChatMessage>> {
        // A peer's pending scheduled envelope is not a message yet: its
        // content is sealed, its reveal time is the sender's and the
        // server's to know, and nothing about it is this side's to draw,
        // search, or export. Our own pending rows stay — showing and
        // cancelling them is the point of keeping them. The row itself
        // remains stored either way, so the reveal finds it in place.
        self.messages
            .get(jid)
            .map(|rows| {
                rows.iter()
                    .filter(|m| m.is_from_me || m.scheduled.is_none())
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    /// Return all loaded messages across every chat, sorted newest first.
    pub fn all_messages_snapshot(&self) -> Vec<MediaHubEntry> {
        let mut all = Vec::new();
        for (chat_jid, list) in &self.messages {
            for message in list
                .iter()
                // Pending scheduled rows stay out whoever sent them: the
                // media hub copies raw content into searchable link and
                // caption text, which would quote a message that has not
                // posted. `messages_for` keeps own pending rows, where
                // cancelling them is the point.
                .filter(|m| m.view_once.is_none() && m.scheduled.is_none())
            {
                all.push(MediaHubEntry {
                    chat_jid: chat_jid.clone(),
                    message: message.clone(),
                });
            }
        }
        all.sort_by_key(|a| std::cmp::Reverse(a.message.timestamp));
        all
    }

    pub fn has_older(&self, jid: &str) -> bool {
        self.older_cursor(jid).is_some()
    }

    pub(crate) fn older_cursor(&self, jid: &str) -> Option<&PageCursor> {
        self.cursors.get(jid).and_then(Option::as_ref)
    }

    pub fn is_loading(&self, jid: &str) -> bool {
        self.loading_jid.as_deref() == Some(jid)
    }

    pub fn draft_for(&self, jid: &str) -> &str {
        self.drafts.get(jid).map(String::as_str).unwrap_or_default()
    }

    pub fn reply_target_for(&self, jid: &str) -> Option<QuotedMessage> {
        self.reply_targets.get(jid).cloned()
    }

    pub fn set_reply_target(&mut self, jid: &str, quoted: QuotedMessage, cx: &mut Context<Self>) {
        self.reply_targets.insert(jid.to_string(), quoted);
        cx.notify();
    }

    pub fn clear_reply_target(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self.reply_targets.remove(jid).is_some() {
            cx.notify();
        }
    }

    pub fn request_jump_to_message(
        &mut self,
        chat_jid: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        self.pending_jump = Some((chat_jid, message_id));
        cx.notify();
    }

    pub fn take_pending_jump(&mut self, chat_jid: &str) -> Option<String> {
        if self
            .pending_jump
            .as_ref()
            .is_some_and(|(j, _)| j == chat_jid)
        {
            self.pending_jump.take().map(|(_, id)| id)
        } else {
            None
        }
    }

    pub fn downloaded_media_for(&self, message_id: &str) -> Option<Arc<Vec<u8>>> {
        self.downloaded_media.get(message_id).cloned()
    }

    pub fn downloaded_video_for(&self, message_id: &str) -> Option<Arc<Vec<u8>>> {
        self.videos.payloads.get(message_id).cloned()
    }

    pub fn video_sources<'a>(
        &'a self,
        id: &str,
        media: &'a oxidezap_core::MediaContent,
    ) -> impl Iterator<Item = Arc<Vec<u8>>> + use<'a> {
        // Incoming containers are validated by the decoder. Do not confuse
        // a downloaded still preview with a copy of the video.
        let downloaded = self.downloaded_media.get(id).filter(|bytes| {
            !bytes.is_empty() && crate::platform::picker::previewable_image_mime(bytes).is_none()
        });
        let inline = (!media.data_is_preview && !media.data.is_empty()).then_some(&media.data);
        [self.videos.payloads.get(id), downloaded, inline]
            .into_iter()
            .flatten()
            .cloned()
    }

    pub fn apply_video_downloaded(
        &mut self,
        message_id: String,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        // A new payload supersedes any failed or pending cache extraction.
        self.videos.requests.remove(&message_id);
        self.videos.payloads.shift_remove(&message_id);
        self.videos.payloads.insert(message_id, bytes);
        while self.videos.payloads.len() > MAX_DOWNLOADED_VIDEOS {
            self.videos.payloads.shift_remove_index(0);
        }
        cx.notify();
    }

    pub fn evict_video(&mut self, id: &str, cx: &mut Context<Self>) {
        if self.videos.payloads.shift_remove(id).is_some() {
            cx.notify();
        }
    }

    pub fn downloaded_audio_for(&self, message_id: &str) -> Option<Arc<Vec<u8>>> {
        self.downloaded_audio.get(message_id).cloned()
    }

    pub fn apply_audio_downloaded(
        &mut self,
        message_id: String,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        self.downloaded_audio.shift_remove(&message_id);
        self.downloaded_audio.insert(message_id, bytes);
        evict_byte_map(
            &mut self.downloaded_audio,
            MAX_DOWNLOADED_AUDIO_BYTES,
            MAX_DOWNLOADED_AUDIO_ENTRIES,
        );
        cx.notify();
    }

    pub fn video_poster_for(&self, message_id: &str) -> Option<gpui::ImageSource> {
        self.videos
            .posters
            .get(message_id)
            .map(|poster| poster.image.clone())
    }

    pub fn apply_video_poster(
        &mut self,
        message_id: String,
        image: gpui::ImageSource,
        cx: &mut Context<Self>,
    ) {
        self.videos.requests.remove(&message_id);
        self.videos.posters.shift_remove(&message_id);
        self.videos.posters.insert(
            message_id.clone(),
            VideoPoster {
                image,
                verified: Default::default(),
                validation: None,
            },
        );
        self.validate_poster_previews(&message_id, cx);
        self.trim_video_posters(MAX_VIDEO_POSTERS);
        cx.notify();
    }

    fn validate_poster_previews(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.videos.posters.contains_key(id) {
            return;
        }
        let inline = self
            .active_jid
            .as_deref()
            .and_then(|jid| self.media_message(jid, id))
            .and_then(|row| row.media.as_ref())
            .map(|m| &m.data);
        let mut verified = smallvec::SmallVec::<[std::sync::Weak<Vec<u8>>; 2]>::new();
        let mut cold = smallvec::SmallVec::<[std::sync::Weak<Vec<u8>>; 2]>::new();
        for bytes in [self.downloaded_media.get(id), inline]
            .into_iter()
            .flatten()
        {
            if crate::platform::picker::previewable_image_mime(bytes).is_none() {
                continue;
            }
            let weak = Arc::downgrade(bytes);
            if crate::utils::cached_photo_buffer(bytes).is_some()
                || self.videos.posters[id]
                    .verified
                    .iter()
                    .any(|w| w.ptr_eq(&weak))
            {
                verified.push(weak);
            } else {
                cold.push(weak);
            }
        }
        let poster = self.videos.posters.get_mut(id).unwrap();
        poster.verified = verified;
        let id = id.to_owned();
        poster.validation = (!cold.is_empty()).then(|| {
            cx.spawn(async move |this, cx| {
                let valid = cx
                    .background_spawn(async move {
                        cold.retain(|w| {
                            w.upgrade()
                                .is_some_and(|bytes| crate::utils::decodable_preview(&bytes))
                        });
                        cold
                    })
                    .await;
                if !valid.is_empty() {
                    let _ = this.update(cx, |tl, cx| {
                        if let Some(poster) = tl.videos.posters.get_mut(&id) {
                            poster.verified.extend(valid);
                            cx.notify();
                        }
                    });
                }
            })
        });
    }

    pub fn note_video_opened(&mut self, id: &str) {
        self.videos.last_viewed = Some(id.to_owned());
    }

    pub fn last_viewed_video(&self) -> Option<&str> {
        self.videos.last_viewed.as_deref()
    }

    #[cfg(test)]
    pub(crate) fn request_sequence(&self) -> u64 {
        self.request_seq
    }

    pub(crate) fn poster_priority(&self, row: &ChatMessage) -> PosterPriority {
        let viewed = self.last_viewed_video() == Some(row.id.as_str());
        if !viewed
            && row
                .album
                .as_ref()
                .is_some_and(|a| a.parent_album_id.is_some())
        {
            return PosterPriority::Inactive;
        }
        let alternate = self.video_preview_with(
            row,
            crate::utils::cached_photo_buffer,
            crate::session::get_avatar_image,
        );
        if alternate.is_some() {
            PosterPriority::Replaceable
        } else if self.videos.posters.get(&row.id).is_some_and(|poster| {
            [
                self.downloaded_media.get(&row.id),
                row.media.as_ref().map(|m| &m.data),
            ]
            .into_iter()
            .flatten()
            .any(|bytes| {
                poster
                    .verified
                    .iter()
                    .any(|proof| proof.as_ptr() == Arc::as_ptr(bytes))
            })
        }) {
            PosterPriority::Verified
        } else if viewed {
            PosterPriority::Viewed
        } else {
            PosterPriority::Recent
        }
    }

    pub fn video_preview(
        &self,
        row: &ChatMessage,
        lookup: impl Fn(&str) -> Option<gpui::ImageSource>,
    ) -> Option<gpui::ImageSource> {
        self.video_preview_with(row, crate::utils::decode_photo_buffer, lookup)
    }

    fn video_preview_with(
        &self,
        row: &ChatMessage,
        decode: impl Fn(&[u8]) -> Option<gpui::ImageSource>,
        lookup: impl Fn(&str) -> Option<gpui::ImageSource>,
    ) -> Option<gpui::ImageSource> {
        let media = row.media.as_ref()?;
        let image = |bytes: &[u8]| {
            crate::platform::picker::previewable_image_mime(bytes)?;
            decode(bytes)
        };
        self.downloaded_media
            .get(&row.id)
            .and_then(|bytes| image(bytes))
            .or_else(|| image(&media.data))
            .or_else(|| {
                [
                    media.preview_cache_key.as_deref(),
                    media.cache_key.as_deref(),
                ]
                .into_iter()
                .flatten()
                .find_map(lookup)
            })
    }

    fn trim_video_posters(&mut self, limit: usize) {
        if self.videos.posters.len() <= limit {
            return;
        }
        let active = self
            .active_jid
            .as_ref()
            .and_then(|jid| self.messages.get(jid))
            .map_or(&[][..], Vec::as_slice);
        // Keep the most recently opened gallery video ahead of background
        // work. Completion order can be the reverse of message order.
        let mut priority = [(PosterPriority::Inactive, 0); MAX_VIDEO_POSTERS + 1];
        let last = self.videos.posters.len() - 1;
        priority[last] = (PosterPriority::Viewed, 0);
        let (older, recent) = active.split_at(active.len().saturating_sub(AUTO_DOWNLOAD_WINDOW));
        let mut viewed = self.last_viewed_video();
        for (i, row) in recent.iter().rev().enumerate() {
            if viewed == Some(row.id.as_str()) {
                viewed = None;
            }
            if let Some(slot) = self.videos.posters.get_index_of(&row.id) {
                priority[slot] = (self.poster_priority(row), AUTO_DOWNLOAD_WINDOW - i);
            }
        }
        if let Some(id) = viewed
            && let Some(slot) = self.videos.posters.get_index_of(id)
        {
            let rank = older
                .iter()
                .rev()
                .find(|row| row.id == id)
                .map_or(PosterPriority::Viewed, |row| self.poster_priority(row));
            priority[slot] = (rank, 0);
        }
        while self.videos.posters.len() > limit {
            let len = self.videos.posters.len();
            let oldest = (0..len).min_by_key(|&i| priority[i]).unwrap_or(0);
            let Some((id, _)) = self.videos.posters.shift_remove_index(oldest) else {
                break;
            };
            // A redundant poster can become necessary again if the other
            // cache evicts its copy. Memory pressure still suppresses refills.
            if limit < MAX_VIDEO_POSTERS || priority[oldest].0 == PosterPriority::Inactive {
                self.videos
                    .requests
                    .entry(id)
                    .or_insert(PosterRequest::Deferred);
            }
            priority.copy_within(oldest + 1..len, oldest);
        }
    }

    pub fn needs_video_poster(&self, message_id: &str) -> bool {
        !self.videos.posters.contains_key(message_id)
            && !self.videos.requests.contains_key(message_id)
    }

    pub fn video_poster_pending(&self, id: &str) -> bool {
        matches!(
            self.videos.requests.get(id),
            Some(PosterRequest::Pending(_))
        )
    }

    pub fn mark_video_poster_requested(&mut self, message_id: &str) -> u64 {
        let request = self.next_request();
        self.videos
            .requests
            .insert(message_id.to_owned(), PosterRequest::Pending(request));
        request
    }

    pub fn poster_is_current(&self, id: &str, request: u64) -> bool {
        self.videos.requests.get(id) == Some(&PosterRequest::Pending(request))
    }

    pub fn cancel_video_poster(&mut self, id: &str, request: u64) {
        if self.poster_is_current(id, request) {
            self.videos.requests.remove(id);
        }
    }

    pub fn retry_video_posters(&mut self, cx: &mut Context<Self>) {
        // A suspended tab may report the timeout after focus has returned.
        self.poster_retry_through = self.request_seq;
        let before = self.videos.requests.len();
        self.videos
            .requests
            .retain(|_, state| *state != PosterRequest::Deferred);
        if before != self.videos.requests.len() {
            cx.notify();
        }
    }

    pub fn finish_video_poster(
        &mut self,
        message_id: String,
        request: u64,
        image: Option<gpui::ImageSource>,
        cx: &mut Context<Self>,
    ) {
        if !self.poster_is_current(&message_id, request) {
            return;
        }
        if let Some(image) = image {
            self.apply_video_poster(message_id, image, cx);
        } else {
            if request <= self.poster_retry_through {
                self.videos.requests.remove(&message_id);
            } else {
                self.videos
                    .requests
                    .insert(message_id, PosterRequest::Deferred);
            }
            cx.notify();
        }
    }

    pub fn apply_media_downloaded(
        &mut self,
        message_id: String,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) {
        self.requested_downloads.remove(&message_id);
        self.downloading_media.remove(&message_id);
        self.downloaded_media.shift_remove(&message_id);
        self.settle_download(&message_id, DownloadOutcome::Loaded);
        cx.emit(PreviewChanged);
        self.downloaded_media.insert(message_id.clone(), bytes);
        self.validate_poster_previews(&message_id, cx);
        evict_byte_map(
            &mut self.downloaded_media,
            MAX_DOWNLOADED_MEDIA_BYTES,
            MAX_DOWNLOADED_MEDIA_ENTRIES,
        );
        cx.notify();
    }

    pub fn memory_stats(&self) -> TimelineMemoryStats {
        TimelineMemoryStats {
            chats: self.messages.len(),
            messages: self.messages.values().map(Vec::len).sum(),
            dl_media_count: self.downloaded_media.len(),
            dl_media_bytes: self.downloaded_media.values().map(|b| b.len() as u64).sum(),
            dl_video_count: self.videos.payloads.len(),
            dl_video_bytes: self.videos.payloads.values().map(|b| b.len() as u64).sum(),
            dl_audio_count: self.downloaded_audio.len(),
            dl_audio_bytes: self.downloaded_audio.values().map(|b| b.len() as u64).sum(),
            video_posters: self.videos.posters.len(),
        }
    }

    /// Aggressively trim resident media & inactive chat histories under memory pressure.
    /// Returns `true` only when entries were actually removed.
    pub fn trim_for_memory_pressure(&mut self, cx: &mut Context<Self>) -> bool {
        let active = self.active_jid.clone();
        let before = self.memory_stats();
        self.videos.payloads.clear();
        evict_byte_map(&mut self.downloaded_media, 2 * 1024 * 1024, 16);
        evict_byte_map(&mut self.downloaded_audio, 512 * 1024, 4);
        self.trim_video_posters(MAX_VIDEO_POSTERS / 2);
        if self.messages.len() > MAX_LOADED_CHATS {
            let keys: Vec<String> = self
                .messages
                .keys()
                .filter(|k| Some((*k).as_str()) != active.as_deref())
                .cloned()
                .collect();
            for k in keys {
                if self.messages.len() <= MAX_LOADED_CHATS {
                    break;
                }
                self.messages.remove(&k);
                self.cursors.remove(&k);
            }
        }
        for (k, list) in &mut self.messages {
            if Some(k.as_str()) != active.as_deref() && list.len() > MAX_INACTIVE_CHAT_MESSAGES {
                let drop_n = list.len() - MAX_INACTIVE_CHAT_MESSAGES;
                list.drain(..drop_n);
                self.cursors.remove(k);
            }
        }
        let after = self.memory_stats();
        let changed = after.chats != before.chats
            || after.messages != before.messages
            || after.dl_media_count != before.dl_media_count
            || after.dl_video_count != before.dl_video_count
            || after.dl_audio_count != before.dl_audio_count
            || after.video_posters != before.video_posters;
        if changed {
            cx.notify();
        }
        changed
    }

    fn settle_download(&mut self, id: &str, outcome: DownloadOutcome) {
        self.settled_media.shift_remove(id);
        self.settled_media.insert(id.into(), outcome);
        if self.settled_media.len() > 256 {
            self.settled_media.shift_remove_index(0);
        }
    }

    pub fn media_failed(&self, id: &str) -> bool {
        matches!(self.settled_media.get(id), Some(DownloadOutcome::Failed(_)))
    }

    pub fn needs_viewer_download(&self, message_id: &str) -> bool {
        !self.downloaded_media.contains_key(message_id)
            && !self.requested_downloads.contains(message_id)
            && !self.media_failed(message_id)
    }

    pub fn needs_media_download(&self, message_id: &str) -> bool {
        self.needs_viewer_download(message_id) && !self.settled_media.contains_key(message_id)
    }

    pub fn sticker_pack(&self, jid: &str, id: &str) -> Option<&oxidezap_core::StickerPackContent> {
        self.messages
            .get(jid)?
            .iter()
            .find(|m| m.id == id && !m.revoked && m.view_once.is_none())?
            .sticker_pack
            .as_ref()
    }

    pub fn viewer_message(&self, jid: &str, id: &str) -> Option<&Arc<ChatMessage>> {
        let mut candidates = self
            .messages
            .get(jid)?
            .iter()
            .filter(|m| m.id == id && !m.revoked);
        let row = candidates.next()?;
        // Group message IDs are scoped by author. The viewer only has an ID,
        // so refuse an ambiguous tap that could reveal another sender's row.
        if candidates.any(|m| row.view_once.is_some() || m.view_once.is_some()) {
            return None;
        }
        row.view_once
            .map_or_else(|| row.media.is_some(), |once| once.available)
            .then_some(row)
    }

    pub fn media_message(&self, jid: &str, id: &str) -> Option<&Arc<ChatMessage>> {
        self.messages
            .get(jid)?
            .iter()
            .find(|m| m.id == id && !m.revoked && m.media.is_some())
    }

    pub fn mark_media_download_requested(&mut self, message_id: &str) {
        self.settled_media.shift_remove(message_id);
        self.requested_downloads.insert(message_id.to_string());
    }

    pub fn is_downloading_media(&self, message_id: &str) -> bool {
        self.downloading_media.contains(message_id)
    }

    pub fn set_media_downloading(
        &mut self,
        message_id: &str,
        downloading: bool,
        cx: &mut Context<Self>,
    ) {
        let changed = if downloading {
            self.downloading_media.insert(message_id.to_string())
        } else {
            self.downloading_media.remove(message_id)
        };
        if changed {
            cx.notify();
        }
    }

    pub fn download_epoch(&self) -> u64 {
        self.download_epoch
    }

    pub fn retry_deferred_downloads(&mut self, cx: &mut Context<Self>) {
        self.retry_video_posters(cx);
        self.download_epoch = self.download_epoch.wrapping_add(1);
        let before = self.settled_media.len();
        self.settled_media
            .retain(|_, outcome| *outcome != DownloadOutcome::Failed(DownloadFailure::Transient));
        if before != self.settled_media.len() {
            cx.emit(PreviewChanged);
            cx.notify();
        }
    }

    pub fn fail_media_download(
        &mut self,
        message_id: &str,
        kind: DownloadFailure,
        epoch: u64,
        cx: &mut Context<Self>,
    ) {
        self.requested_downloads.remove(message_id);
        self.downloading_media.remove(message_id);
        if kind == DownloadFailure::Transient && epoch != self.download_epoch {
            // The replacement connection is already up. Waiting for another
            // reconnect would leave a late failure stuck for the whole session.
            cx.emit(PreviewChanged);
        } else {
            self.settle_download(message_id, DownloadOutcome::Failed(kind));
        }
        cx.notify();
    }

    pub fn has_loaded_chat(&self, jid: &str) -> bool {
        self.cursors.contains_key(jid)
    }

    pub fn has_unread_incoming(&self, jid: &str) -> bool {
        self.messages
            .get(jid)
            .is_some_and(|list| list.iter().any(|m| m.is_unread_incoming()))
    }

    pub fn newest_message_id(&self, jid: &str) -> Option<String> {
        let list = self.messages.get(jid)?;
        list.iter()
            .rev()
            .find(|m| !m.is_from_me && !m.id.starts_with("local-"))
            .or_else(|| list.iter().rev().find(|m| !m.id.starts_with("local-")))
            .map(|m| m.id.clone())
    }

    pub fn acknowledge_visible_read(
        &mut self,
        jid: &str,
        keys: &[oxidezap_core::VisibleMessage],
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(jid) else {
            return;
        };
        let mut changed = false;
        for row in bucket {
            if row.is_unread_incoming()
                && keys
                    .iter()
                    .any(|key| key.id == row.id && key.sender == row.sender)
            {
                Arc::make_mut(row).is_read = true;
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub fn apply_event_responses(
        &mut self,
        jid: &str,
        id: &str,
        rsvps: Vec<oxidezap_core::EventRsvpEntry>,
        mine: Option<oxidezap_core::EventRsvpStatus>,
        cx: &mut Context<Self>,
    ) {
        if let Some(row) = self
            .messages
            .get_mut(jid)
            .and_then(|msgs| msgs.iter_mut().find(|m| m.id == id && !m.revoked))
            && let Some(event) = Arc::make_mut(row).event.as_mut()
        {
            event.rsvps = rsvps;
            event.my_rsvp = mine;
            cx.notify();
        }
    }
    pub fn apply_poll_votes_updated(
        &mut self,
        chat_jid: &str,
        poll_id: &str,
        option_votes: Vec<oxidezap_core::PollOptionVotes>,
        my_votes: Vec<u32>,
        my_voted: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == poll_id) {
            let mut updated = (**slot).clone();
            if let Some(poll) = updated.poll.as_mut() {
                poll.option_votes = option_votes;
                poll.my_votes = my_votes;
                poll.my_voted = my_voted;
                *slot = Arc::new(updated);
                cx.notify();
            }
        }
    }

    pub fn apply_optimistic_poll_vote(
        &mut self,
        chat_jid: &str,
        poll_id: &str,
        selected: Vec<u32>,
        self_voter: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == poll_id) {
            let mut updated = (**slot).clone();
            if let Some(poll) = updated.poll.as_mut() {
                let len = poll.options.len();
                if poll.option_votes.len() < len {
                    poll.option_votes
                        .resize_with(len, oxidezap_core::PollOptionVotes::default);
                }
                for opt in &mut poll.option_votes {
                    opt.voters.retain(|v| v != self_voter && v != "me");
                    opt.count = opt.voters.len() as u32;
                }
                for &idx in &selected {
                    if let Some(opt) = poll.option_votes.get_mut(idx as usize) {
                        opt.voters.push(self_voter.to_string());
                        opt.count = opt.voters.len() as u32;
                    }
                }
                poll.my_voted = !selected.is_empty();
                poll.my_votes = selected;
                *slot = Arc::new(updated);
                cx.notify();
            }
        }
    }

    pub fn apply_message_revoked(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        author: Option<&oxidezap_core::RevokeAuthor>,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        let mut matches = bucket.iter_mut().filter(|m| {
            m.id == message_id && author.is_none_or(|a| a.matches(m.is_from_me, &m.sender))
        });
        if let Some(slot) = matches.next()
            && (author.is_some() || matches.next().is_none())
        {
            self.videos.forget(message_id);
            Arc::make_mut(slot).mark_revoked();
            cx.notify();
        }
    }

    pub fn set_draft(&mut self, jid: &str, text: String, cx: &mut Context<Self>) {
        if text.is_empty() {
            if self.drafts.remove(jid).is_some() {
                cx.notify();
            }
        } else if self.draft_for(jid) != text {
            self.drafts.insert(jid.to_string(), text);
            cx.notify();
        }
    }

    /// Open a conversation; returns `true` when the store needs its first page
    /// fetched from the daemon.
    pub fn open_chat(&mut self, jid: String, cx: &mut Context<Self>) -> bool {
        if self.active_jid.as_deref() != Some(&jid) {
            self.settled_media.clear();
            self.videos.last_viewed = None;
            self.retry_video_posters(cx);
        }
        self.active_jid = Some(jid.clone());
        let needs_initial_load = !self.has_loaded_chat(&jid);
        if needs_initial_load {
            self.loading_jid = Some(jid);
        }
        cx.notify();
        needs_initial_load
    }

    /// Prepare to load an older page for `jid`; returns the cursor to send.
    pub fn begin_load_older(&mut self, jid: &str, cx: &mut Context<Self>) -> Option<PageCursor> {
        if self.loading_jid.as_deref() == Some(jid) {
            return None;
        }
        let cursor = self.cursors.get(jid)?.clone()?;
        self.loading_jid = Some(jid.to_string());
        cx.notify();
        Some(cursor)
    }

    fn next_request(&mut self) -> u64 {
        self.request_seq = self
            .request_seq
            .checked_add(1)
            .expect("request sequence exhausted");
        self.request_seq
    }

    pub fn request_page(&mut self, jid: &str) -> u64 {
        let generation = self.next_request();
        self.pending_pages.insert(jid.into(), generation);
        generation
    }

    pub fn accept_page(&mut self, jid: &str, generation: u64) -> bool {
        if self.pending_pages.get(jid) != Some(&generation) {
            return false;
        }
        self.pending_pages.remove(jid);
        true
    }

    pub fn begin_removal(&mut self, jid: &str) -> Option<u64> {
        if self.removals.contains_key(jid) {
            return None;
        }
        let generation = self.next_request();
        self.removals.insert(
            jid.into(),
            PendingRemoval {
                generation,
                arrivals: HashSet::new(),
            },
        );
        Some(generation)
    }

    pub fn finish_removal(
        &mut self,
        jid: &str,
        generation: u64,
        success: Option<HistoryRemoval>,
        cx: &mut Context<Self>,
    ) -> bool {
        if self
            .removals
            .get(jid)
            .is_none_or(|r| r.generation != generation)
        {
            return false;
        }
        let pending = self.removals.remove(jid).unwrap();
        let Some(removal) = success else { return false };
        self.pending_pages.remove(jid);
        self.cursors.remove(jid);
        self.reply_targets.remove(jid);
        if let Some(rows) = self.messages.get_mut(jid) {
            rows.retain(|m| {
                let keep = (matches!(removal, HistoryRemoval::Clear) && m.starred)
                    || (!pending.arrivals.is_empty()
                        && pending.arrivals.contains(&RowKey::new(jid, m)));
                if !keep && m.media.is_some() {
                    self.videos.forget(&m.id);
                }
                keep
            });
            if rows.is_empty() {
                self.messages.remove(jid);
            }
        }
        self.finish_page_lost(jid, cx);
        cx.notify();
        true
    }

    pub fn abandon_pages(&mut self, cx: &mut Context<Self>) {
        self.pending_pages.clear();
        if self.loading_jid.take().is_some() {
            cx.notify();
        }
    }

    pub fn finish_page_lost(&mut self, jid: &str, cx: &mut Context<Self>) {
        if self.loading_jid.as_deref() == Some(jid) {
            self.loading_jid = None;
            cx.notify();
        }
    }

    pub fn apply_messages_page(
        &mut self,
        jid: String,
        incoming: Vec<ChatMessage>,
        next: Option<PageCursor>,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.messages.entry(jid.clone()).or_default();
        let mut by_id: HashMap<RowKey, usize> = bucket
            .iter()
            .enumerate()
            .map(|(i, m)| (RowKey::new(&jid, m), i))
            .collect();

        for message in incoming {
            let key = RowKey::new(&jid, &message);
            if let Some(&idx) = by_id.get(&key) {
                merge_row(&mut bucket[idx], message, &mut self.videos);
            } else {
                by_id.insert(key, bucket.len());
                bucket.push(Arc::new(message));
            }
        }
        bucket.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
        self.cursors.insert(jid.clone(), next);
        if self.loading_jid.as_deref() == Some(jid.as_str()) {
            self.loading_jid = None;
        }
        cx.notify();
    }

    /// Fold a history reload's rows into timelines already loaded.
    ///
    /// A store change (a scheduled post failing, a reveal, a cancel)
    /// reaches the front end as a reload carrying each chat's newest
    /// rows; without this, a bubble already on screen keeps the state
    /// it was drawn with until the chat is reopened. Only rows already
    /// loaded are merged — the reload's attach floor is not a page,
    /// and inserting it would invent timeline the person never asked
    /// for and disturb its cursor.
    pub fn apply_history_refresh(&mut self, chats: &[oxidezap_core::Chat], cx: &mut Context<Self>) {
        let mut changed = false;
        for chat in chats {
            let Some(bucket) = self.messages.get_mut(&chat.jid) else {
                continue;
            };
            if bucket.is_empty() {
                continue;
            }
            let scoped = RowKey::scoped(&chat.jid);
            let mut bucket_changed = false;
            for message in &chat.messages {
                if let Some(existing) = bucket.iter_mut().find(|m| {
                    m.id == message.id
                        && RowKey::author(scoped, m) == RowKey::author(scoped, message)
                }) {
                    merge_row(existing, message.clone(), &mut self.videos);
                    bucket_changed = true;
                }
            }
            if bucket_changed {
                // A reveal moves its row to the reveal time; the bucket
                // keeps the order every other path maintains.
                bucket.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
                changed = true;
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub fn apply_message_received(
        &mut self,
        chat_jid: String,
        message: ChatMessage,
        cx: &mut Context<Self>,
    ) {
        let pending = self.removals.get_mut(&chat_jid);
        let scoped = RowKey::scoped(&chat_jid);
        let bucket = self.messages.entry(chat_jid).or_default();
        if let Some(existing) = bucket.iter_mut().find(|m| {
            m.id == message.id && RowKey::author(scoped, m) == RowKey::author(scoped, &message)
        }) {
            merge_row(existing, message, &mut self.videos);
        } else {
            if let Some(pending) = pending {
                pending.arrivals.insert(RowKey {
                    id: message.id.clone(),
                    author: RowKey::author(scoped, &message),
                });
            }
            bucket.push(Arc::new(message));
            bucket.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
        }
        cx.notify();
    }

    /// Record an optimistic outgoing bubble and return its local ID.
    pub fn push_optimistic_text(
        &mut self,
        chat_jid: &str,
        text: &str,
        quoted: Option<QuotedMessage>,
        cx: &mut Context<Self>,
    ) -> (String, chrono::DateTime<chrono::Utc>) {
        let local_id = format!("local-{}", self.local_seq);
        self.local_seq = self.local_seq.wrapping_add(1);
        let now = oxidezap_core::time::now_utc();

        let mut msg = ChatMessage::new_outgoing(local_id.clone(), text.to_string());
        msg.timestamp = now;
        msg.status = MessageStatus::Pending;
        msg.quoted = quoted;

        let bucket = self.messages.entry(chat_jid.to_string()).or_default();
        bucket.push(Arc::new(msg));
        if let Some(pending) = self.removals.get_mut(chat_jid) {
            pending.arrivals.insert(RowKey {
                id: local_id.clone(),
                author: None,
            });
        }
        self.drafts.remove(chat_jid);
        self.reply_targets.remove(chat_jid);
        cx.notify();
        (local_id, now)
    }

    pub fn apply_reaction_received(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        (author, alternate): (Option<&str>, Option<&str>),
        sender: &str,
        emoji: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| {
            m.id == message_id
                && (m.accepts_reaction(author)
                    || alternate.is_some_and(|alias| {
                        !alias.is_empty() && !m.is_from_me && m.accepts_reaction(Some(alias))
                    }))
        }) {
            let msg = Arc::make_mut(slot);
            let account = cx
                .try_global::<super::AppStores>()
                .and_then(|stores| stores.session.read(cx).account());
            if own_reactor(sender, account) {
                for user in msg.reactions.values_mut().flatten() {
                    if user != sender && own_reactor(user, account) {
                        sender.clone_into(user);
                    }
                }
            }
            msg.add_reaction(emoji.to_owned(), sender.to_owned());
            cx.notify();
        }
    }

    pub fn apply_message_starred(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        starred: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == message_id) {
            let mut updated = (**slot).clone();
            updated.starred = starred;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_message_edited(
        &mut self,
        chat_jid: &str,
        message_id: &str,
        new_content: String,
        cx: &mut Context<Self>,
    ) {
        let bucket = if self.messages.contains_key(chat_jid) {
            self.messages.get_mut(chat_jid)
        } else {
            let bare = crate::stores::chats::bare_jid(chat_jid);
            self.messages
                .iter_mut()
                .find(|(k, _)| crate::stores::chats::bare_jid(k) == bare)
                .map(|(_, v)| v)
        };
        let Some(bucket) = bucket else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == message_id)
            && slot.view_once.is_none()
            && slot.content != new_content
        {
            let mut updated = (**slot).clone();
            updated.content = new_content.clone();
            updated.edited = true;
            if let Some(media) = updated.media.as_mut()
                && media.caption.is_some()
            {
                media.caption = Some(new_content);
            }
            updated.is_text = updated.media.is_none();
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_system_notice(
        &mut self,
        chat_jid: &str,
        notice_id: &str,
        at: chrono::DateTime<chrono::Utc>,
        notice: SystemNotice,
        cx: &mut Context<Self>,
    ) {
        let bucket = self.messages.entry(chat_jid.to_string()).or_default();
        if bucket.iter().any(|m| m.id == notice_id) {
            return;
        }
        let mut msg =
            ChatMessage::new_incoming(notice_id.to_string(), String::new(), String::new());
        msg.timestamp = at;
        msg.is_text = false;
        msg.system = Some(notice);
        bucket.push(Arc::new(msg));
        bucket.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
        cx.notify();
    }

    pub fn rename_message_id(
        &mut self,
        chat_jid: &str,
        local_id: &str,
        message_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == local_id) {
            let mut updated = (**slot).clone();
            updated.id = message_id.to_string();
            if let Some(pending) = self.removals.get_mut(chat_jid)
                && pending.arrivals.remove(&RowKey {
                    id: local_id.into(),
                    author: None,
                })
            {
                pending.arrivals.insert(RowKey {
                    id: updated.id.clone(),
                    author: None,
                });
            }
            if updated.status == MessageStatus::Pending {
                updated.status = MessageStatus::Sent;
            }
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn mark_send_failed(&mut self, chat_jid: &str, message_id: &str, cx: &mut Context<Self>) {
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        if let Some(slot) = bucket.iter_mut().find(|m| m.id == message_id) {
            let mut updated = (**slot).clone();
            updated.status = MessageStatus::Failed;
            *slot = Arc::new(updated);
            cx.notify();
        }
    }

    pub fn apply_receipt(
        &mut self,
        chat_jid: &str,
        message_ids: &[String],
        receipt_type: &ReceiptType,
        cx: &mut Context<Self>,
    ) {
        let target = match receipt_type {
            ReceiptType::Read | ReceiptType::ReadSelf | ReceiptType::Played => MessageStatus::Read,
            ReceiptType::Delivered => MessageStatus::Delivered,
            _ => return,
        };
        let Some(bucket) = self.messages.get_mut(chat_jid) else {
            return;
        };
        let mut changed = false;
        for slot in bucket.iter_mut() {
            if slot.is_from_me && message_ids.iter().any(|id| id == &slot.id) {
                let advance = matches!(
                    (slot.status, target),
                    (MessageStatus::Pending, _)
                        | (
                            MessageStatus::Sent,
                            MessageStatus::Delivered | MessageStatus::Read
                        )
                        | (MessageStatus::Delivered, MessageStatus::Read)
                );
                if advance {
                    let mut updated = (**slot).clone();
                    updated.status = target;
                    if target == MessageStatus::Read {
                        updated.is_read = true;
                    }
                    *slot = Arc::new(updated);
                    changed = true;
                }
            }
        }
        if changed {
            cx.notify();
        }
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.active_jid = None;
        self.messages.clear();
        self.cursors.clear();
        self.pending_pages.clear();
        self.removals.clear();
        self.loading_jid = None;
        self.drafts.clear();
        self.reply_targets.clear();
        self.downloaded_media.clear();
        self.videos = VideoCache::default();
        self.downloaded_audio.clear();
        self.settled_media.clear();
        self.requested_downloads.clear();
        self.downloading_media.clear();
        cx.notify();
    }

    #[cfg(test)]
    pub(crate) fn set_test_messages(
        &mut self,
        jid: &str,
        messages: Vec<ChatMessage>,
        cx: &mut Context<Self>,
    ) {
        self.messages.insert(
            jid.to_string(),
            messages.into_iter().map(Arc::new).collect(),
        );
        self.loading_jid = None;
        cx.notify();
    }
}

impl Default for TimelineStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::fixtures;

    #[gpui::test]
    fn the_media_hub_snapshot_excludes_own_pending_scheduled_rows(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            let mut pending = fixtures::message("sched", jid, "https://example.com later");
            pending.is_from_me = true;
            pending.scheduled = Some(oxidezap_core::ScheduledContent {
                reveal_key_id: Some("key".into()),
                scheduled_at_ms: Some(1_700_003_600_000),
            });
            let posted = fixtures::message("posted", jid, "https://example.com now");
            tl.set_test_messages(jid, vec![pending, posted], cx);
            // Own pending rows stay in the conversation, where they can
            // be cancelled…
            assert_eq!(tl.messages_for(jid).len(), 2);
            // …but the media hub must not copy their text into its
            // searchable links before they post.
            let snapshot = tl.all_messages_snapshot();
            assert_eq!(snapshot.len(), 1);
            assert_eq!(snapshot[0].message.id, "posted");
        });
    }

    #[gpui::test]
    fn a_history_refresh_updates_loaded_rows_without_inserting_new_ones(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            let mut pending = fixtures::outgoing("sched", "later");
            pending.scheduled = Some(oxidezap_core::ScheduledContent {
                reveal_key_id: Some("key".into()),
                scheduled_at_ms: Some(1_700_003_600_000),
            });
            tl.set_test_messages(jid, vec![pending], cx);

            // The store's verdict arrives as a reload row: failed, no
            // longer scheduled. The loaded bubble must take it, and
            // the reload's other rows must not join the timeline.
            let mut failed = fixtures::outgoing("sched", "later");
            failed.status = MessageStatus::Failed;
            let mut chat = oxidezap_core::Chat::new(jid.into());
            chat.messages = vec![failed, fixtures::message("other", jid, "hi")];
            tl.apply_history_refresh(&[chat], cx);

            let rows = tl.messages_for(jid);
            assert_eq!(rows.len(), 1);
            assert!(rows[0].scheduled.is_none());
            assert_eq!(rows[0].status, MessageStatus::Failed);
        });
    }

    #[gpui::test]
    fn a_repaired_peer_scheduled_row_becomes_visible(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            // A peer's pending envelope: sealed, so not drawn.
            let mut pending = fixtures::message("sched", jid, "");
            pending.scheduled = Some(oxidezap_core::ScheduledContent {
                reveal_key_id: Some("key".into()),
                scheduled_at_ms: None,
            });
            tl.set_test_messages(jid, vec![pending], cx);
            assert!(tl.messages_for(jid).is_empty());

            // The posted history copy repairs the row in the store; the
            // reload carries it back with its text and no schedule.
            let posted = fixtures::message("sched", jid, "hey");
            let mut chat = oxidezap_core::Chat::new(jid.into());
            chat.messages = vec![posted];
            tl.apply_history_refresh(&[chat], cx);

            let rows = tl.messages_for(jid);
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].content, "hey");
            assert!(rows[0].scheduled.is_none());
        });
    }

    #[gpui::test]
    fn delayed_revocations_invalidate_video_work_but_keep_surviving_rows(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            let video = |id| {
                let mut row = fixtures::message(id, jid, "");
                row.media = Some(fixtures::media(oxidezap_core::MediaType::Video));
                row
            };
            let mut kept = video("star");
            kept.starred = true;
            tl.set_test_messages(jid, vec![kept, video("revoked"), video("page")], cx);
            let star = tl.mark_video_poster_requested("star");
            let live = tl.mark_video_poster_requested("revoked");
            let page = tl.mark_video_poster_requested("page");
            let mut incoming = video("revoked");
            incoming.mark_revoked();
            tl.apply_message_received(jid.into(), incoming, cx);
            let mut gone = video("page");
            gone.mark_revoked();
            tl.apply_messages_page(jid.into(), vec![gone], None, cx);
            assert!(!tl.poster_is_current("revoked", live));
            assert!(!tl.poster_is_current("page", page));
            let request = tl.begin_removal(jid).unwrap();
            tl.apply_message_received(jid.into(), video("new"), cx);
            let new = tl.mark_video_poster_requested("new");
            tl.finish_removal(jid, request, Some(HistoryRemoval::Clear), cx);
            assert!(tl.poster_is_current("star", star));
            assert!(tl.poster_is_current("new", new));
        });
    }

    #[gpui::test]
    fn removed_video_cannot_displace_a_live_poster(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            for i in 0..MAX_VIDEO_POSTERS {
                tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("live"), cx);
            }
            let jid = fixtures::PEER;
            for removal in [
                None,
                Some(HistoryRemoval::Clear),
                Some(HistoryRemoval::Delete),
            ] {
                let mut video = fixtures::message("gone", jid, "");
                video.media = Some(fixtures::media(oxidezap_core::MediaType::Video));
                tl.set_test_messages(jid, vec![video], cx);
                let token = tl.mark_video_poster_requested("gone");
                if let Some(removal) = removal {
                    let generation = tl.begin_removal(jid).unwrap();
                    assert!(tl.finish_removal(jid, generation, Some(removal), cx));
                } else {
                    tl.apply_message_revoked(jid, "gone", None, cx);
                }
                tl.finish_video_poster(
                    "gone".into(),
                    token,
                    Some(gpui::ImageSource::from("late")),
                    cx,
                );
                assert!(tl.video_poster_for("0").is_some());
                assert!(tl.video_poster_for("gone").is_none());
            }
        });
    }

    #[gpui::test]
    fn late_poster_completions_keep_the_most_recent_chat_videos(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            tl.open_chat(jid.into(), cx);
            let count = MAX_VIDEO_POSTERS;
            let rows = (0..=count + 1)
                .map(|i| {
                    let mut row = fixtures::message(&i.to_string(), jid, "");
                    row.media = Some(fixtures::media(oxidezap_core::MediaType::Video));
                    row
                })
                .collect();
            tl.set_test_messages(jid, rows, cx);
            for i in (1..=count).rev().chain([count + 1, 0]) {
                tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("video"), cx);
            }
            assert_eq!(tl.memory_stats().video_posters, count);
            for i in 2..=count + 1 {
                assert!(tl.video_poster_for(&i.to_string()).is_some(), "lost {i}");
            }
        });
    }

    #[gpui::test]
    fn old_gallery_poster_with_a_preview_yields_to_recent_videos(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(crate::stores::generate_qr_png("gallery fallback").unwrap());
        crate::utils::predecode_photo_buffer_sync(&preview);
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            rows[0].media.as_mut().unwrap().data = preview;
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
            tl.note_video_opened("0");
            tl.apply_video_poster("0".into(), gpui::ImageSource::from("old"), cx);
            assert!(tl.video_poster_for("0").is_none());
            assert!(tl.video_poster_for("3").is_some());
        });
    }

    fn poster_rows() -> Vec<ChatMessage> {
        (0..=AUTO_DOWNLOAD_WINDOW)
            .map(|i| {
                let mut row = fixtures::message(&i.to_string(), fixtures::PEER, "");
                let mut media = fixtures::media(oxidezap_core::MediaType::Video);
                media.cache_key = Some(i.to_string());
                row.media = Some(media);
                row
            })
            .collect()
    }

    fn fill_recent_posters(tl: &mut TimelineStore, cx: &mut Context<TimelineStore>) {
        for i in (0..=AUTO_DOWNLOAD_WINDOW).rev().take(MAX_VIDEO_POSTERS) {
            tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("recent"), cx);
        }
    }

    #[gpui::test]
    fn a_cold_embedded_preview_keeps_an_irreplaceable_poster(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(crate::stores::generate_qr_png("cold on admission").unwrap());
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            let first = AUTO_DOWNLOAD_WINDOW + 1 - MAX_VIDEO_POSTERS;
            rows[first].media.as_mut().unwrap().cache_key = None;
            let media = rows.last_mut().unwrap().media.as_mut().unwrap();
            media.data = preview.clone();
            media.data_is_preview = true;
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
        });
        cx.run_until_parked();
        store.update(cx, |tl, cx| {
            let first = AUTO_DOWNLOAD_WINDOW + 1 - MAX_VIDEO_POSTERS;
            tl.note_video_opened("0");
            tl.apply_video_poster("0".into(), gpui::ImageSource::from("old"), cx);
            assert!(tl.video_poster_for(&first.to_string()).is_some());
            assert!(tl.video_poster_for("0").is_some());
            #[cfg(not(target_family = "wasm"))]
            assert!(!crate::utils::photo_decode_started(&preview));
        });
    }

    #[gpui::test]
    fn downloaded_thumbnail_remains_verified_after_the_image_cache_releases_it(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(crate::stores::generate_qr_png("downloaded cold").unwrap());
        store.update(cx, |tl, cx| {
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, poster_rows(), cx);
            tl.apply_video_poster("1".into(), gpui::ImageSource::from("video"), cx);
            tl.apply_media_downloaded("1".into(), preview, cx);
        });
        cx.run_until_parked();
        store.read_with(cx, |tl, _| {
            let row = tl.media_message(fixtures::PEER, "1").unwrap();
            assert!(tl.poster_priority(row) == PosterPriority::Verified);
        });
    }

    #[gpui::test]
    fn a_truncated_jpeg_cannot_replace_the_gallery_frame(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(vec![0xff, 0xd8, 0xff, 0xe0, 0, 16]);
        crate::utils::predecode_photo_buffer_sync(&preview);
        assert!(crate::utils::cached_photo_buffer(&preview).is_none());
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            let media = rows[0].media.as_mut().unwrap();
            media.data = preview;
            media.data_is_preview = true;
            media.cache_key = None;
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
            tl.note_video_opened("0");
            tl.apply_video_poster("0".into(), gpui::ImageSource::from("gallery"), cx);
            assert!(tl.video_poster_for("0").is_some());
        });
    }

    #[gpui::test]
    fn a_stale_cache_key_cannot_displace_the_newest_poster(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            for row in &mut rows[..AUTO_DOWNLOAD_WINDOW] {
                row.media.as_mut().unwrap().cache_key = None;
            }
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
            tl.note_video_opened("0");
            tl.apply_video_poster("0".into(), gpui::ImageSource::from("gallery"), cx);
            assert!(
                tl.video_poster_for(&AUTO_DOWNLOAD_WINDOW.to_string())
                    .is_some()
            );
            assert!(tl.video_poster_for("0").is_some());
        });
    }

    #[gpui::test]
    fn losing_a_downloaded_preview_reopens_local_extraction(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(crate::stores::generate_qr_png("downloaded fallback").unwrap());
        crate::utils::predecode_photo_buffer_sync(&preview);
        store.update(cx, |tl, cx| {
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, poster_rows(), cx);
            fill_recent_posters(tl, cx);
            let newest = AUTO_DOWNLOAD_WINDOW.to_string();
            tl.apply_media_downloaded(newest.clone(), preview, cx);
            tl.note_video_opened("0");
            tl.apply_video_poster("0".into(), gpui::ImageSource::from("old"), cx);
            assert!(tl.video_poster_for(&newest).is_none());
            for i in 0..MAX_DOWNLOADED_MEDIA_ENTRIES {
                tl.apply_media_downloaded(format!("other-{i}"), Arc::new(vec![1]), cx);
            }
            assert!(tl.downloaded_media_for(&newest).is_none());
            assert!(tl.needs_video_poster(&newest));
            assert!(!tl.needs_media_download(&newest));
            let token = tl.mark_video_poster_requested(&newest);
            tl.finish_video_poster(
                newest.clone(),
                token,
                Some(gpui::ImageSource::from("recovered")),
                cx,
            );
            assert!(tl.video_poster_for(&newest).is_some());
            assert!(tl.video_poster_for("0").is_some());
            assert_eq!(tl.memory_stats().video_posters, MAX_VIDEO_POSTERS);
        });
    }

    #[gpui::test]
    fn an_album_child_cannot_displace_a_visible_row(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            rows.last_mut().unwrap().album = Some(oxidezap_core::AlbumContent {
                expected_image_count: 0,
                expected_video_count: 0,
                parent_album_id: Some("album".into()),
            });
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
            tl.apply_video_poster("2".into(), gpui::ImageSource::from("visible"), cx);
            assert!(tl.video_poster_for("2").is_some());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn trimming_posters_does_not_enqueue_cold_images(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let preview = Arc::new(crate::stores::generate_qr_png("cold at trim time").unwrap());
        store.update(cx, |tl, cx| {
            let mut rows = poster_rows();
            rows.last_mut().unwrap().media.as_mut().unwrap().data = preview.clone();
            tl.open_chat(fixtures::PEER.into(), cx);
            tl.set_test_messages(fixtures::PEER, rows, cx);
            fill_recent_posters(tl, cx);
            assert!(!crate::utils::photo_decode_started(&preview));
            tl.trim_for_memory_pressure(cx);
            assert_eq!(tl.memory_stats().video_posters, MAX_VIDEO_POSTERS / 2);
            assert!(!crate::utils::photo_decode_started(&preview));
        });
    }

    #[gpui::test]
    fn gallery_priority_survives_late_jobs_but_not_chat_changes(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            let jid = fixtures::PEER;
            tl.open_chat(jid.into(), cx);
            let mut old = fixtures::message("old", jid, "");
            let mut media = fixtures::media(oxidezap_core::MediaType::Video);
            media.data = Arc::new(b"not a thumbnail".to_vec());
            media.data_is_preview = true;
            old.media = Some(media);
            tl.note_video_opened("old");
            assert!(tl.poster_priority(&old) == PosterPriority::Viewed);
            tl.apply_video_poster("old".into(), gpui::ImageSource::from("gallery"), cx);
            let rows: Vec<_> = (0..AUTO_DOWNLOAD_WINDOW)
                .map(|i| {
                    let mut msg = fixtures::message(&i.to_string(), jid, "");
                    msg.media = Some(fixtures::media(oxidezap_core::MediaType::Video));
                    msg
                })
                .collect();
            tl.set_test_messages(jid, rows, cx);
            for i in 0..AUTO_DOWNLOAD_WINDOW {
                tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("late"), cx);
            }
            assert!(tl.video_poster_for("old").is_some());
            assert_eq!(tl.memory_stats().video_posters, MAX_VIDEO_POSTERS);
            tl.open_chat(fixtures::GROUP.into(), cx);
            assert!(tl.poster_priority(&old) == PosterPriority::Recent);
            tl.apply_video_poster("new".into(), gpui::ImageSource::from("new"), cx);
            assert!(tl.video_poster_for("old").is_none());
            tl.note_video_opened("new");
            tl.clear(cx);
            assert!(tl.videos.last_viewed.is_none());
        });
    }

    #[gpui::test]
    fn evicted_posters_do_not_restart_extraction_on_every_render(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |tl, cx| {
            tl.open_chat(fixtures::PEER.into(), cx);
            for i in 0..=MAX_VIDEO_POSTERS {
                tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("live"), cx);
            }
            assert!(tl.video_poster_for("0").is_none());
            assert!(!tl.needs_video_poster("0"));
            tl.open_chat(fixtures::GROUP.into(), cx);
            assert!(tl.needs_video_poster("0"));
        });
    }

    #[gpui::test]
    fn closing_media_only_evicts_its_own_video(cx: &mut gpui::TestAppContext) {
        let timeline = cx.new(|_| TimelineStore::new());
        timeline.update(cx, |t, cx| {
            t.apply_video_downloaded("video".into(), Arc::new(vec![1]), cx);
            t.evict_video("photo", cx);
            assert!(t.downloaded_video_for("video").is_some());
            t.evict_video("video", cx);
            assert!(t.downloaded_video_for("video").is_none());
        });
    }

    #[gpui::test]
    fn reconnect_only_reopens_transient_media_failures(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |s, cx| {
            for (id, kind) in [
                ("sticker", DownloadFailure::Transient),
                ("expired", DownloadFailure::Permanent),
            ] {
                s.mark_media_download_requested(id);
                s.fail_media_download(id, kind, s.download_epoch(), cx);
                assert!(!s.needs_media_download(id));
                assert!(!s.needs_viewer_download(id));
            }
            s.retry_deferred_downloads(cx);
            assert!(s.needs_media_download("sticker"));
            assert!(!s.needs_media_download("expired"));
            s.mark_media_download_requested("sticker");
            let epoch = s.download_epoch();
            s.retry_deferred_downloads(cx);
            assert!(!s.needs_media_download("sticker"));
            s.fail_media_download("sticker", DownloadFailure::Transient, epoch, cx);
            assert!(s.needs_media_download("sticker"));
        });
    }

    #[gpui::test]
    fn failed_priority_download_does_not_requeue_on_redraw(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |s, cx| {
            s.mark_media_download_requested("expired");
            s.set_media_downloading("expired", true, cx);
            s.fail_media_download(
                "expired",
                DownloadFailure::Permanent,
                s.download_epoch(),
                cx,
            );
            assert!(!s.needs_viewer_download("expired"));
            assert!(!s.needs_media_download("expired"));
            assert!(s.needs_viewer_download("other"));
            s.mark_media_download_requested("expired");
            s.apply_media_downloaded("expired".into(), Arc::new(vec![1]), cx);
            s.downloaded_media.clear();
            assert!(s.needs_viewer_download("expired"));
        });
    }

    #[gpui::test]
    fn reopening_an_evicted_status_reloads_once(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |s, cx| {
            s.apply_media_downloaded("status".into(), Arc::new(vec![1]), cx);
            s.downloaded_media.clear();
            assert!(!s.needs_media_download("status"));
            assert!(s.needs_viewer_download("status"));
            s.mark_media_download_requested("status");
            assert!(!s.needs_viewer_download("status"));
        });
    }

    #[gpui::test]
    fn live_arrival_does_not_complete_history(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |t, cx| {
            let jid = fixtures::PEER;
            t.apply_message_received(jid.into(), fixtures::message("live", jid, "hello"), cx);
            assert!(t.open_chat(jid.into(), cx));
            t.apply_messages_page(
                jid.into(),
                vec![fixtures::message("old", jid, "earlier")],
                None,
                cx,
            );
            assert!(!t.open_chat(jid.into(), cx));
            assert_eq!(t.messages_for(jid).len(), 2);
        });
    }

    #[gpui::test]
    fn a_peers_pending_scheduled_message_is_not_drawn_but_ours_is(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |t, cx| {
            let jid = fixtures::PEER;
            let mut peer = fixtures::message("peer-pending", jid, "");
            peer.scheduled = Some(oxidezap_core::ScheduledContent {
                reveal_key_id: Some("peer-key".into()),
                scheduled_at_ms: None,
            });
            let mut own = fixtures::outgoing("own-pending", "later");
            own.scheduled = Some(oxidezap_core::ScheduledContent {
                reveal_key_id: Some("own-key".into()),
                scheduled_at_ms: Some(1_700_003_600_000),
            });
            t.set_test_messages(
                jid,
                vec![fixtures::message("plain", jid, "hello"), peer, own],
                cx,
            );
            let ids: Vec<_> = t.messages_for(jid).iter().map(|m| m.id.clone()).collect();
            assert_eq!(ids, ["plain", "own-pending"]);
        });
    }

    #[gpui::test]
    fn evicted_photos_wait_for_manual_retry_or_reopen(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |s, cx| {
            s.open_chat(fixtures::PEER.into(), cx);
            for n in 0..=MAX_DOWNLOADED_MEDIA_ENTRIES {
                s.apply_media_downloaded(n.to_string(), Arc::new(vec![1]), cx);
            }
            assert!(s.downloaded_media_for("0").is_none());
            assert!(!s.needs_media_download("0"));
            s.open_chat(fixtures::GROUP.into(), cx);
            assert!(s.needs_media_download("0"));
        });
    }

    #[test]
    fn newest_oversized_item_survives_eviction() {
        let mut cache = IndexMap::new();
        for id in ["A", "B"] {
            cache.insert(id.to_owned(), Arc::new(vec![0; 5]));
            evict_byte_map(&mut cache, 4, 2);
            assert_eq!(cache.len(), 1);
            assert!(cache.contains_key(id));
        }
    }

    #[gpui::test]
    fn clear_keeps_stars_and_live_arrivals_but_discards_backfill(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |s, cx| {
            let jid = fixtures::PEER;
            let message = |id| fixtures::message(id, jid, "message");
            let mut star = message("star");
            star.starred = true;
            s.set_test_messages(jid, vec![star, message("old")], cx);
            let request = s.begin_removal(jid).unwrap();
            assert!(s.begin_removal(jid).is_none());
            s.apply_message_received(jid.into(), message("live"), cx);
            s.apply_messages_page(jid.into(), vec![message("backfill")], None, cx);
            let (local, _) = s.push_optimistic_text(jid, "sent", None, cx);
            s.rename_message_id(jid, &local, "sent", cx);
            assert!(s.finish_removal(jid, request, Some(HistoryRemoval::Clear), cx));
            let rows = s.messages_for(jid);
            let mut ids: Vec<_> = rows.iter().map(|m| m.id.as_str()).collect();
            ids.sort();
            assert_eq!(ids, ["live", "sent", "star"]);
            let request = s.begin_removal(jid).unwrap();
            assert!(!s.finish_removal(jid, request, None, cx));
            assert_eq!(s.messages_for(jid).len(), 3);
        });
    }

    #[gpui::test]
    fn sticker_reaction_removal_matches_phone_and_lid_across_devices(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(crate::stores::init);
        let store = cx.update(|cx| {
            crate::stores::session(cx).update(cx, |s, cx| {
                s.set_account(
                    Some(oxidezap_ipc::AccountIdentity {
                        jid: Some("77:1@s.whatsapp.net".into()),
                        lid: Some("88@lid".into()),
                        name: None,
                    }),
                    cx,
                )
            });
            crate::stores::timeline(cx)
        });
        store.update(cx, |s, cx| {
            let mut msg = fixtures::message("id", fixtures::PEER, "body");
            msg.add_reaction("webp:preview".into(), "77@s.whatsapp.net".into());
            msg.add_reaction("webp:preview".into(), "77@lid".into());
            s.set_test_messages(fixtures::PEER, vec![msg], cx);
            s.apply_reaction_received(fixtures::PEER, "id", (None, None), "88:2@lid", "", cx);
            let rows = s.messages_for(fixtures::PEER);
            assert_eq!(rows[0].reactions["webp:preview"], ["77@lid"]);
        });
    }

    #[gpui::test]
    fn revoked_rows_do_not_take_unread_or_reaction_updates(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        store.update(cx, |store, cx| {
            let mut gone = fixtures::message("X", fixtures::PEER, "removed");
            gone.mark_revoked();
            let mut read = fixtures::message("X", "10002@lid", "read");
            read.is_read = true;
            gone.timestamp = fixtures::at(1);
            read.timestamp = fixtures::at(2);
            store.apply_messages_page(fixtures::GROUP.into(), vec![gone, read.clone()], None, cx);
            store.apply_message_received(fixtures::GROUP.into(), read, cx);
            assert_eq!(store.messages_for(fixtures::GROUP).len(), 2);
            assert!(!store.has_unread_incoming(fixtures::GROUP));
            store.apply_reaction_received(
                fixtures::GROUP,
                "X",
                (Some("10002@lid"), None),
                "10003@lid",
                "x",
                cx,
            );
            let rows = store.messages_for(fixtures::GROUP);
            assert!(rows[0].reactions.is_empty());
            assert!(rows[1].reactions.contains_key("x"));
        });
    }

    #[gpui::test]
    fn timeline_store_handles_pagination_optimistic_send_and_receipts(
        cx: &mut gpui::TestAppContext,
    ) {
        let store = cx.new(|_| TimelineStore::new());

        let mut msg2 = fixtures::message("M2", fixtures::PEER, "second");
        msg2.timestamp = fixtures::at(20);
        let mut msg1 = fixtures::message("M1", fixtures::PEER, "first");
        msg1.timestamp = fixtures::at(10);

        store.update(cx, |s, cx| {
            assert!(s.open_chat(fixtures::PEER.into(), cx));
            s.apply_messages_page(
                fixtures::PEER.into(),
                vec![msg2],
                Some(PageCursor::new("before-m2")),
                cx,
            );
            s.apply_messages_page(fixtures::PEER.into(), vec![msg1], None, cx);
        });

        store.read_with(cx, |s, _| {
            let list = s.messages_for(fixtures::PEER);
            assert_eq!(list.len(), 2);
            assert_eq!(list[0].id, "M1");
            assert_eq!(list[1].id, "M2");
            assert!(!s.has_older(fixtures::PEER));
        });

        let local_id = store.update(cx, |s, cx| {
            let (id, _) = s.push_optimistic_text(fixtures::PEER, "hi!", None, cx);
            id
        });
        store.update(cx, |s, cx| {
            s.rename_message_id(fixtures::PEER, &local_id, "WA-99", cx);
            s.apply_receipt(fixtures::PEER, &["WA-99".into()], &ReceiptType::Read, cx);
        });
        store.read_with(cx, |s, _| {
            let list = s.messages_for(fixtures::PEER);
            assert_eq!(list.last().unwrap().id, "WA-99");
            assert_eq!(list.last().unwrap().status, MessageStatus::Read);
        });
    }

    #[gpui::test]
    fn poll_votes_optimistic_and_live_reconciliation(cx: &mut gpui::TestAppContext) {
        let store = cx.new(|_| TimelineStore::new());
        let mut msg = ChatMessage::new_incoming("P1".into(), fixtures::PEER.into(), "Q?".into());
        msg.poll = Some(oxidezap_core::PollContent {
            question: "Q?".into(),
            options: vec!["Alpha".into(), "Beta".into()],
            selectable_count: 1,
            is_quiz: false,
            my_votes: Vec::new(),
            my_voted: false,
            option_votes: Vec::new(),
        });

        store.update(cx, |s, cx| {
            s.apply_messages_page(fixtures::PEER.into(), vec![msg], None, cx);
            s.apply_optimistic_poll_vote(fixtures::PEER, "P1", vec![0], "me@s.whatsapp.net", cx);
        });
        store.read_with(cx, |s, _| {
            let poll = s.messages_for(fixtures::PEER)[0]
                .poll
                .as_ref()
                .unwrap()
                .clone();
            assert!(poll.my_voted);
            assert_eq!(poll.my_votes, vec![0]);
            assert_eq!(poll.option_votes[0].count, 1);
            assert_eq!(poll.option_votes[1].count, 0);
        });

        store.update(cx, |s, cx| {
            s.apply_poll_votes_updated(
                fixtures::PEER,
                "P1",
                vec![
                    oxidezap_core::PollOptionVotes {
                        count: 2,
                        voters: vec!["me@s.whatsapp.net".into(), "a@s.whatsapp.net".into()],
                    },
                    oxidezap_core::PollOptionVotes {
                        count: 1,
                        voters: vec!["b@s.whatsapp.net".into()],
                    },
                ],
                vec![0],
                true,
                cx,
            );
        });
        store.read_with(cx, |s, _| {
            let poll = s.messages_for(fixtures::PEER)[0]
                .poll
                .as_ref()
                .unwrap()
                .clone();
            assert_eq!(poll.option_votes[0].count, 2);
            assert_eq!(poll.option_votes[1].count, 1);
        });
    }
}
