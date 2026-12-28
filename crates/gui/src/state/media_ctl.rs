//! Playback and download of message media.

use std::io::Cursor;
use std::sync::Arc;

use gpui::AppContext as _;
use image::{AnimationDecoder as _, ImageDecoder as _};
use oxidezap_core::AccountId;

use super::notices::Tone;
use super::*;
use crate::platform::download::DownloadOutcome;

/// Playback speeds, in the order the voice-note chip cycles through them.
pub const AUDIO_SPEEDS: [f32; 3] = [1.0, 1.5, 2.0];

pub fn sticker_payload_is_valid(media: &oxidezap_core::MediaContent) -> bool {
    !media.data.is_empty()
        && mime_to_image_format(&media.mime_type) == Some(gpui::ImageFormat::Webp)
        && valid_webp_payload(media.data.as_slice())
}

fn valid_webp_payload(bytes: &[u8]) -> bool {
    let Ok(decoder) = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)) else {
        return false;
    };
    let (width, height) = decoder.dimensions();
    let Some(decoded_bytes) = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    if decoded_bytes > oxidezap_core::DECODED_IMAGE_BUDGET_BYTES {
        return false;
    }
    if decoder.has_animation() {
        let mut frames = decoder.into_frames();
        const MAX_STICKER_FRAMES: usize = 256;
        const MAX_STICKER_VALIDATION_BYTES: usize = 128 * 1024 * 1024;
        let mut decoded_bytes = 0usize;
        for frame_number in 0..=MAX_STICKER_FRAMES {
            let Some(frame) = frames.next() else {
                return frame_number > 0;
            };
            let Ok(frame) = frame else {
                return false;
            };
            let Some(total) = decoded_bytes.checked_add(frame.buffer().len()) else {
                return false;
            };
            if total > MAX_STICKER_VALIDATION_BYTES {
                return false;
            }
            decoded_bytes = total;
        }
        false
    } else {
        let Ok(byte_count) = usize::try_from(decoder.total_bytes()) else {
            return false;
        };
        let mut decoded = vec![0; byte_count];
        decoder.read_image(&mut decoded).is_ok()
    }
}

/// A voice note whose expensive preparation is running off the UI executor.
pub(super) struct PendingAudioPreparation {
    message_id: String,
    source: Arc<Vec<u8>>,
    epoch: usize,
    position: f32,
    was_playing: bool,
}

impl PendingAudioPreparation {
    fn matches(&self, message_id: &str, epoch: usize) -> bool {
        self.epoch == epoch && self.message_id == message_id
    }

    fn resume_snapshot(&self) -> (f32, bool) {
        (self.position, self.was_playing)
    }

    fn toggle_playback(&mut self, player_loading: bool) -> Option<bool> {
        self.was_playing = !self.was_playing;
        player_loading.then_some(self.was_playing)
    }

    fn seek(&mut self, fraction: f32, player_loading: bool) -> Option<f32> {
        self.position = fraction.clamp(0.0, 1.0);
        player_loading.then_some(self.position)
    }
}

fn audio_receipt_chat(chats: &[Arc<Chat>], id: &str) -> Option<String> {
    let mut rows = chats.iter().flat_map(|chat| {
        chat.messages
            .iter()
            .filter(move |message| message.id == id)
            .map(move |message| (chat, message))
    });
    let (chat, message) = rows.next()?;
    (!message.is_from_me && rows.next().is_none()).then(|| chat.jid.clone())
}

fn media_identity(data: &Arc<Vec<u8>>) -> usize {
    Arc::as_ptr(data) as usize
}

/// Bytes this window can get back after letting them go, from
/// a source that is actually a source: a downloadable or a
/// server-preview descriptor the network can answer again, or
/// — for full bytes — the daemon cache key they were
/// materialized from, whose refill is the designed path back.
///
/// An inline preview is the exception. Its only cache entry is
/// the same thumbnail, evictable like any other, and with no
/// downloadable or server preview behind it there is nothing
/// else to show: releasing it because a key exists turned a
/// daemon eviction into a permanently blank bubble. Such a
/// preview is irreplaceable and stays, counted against the
/// budget like everything else resident.
pub(super) fn media_recoverable(media: &MediaContent) -> bool {
    if media.data.is_empty() {
        return false;
    }
    if media.is_releasable() {
        return true;
    }
    if media.data_is_preview && !media.data_is_server_preview {
        return media.preview_cache_key.is_some()
            && (media.downloadable.is_some() || media.preview_downloadable.is_some());
    }
    if media.data_is_preview {
        // A server preview whose descriptor can fetch it again,
        // even without the original's downloadable beside it.
        return media.preview_downloadable.is_some();
    }
    media.cache_key.is_some()
}

/// Let go of recoverable bytes, keeping the key or descriptor
/// that brings them back. Answers how many bytes went.
fn release_recoverable(media: &mut MediaContent) -> usize {
    if !media_recoverable(media) {
        return 0;
    }
    if media.is_releasable() {
        return media.release();
    }
    let released = media.data.len();
    media.data = Arc::new(Vec::new());
    released
}

/// One resident payload, however many holders name it: the
/// timeline row, the shared page, and the viewer's fallback
/// clone share one `Arc`, so the budget counts it once and
/// eviction releases every copy or frees nothing.
struct RetainedGroup {
    payload: usize,
    weight: usize,
    /// 0 pinned (playing, pending, shown, just landed),
    /// 1 in the viewport, 2 on the current surface's chat,
    /// 3 everywhere else.
    tier: u8,
    visible_index: usize,
    timestamp_ms: i64,
    evictable: bool,
}

/// Which payloads the one retained-media budget lets go of.
/// Keep in priority order — pinned, then the viewport in
/// display order, then the surface's newest, then the rest
/// newest first — while the budget lasts. The viewport is
/// first, not exempt: exempting it let a screen of originals
/// hold multiples of the allowance, and giving each chat and
/// page its own allowance let the total do the same. What
/// cannot be got back is kept and counted, so the allowance
/// is about the heap that exists.
fn retained_evictions(groups: &[RetainedGroup], budget: usize) -> Vec<usize> {
    let mut order: Vec<&RetainedGroup> = groups.iter().collect();
    order.sort_by(|a, b| {
        a.tier
            .cmp(&b.tier)
            .then(a.visible_index.cmp(&b.visible_index))
            .then(b.timestamp_ms.cmp(&a.timestamp_ms))
    });
    // What cannot be freed is counted first, wherever it sits
    // in priority order: counting it only when the sweep
    // reached it kept recoverable bytes ahead of it and then
    // held both, leaving the heap over budget sweep after
    // sweep even though freeing the recoverable ones fit.
    let mut held = groups
        .iter()
        .filter(|group| !group.evictable)
        .fold(0usize, |total, group| total.saturating_add(group.weight));
    let mut evicted = Vec::new();
    for group in order {
        if !group.evictable {
            continue;
        }
        if held.saturating_add(group.weight) <= budget {
            held = held.saturating_add(group.weight);
        } else {
            evicted.push(group.payload);
        }
    }
    evicted
}

impl WhatsAppApp {
    pub(super) fn sweep_retained_media(&mut self, cx: &mut App) {
        self.sweep_retained_media_keeping(None, cx);
    }

    /// The one retained-media budget, across every holder:
    /// timeline rows, shared pages of every tab, the starred
    /// list, and the viewer's fallback copies. Each used to
    /// keep its own allowance — or none — so the total resident
    /// was the sum of surfaces nobody was looking at.
    pub(super) fn sweep_retained_media_keeping(&mut self, also: Option<MediaKey>, cx: &mut App) {
        let budget = oxidezap_core::RETAINED_MEDIA_BUDGET_BYTES as usize;

        // Pinned by full identity: message ids repeat across
        // chats, and a bare id here retained unrelated chats'
        // files — a channel's `ch-1` tile kept every channel's.
        let mut pinned: Vec<MediaKey> = Vec::new();
        if let Some(key) = self.active_media.video_key() {
            pinned.push(key.clone());
        }
        if let Some(PendingMedia::Video(key)) = &self.pending_media_request {
            pinned.push(key.clone());
        }
        if let Some(id) = self.status_pane.shown() {
            pinned.push(MediaKey::new(
                oxidezap_core::STATUS_BROADCAST_JID,
                id.to_string(),
            ));
        }
        {
            let viewer = self.viewer.read(cx);
            if let (Some(jid), Some(id)) = (viewer.jid(), viewer.current_id()) {
                pinned.push(self.resolve_media_key(jid, id));
            }
        }
        if let Some(key) = also {
            pinned.push(key);
        }
        // Audio holders name no chat; pin only audio rows, so a
        // voice note cannot retain a same-id photo elsewhere.
        let audio_ids: Vec<String> = [
            self.active_media.message_id().map(str::to_string),
            self.pending_media_request
                .as_ref()
                .and_then(|pending| match pending {
                    PendingMedia::Audio(id) => Some(id.clone()),
                    PendingMedia::Video(_) => None,
                }),
        ]
        .into_iter()
        .flatten()
        .collect();

        let mut visible_index: HashMap<MediaKey, usize> = HashMap::new();
        for key in self
            .gallery_visible_keys()
            .iter()
            .chain(self.conversation_visible_keys())
        {
            let index = visible_index.len();
            visible_index.entry(key.clone()).or_insert(index);
        }

        // The current surface's chats: the retained conversation
        // and the gallery's scope under either spelling. The
        // global hub draws every chat, so all of them are its
        // surface and recency decides.
        let gallery = self.gallery_scope();
        let mut surface_chats: Vec<String> = Vec::new();
        // A gallery up over the conversation is the surface
        // being looked at; the retained chat behind it yields.
        if gallery.is_none()
            && let Some(chat) = &self.retained_chat
        {
            surface_chats.push(chat.clone());
        }
        if let Some(Some(jid)) = &gallery {
            surface_chats.push(jid.clone());
            if let Some(page) = self.shared_media_page(jid, MediaHubTab::Media) {
                for item in &page.items {
                    if !surface_chats.contains(&item.chat_jid) {
                        surface_chats.push(item.chat_jid.clone());
                    }
                }
            }
        }
        let global_hub = matches!(gallery, Some(None));

        struct Copy {
            key: MediaKey,
            payload: usize,
            weight: usize,
            timestamp_ms: i64,
            recoverable: bool,
            audio: bool,
        }
        let mut copies: Vec<Copy> = Vec::new();
        let mut note = |key: MediaKey, timestamp_ms: i64, media: &MediaContent| {
            if !media.data.is_empty() {
                copies.push(Copy {
                    key,
                    payload: media_identity(&media.data),
                    weight: media.data.len(),
                    timestamp_ms,
                    recoverable: media_recoverable(media),
                    audio: media.media_type == oxidezap_core::MediaType::Audio,
                });
            }
        };
        for chat in &self.chats {
            for message in &chat.messages {
                if let Some(media) = &message.media {
                    note(
                        MediaKey::new(chat.jid.clone(), message.id.clone()),
                        message.timestamp.timestamp_millis(),
                        media,
                    );
                }
            }
        }
        for page in self.shared_media.values() {
            for item in &page.items {
                if let Some(media) = &item.media {
                    note(
                        MediaKey::new(item.chat_jid.clone(), item.message_id.clone()),
                        item.timestamp_ms,
                        media,
                    );
                }
            }
        }
        // The viewer's fallback clones share the shared page's
        // payloads; counted with them, released with them.
        let viewer_jid = self.viewer.read(cx).jid().map(str::to_string);
        if let Some(jid) = &viewer_jid {
            for (id, payload, weight, timestamp_ms, recoverable) in
                self.viewer.read(cx).fallback_media()
            {
                copies.push(Copy {
                    key: self.resolve_media_key(jid, &id),
                    payload,
                    weight,
                    timestamp_ms,
                    recoverable,
                    audio: false,
                });
            }
        }

        let mut groups: HashMap<usize, RetainedGroup> = HashMap::new();
        for copy in &copies {
            let tier = if pinned.contains(&copy.key)
                || (copy.audio && audio_ids.iter().any(|id| id == copy.key.message_id()))
            {
                0
            } else if visible_index.contains_key(&copy.key) {
                1
            } else if global_hub || surface_chats.iter().any(|chat| chat == copy.key.chat()) {
                2
            } else {
                3
            };
            let group = groups.entry(copy.payload).or_insert(RetainedGroup {
                payload: copy.payload,
                weight: copy.weight,
                tier,
                visible_index: usize::MAX,
                timestamp_ms: copy.timestamp_ms,
                evictable: true,
            });
            group.tier = group.tier.min(tier);
            if let Some(index) = visible_index.get(&copy.key) {
                group.visible_index = group.visible_index.min(*index);
            }
            group.timestamp_ms = group.timestamp_ms.max(copy.timestamp_ms);
            // One irreplaceable copy keeps the payload: releasing
            // the recoverable copies would blank their surfaces
            // and free nothing.
            group.evictable = group.evictable && copy.recoverable && tier != 0;
        }
        let groups: Vec<RetainedGroup> = groups.into_values().collect();
        let evicted: std::collections::HashSet<usize> =
            retained_evictions(&groups, budget).into_iter().collect();

        // A visible item evicted for exceeding the budget is
        // remembered at its real weight, so admission does not
        // ask for it again and flicker against its neighbours.
        if !evicted.is_empty() {
            let mut remembered: Vec<(MediaKey, usize)> = Vec::new();
            for copy in &copies {
                if evicted.contains(&copy.payload) && visible_index.contains_key(&copy.key) {
                    remembered.push((copy.key.clone(), copy.weight));
                }
            }
            for (key, weight) in remembered {
                self.note_evicted_visible(key, weight);
            }
        }

        let mut released_rows: Vec<String> = Vec::new();
        let mut touched: Vec<String> = Vec::new();
        let mut released_bytes = 0usize;
        if !evicted.is_empty() {
            let mut channel_released: Vec<(String, String)> = Vec::new();
            for chat in &mut self.chats {
                let chat_jid = chat.jid.clone();
                let mut chat_released = false;
                for message in &mut Arc::make_mut(chat).messages {
                    let Some(media) = message.media.as_mut() else {
                        continue;
                    };
                    if evicted.contains(&media_identity(&media.data)) {
                        let let_go = release_recoverable(media);
                        if let_go > 0 {
                            released_bytes = released_bytes.saturating_add(let_go);
                            released_rows.push(message.id.clone());
                            chat_released = true;
                            if chat_jid.ends_with("@newsletter") {
                                channel_released.push((chat_jid.clone(), message.id.clone()));
                            }
                        }
                    }
                }
                if chat_released {
                    touched.push(chat_jid);
                }
            }
            for key in channel_released {
                if self.channel_preview_attempts.get(&key) == Some(&true) {
                    self.channel_preview_attempts.remove(&key);
                }
            }
            for page in self.shared_media.values_mut() {
                for item in &mut page.items {
                    let Some(media) = item.media.as_mut() else {
                        continue;
                    };
                    if evicted.contains(&media_identity(&media.data)) {
                        let let_go = release_recoverable(media);
                        if let_go > 0 {
                            released_bytes = released_bytes.saturating_add(let_go);
                            released_rows.push(item.message_id.clone());
                        }
                    }
                }
            }
            // By payload, not by id: `copies` spans chats, so
            // an evicted payload shared with another chat's row
            // named that row's id, and an unrelated fallback
            // item with the same id lost its bytes.
            self.viewer.update(cx, |viewer, _| {
                viewer.release_fallback(&evicted);
            });
        }

        // The starred modal draws text, never media: its rows
        // hold no bytes at all, however they arrived. Stripping
        // here as well as at merge keeps a future insert path
        // from re-opening the pile.
        if let Some(view) = self.starred_view.as_mut()
            && let Some(messages) = view.messages.as_mut()
        {
            for starred in messages {
                if let Some(media) = starred.message.media.as_mut()
                    && !media.data.is_empty()
                {
                    media.data = Arc::new(Vec::new());
                }
            }
        }

        if !released_rows.is_empty() {
            debug!(
                "released {released_bytes} bytes of retained media across {} rows",
                released_rows.len()
            );
            let mut decoded = self.decoded_images.borrow_mut();
            for id in &released_rows {
                decoded.shift_remove(id);
            }
            let decoded_len = decoded.len();
            drop(decoded);
            let mut validation = self.sticker_validation.borrow_mut();
            for id in &released_rows {
                validation.shift_remove(id);
            }
            drop(validation);
            let blurred_cleared = crate::retained_image::clear_blurred_preview_cache();
            let playing = self.active_media.video_key().cloned();
            let stale_videos: Vec<MediaKey> = self
                .video_players
                .iter()
                .filter(|(key, player)| {
                    Some(*key) != playing.as_ref()
                        && !pinned.contains(key)
                        && !visible_index.contains_key(key)
                        && !matches!(
                            player.state(),
                            VideoPlayerState::Downloading | VideoPlayerState::Decoding
                        )
                })
                .map(|(key, _)| key.clone())
                .collect();
            let videos_evicted = stale_videos.len();
            for key in stale_videos {
                self.video_players.remove(&key);
            }
            info!(
                target: "gpui_diag",
                "sweep: released_rows={} decoded_images_left={} blurred_cache_cleared={} videos_evicted={}",
                released_rows.len(),
                decoded_len,
                blurred_cleared,
                videos_evicted,
            );
        }
        for jid in touched {
            self.invalidate_message_cache(&jid, cx);
        }
    }

    fn update_message_media_data(&mut self, message_id: &str, data: Arc<Vec<u8>>, cx: &mut App) {
        self.update_chat_media_data(None, message_id, data, false, cx);
    }

    fn update_chat_media_data(
        &mut self,
        chat_jid: Option<&str>,
        message_id: &str,
        data: Arc<Vec<u8>>,
        preview: bool,
        cx: &mut App,
    ) {
        // A shared item the timeline never loaded holds its bytes in
        // the shared page and the viewer's fallback instead.
        let mut shared_touched = false;
        for ((jid, _), page) in self.shared_media.iter_mut() {
            // Either spelling of the chat: the page key is the
            // requested alias, the items carry the canonical JID.
            if chat_jid.is_some_and(|wanted| {
                wanted != jid && !page.items.iter().any(|item| item.chat_jid == wanted)
            }) {
                continue;
            }
            for item in page
                .items
                .iter_mut()
                .filter(|item| item.message_id == message_id)
            {
                if let Some(media) = item.media.as_mut() {
                    if preview {
                        media.adopt_server_preview(data.clone());
                    } else {
                        media.adopt_full_bytes(data.clone());
                    }
                    shared_touched = true;
                }
            }
        }
        if shared_touched {
            self.decoded_images.borrow_mut().shift_remove(message_id);
            self.viewer.update(cx, |viewer, cx| {
                viewer.adopt_fallback_media(message_id, data.clone(), preview, cx);
            });
        }
        let Some(chat_index) = self.chats.iter().position(|chat| {
            chat_jid.is_none_or(|jid| chat.jid == jid)
                && chat.messages.iter().any(|message| message.id == message_id)
        }) else {
            // A shared-only landing still spends the budget.
            if shared_touched {
                let keeping = chat_jid.map(|jid| self.resolve_media_key(jid, message_id));
                self.sweep_retained_media_keeping(keeping, cx);
            }
            return;
        };
        let mut touched: Option<String> = None;
        {
            let chat = std::sync::Arc::make_mut(&mut self.chats[chat_index]);
            if let Some(msg) = chat.messages.iter_mut().find(|m| m.id == message_id)
                && let Some(ref mut media) = msg.media
            {
                if preview {
                    media.adopt_server_preview(data);
                } else {
                    media.adopt_full_bytes(data);
                }
                info!("Cached media data for message {}", message_id);
                touched = Some(chat.jid.clone());
            }
        }
        if touched.is_some() {
            self.decoded_images.borrow_mut().shift_remove(message_id);
            self.sticker_validation
                .borrow_mut()
                .shift_remove(message_id);
        }

        if let Some(jid) = touched {
            self.invalidate_message_cache(&jid, cx);
            self.sweep_retained_media_keeping(Some(MediaKey::new(jid.clone(), message_id)), cx);
        }
    }

    pub(super) fn stop_user_media(&mut self) {
        self.observe_audio_playback();
        self.stop_current_media();
    }

    pub(super) fn stop_current_media(&mut self) {
        self.stop_media_with_poster(true);
    }

    pub(super) fn stop_hidden_media(&mut self) {
        self.stop_media_with_poster(false);
    }

    fn stop_media_with_poster(&mut self, poster: bool) {
        self.audio_player.stop();
        self.playback_tick = None;
        self.audio_preparation = None;
        self.audio = AudioHolder::None;
        self.pending_media_request = None;

        if let ActiveMedia::Video { key } = &self.active_media {
            if let Some(player) = self.video_players.get_mut(key) {
                if poster {
                    player.stop();
                } else {
                    player.stop_hidden();
                }
            }
            self.video_update_task = None;
        }

        self.active_media = ActiveMedia::None;
        self.playback_epoch = self.playback_epoch.wrapping_add(1);
    }

    /// Stop one message's playback and cancel its pending start,
    /// leaving anything else playing alone. Leaving a video —
    /// closing the viewer, stepping to a photo — must not leave it
    /// playing, or let a download that finishes later start it.
    pub(super) fn stop_playback_of(&mut self, chat: &str, message_id: &str) {
        let key = self.player_key(chat, message_id);
        if self
            .pending_media_request
            .as_ref()
            .is_some_and(|pending| pending.is_video(&key))
        {
            self.pending_media_request = None;
        }
        if self.active_media.is_playing_video(&key) {
            self.stop_current_media();
        }
    }

    pub(super) fn cancel_hidden_media_autoplay(&mut self) {
        if self.audio_preparation.is_some() {
            self.stop_user_media();
        } else {
            self.pending_media_request = None;
        }
    }

    pub fn playing_message_id(&self) -> Option<&str> {
        match &self.active_media {
            ActiveMedia::Audio { message_id }
                if self.audio_player.is_active()
                    || self.audio_preparation.as_ref().is_some_and(|pending| {
                        pending.message_id == *message_id && pending.was_playing
                    }) =>
            {
                Some(message_id)
            }
            _ => None,
        }
    }

    pub fn audio_owner(&self) -> Option<&str> {
        self.audio.message_id()
    }

    pub fn audio_progress(&self) -> f32 {
        self.audio_player.progress()
    }

    pub fn audio_elapsed_secs(&self) -> f32 {
        self.audio_player.elapsed_secs()
    }

    pub fn is_audio_preparing(&self, message_id: &str) -> bool {
        self.audio_preparation
            .as_ref()
            .is_some_and(|pending| pending.message_id == message_id)
            || (self.audio.message_id() == Some(message_id) && self.audio_player.is_loading())
    }

    pub fn seek_audio(&mut self, message_id: &str, fraction: f32, cx: &mut Context<Self>) {
        if let Some(pending) = self
            .audio_preparation
            .as_mut()
            .filter(|pending| pending.message_id == message_id)
        {
            let seek = pending.seek(fraction, self.audio_player.is_loading());
            if let Some(position) = seek {
                self.audio_player.seek(position);
            }
            cx.notify();
            return;
        }
        if self.audio.message_id() != Some(message_id) {
            return;
        }
        if self.audio_player.is_finished()
            && let Some(bytes) = self.audio.note_source(message_id)
        {
            self.begin_audio_preparation(message_id.to_string(), bytes, fraction, true, cx);
            return;
        }
        self.audio_player.seek(fraction);
        self.ensure_playback_tick(cx);
        cx.notify();
    }

    pub fn playback_speed(&self) -> f32 {
        self.playback_speed
    }

    pub fn cycle_playback_speed(&mut self, cx: &mut Context<Self>) {
        let next = AUDIO_SPEEDS
            .iter()
            .position(|s| (s - self.playback_speed).abs() < f32::EPSILON)
            .map_or(0, |ix| (ix + 1) % AUDIO_SPEEDS.len());
        self.playback_speed = AUDIO_SPEEDS[next];

        let pending = self.audio_preparation.as_ref().map(|pending| {
            (
                pending.message_id.clone(),
                Arc::clone(&pending.source),
                pending.position,
                pending.was_playing,
            )
        });
        let loaded = self
            .audio
            .message_id()
            .map(str::to_owned)
            .and_then(|message_id| {
                let source = self.audio.note_source(&message_id)?;
                Some((
                    message_id,
                    source,
                    self.audio_player.progress(),
                    self.audio_player.is_active(),
                ))
            });

        if let Some((message_id, source, position, was_playing)) = pending.or(loaded) {
            self.begin_audio_preparation(message_id, source, position, was_playing, cx);
        } else {
            self.audio_player.set_speed(self.playback_speed);
        }
        cx.notify();
    }

    fn observe_audio_playback(&mut self) {
        if !self.audio_player.take_started() {
            return;
        }
        let ActiveMedia::Audio { message_id } = &self.active_media else {
            return;
        };
        let Some(chat) = audio_receipt_chat(&self.chats, message_id) else {
            return;
        };
        if let Some(client) = &self.client {
            client.mark_audio_played(chat, message_id.clone());
        }
    }

    pub(super) fn ensure_playback_tick(&mut self, cx: &mut Context<Self>) {
        if self.playback_tick.is_some() {
            return;
        }
        let epoch = self.playback_epoch;
        let account = self.client.as_ref().map(|client| client.account());
        self.playback_tick = Some(cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            loop {
                crate::platform::sleep(std::time::Duration::from_millis(66)).await;
                let running = entity.update(cx, |app, cx| {
                    if app.playback_epoch != epoch
                        || app.client.as_ref().map(|client| client.account()) != account
                    {
                        return false;
                    }
                    if !app.audio_player.is_loading() {
                        app.audio_preparation = None;
                    }
                    app.observe_audio_playback();
                    let playing = app.audio_player.is_playing();
                    if playing {
                        cx.notify();
                    }
                    playing || app.audio_player.is_loading()
                });
                match running {
                    Ok(true) => continue,
                    Ok(false) | Err(_) => break,
                }
            }
            let _ = entity.update(cx, |app, _| {
                if app.playback_epoch == epoch {
                    app.playback_tick = None;
                }
            });
        }));
    }

    pub(super) fn playing_video_key(&self) -> Option<&MediaKey> {
        self.active_media.video_key()
    }

    /// The player for one chat's message, if one exists,
    /// under whichever spelling of the chat the caller holds.
    fn video_player(&self, chat: &str, message_id: &str) -> Option<&VideoPlayer> {
        // The player lives under the canonical spelling; a
        // surface naming the alias finds the same player, not
        // an empty slot that would download the video again.
        // The alias fallback covers a player started before
        // the page that taught the canonical spelling landed
        // and not yet moved by a mutating lookup.
        let key = self.resolve_media_key(chat, message_id);
        self.video_players.get(&key).or_else(|| {
            self.star_spellings(chat, message_id)
                .iter()
                .find_map(|spelling| {
                    self.video_players
                        .get(&MediaKey::new(spelling.clone(), message_id.to_string()))
                })
        })
    }

    /// The identity this message's player is held under,
    /// moving a player started under the alias spelling to
    /// the canonical one the lookup now answers.
    fn player_key(&mut self, chat: &str, message_id: &str) -> MediaKey {
        let key = self.resolve_media_key(chat, message_id);
        if !self.video_players.contains_key(&key)
            && let Some(alias) = self
                .star_spellings(chat, message_id)
                .into_iter()
                .map(|spelling| MediaKey::new(spelling, message_id.to_string()))
                .find(|alias| alias != &key && self.video_players.contains_key(alias))
        {
            self.rekey_media_identity(&alias, &key);
        }
        key
    }

    fn begin_audio_preparation(
        &mut self,
        message_id: String,
        source: Arc<Vec<u8>>,
        position: f32,
        was_playing: bool,
        cx: &mut Context<Self>,
    ) {
        self.stop_user_media();
        self.pending_media_request = Some(PendingMedia::Audio(message_id.clone()));
        self.audio_player.set_speed(self.playback_speed);
        self.audio_player.unlock();
        self.audio = AudioHolder::Note {
            message_id: message_id.clone(),
            source: Arc::clone(&source),
        };
        self.active_media = ActiveMedia::Audio {
            message_id: message_id.clone(),
        };

        let epoch = self.playback_epoch;
        let speed = self.playback_speed;
        self.audio_preparation = Some(PendingAudioPreparation {
            message_id: message_id.clone(),
            source: Arc::clone(&source),
            epoch,
            position: position.clamp(0.0, 1.0),
            was_playing,
        });

        let completion_rx = self.audio_player.on_complete();
        let bytes = (*source).clone();
        let preparation = cx.background_spawn(async move { AudioPlayer::prepare(bytes, speed) });
        let completed_id = message_id;
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let prepared = preparation.await;
            let _ = entity.update(cx, |app, cx| {
                let Some(pending) = app.audio_preparation.as_ref() else {
                    return;
                };
                if !pending.matches(&completed_id, epoch) {
                    return;
                }
                let pending = app
                    .audio_preparation
                    .take()
                    .expect("audio preparation checked immediately above");

                match prepared {
                    Ok(prepared) => match app.audio_player.play_prepared(prepared) {
                        Ok(()) => {
                            let (position, was_playing) = pending.resume_snapshot();
                            let keep_snapshot = app.audio_player.is_loading();
                            if keep_snapshot {
                                app.audio_preparation = Some(pending);
                            }
                            app.audio_player.seek(position);
                            if !was_playing {
                                app.audio_player.pause();
                            }
                            app.ensure_playback_tick(cx);

                            let completed_id = completed_id.clone();
                            let completion_epoch = app.playback_epoch;
                            cx.spawn(async move |entity: WeakEntity<Self>, cx| {
                                let _ = completion_rx.await;
                                let _ = entity.update(cx, |app, cx| {
                                    if app.playback_epoch == completion_epoch
                                        && app.active_media.is_playing(&completed_id)
                                    {
                                        app.observe_audio_playback();
                                        app.active_media = ActiveMedia::None;
                                        info!("Audio playback completed");
                                        cx.notify();
                                    }
                                });
                            })
                            .detach();
                        }
                        Err(error) => {
                            error!("Failed to start prepared audio: {error}");
                            app.notify_user(
                                crate::tr!(audio_start_failed, error),
                                Tone::Problem,
                                cx,
                            );
                            app.stop_current_media();
                            cx.notify();
                        }
                    },
                    Err(error) => {
                        error!("Failed to prepare audio: {error}");
                        app.notify_user(crate::tr!(audio_prepare_failed, error), Tone::Problem, cx);
                        app.stop_current_media();
                        cx.notify();
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    pub fn play_audio(&mut self, message_id: String, audio_data: Vec<u8>, cx: &mut Context<Self>) {
        self.begin_audio_preparation(message_id, Arc::new(audio_data), 0.0, true, cx);
    }

    pub fn toggle_audio(
        &mut self,
        message_id: String,
        audio_data: Vec<u8>,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = self
            .audio_preparation
            .as_mut()
            .filter(|pending| pending.message_id == message_id)
        {
            if let Some(should_play) = pending.toggle_playback(self.audio_player.is_loading()) {
                if should_play {
                    self.audio_player.resume();
                } else {
                    self.audio_player.pause();
                }
            }
            cx.notify();
            return;
        }
        if self.active_media.is_playing(&message_id) && self.active_media.is_audio() {
            if self.audio_player.is_active() {
                self.audio_player.pause();
            } else {
                self.audio_player.resume();
                self.ensure_playback_tick(cx);
            }
        } else {
            self.play_audio(message_id, audio_data, cx);
        }
        cx.notify();
    }

    pub fn toggle_audio_lazy(
        &mut self,
        message_id: String,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        if let Some(pending) = self
            .audio_preparation
            .as_mut()
            .filter(|pending| pending.message_id == message_id)
        {
            if let Some(should_play) = pending.toggle_playback(self.audio_player.is_loading()) {
                if should_play {
                    self.audio_player.resume();
                } else {
                    self.audio_player.pause();
                }
            }
            cx.notify();
            return;
        }
        if self.active_media.is_playing(&message_id) && self.active_media.is_audio() {
            if self.audio_player.is_active() {
                self.audio_player.pause();
            } else {
                self.audio_player.resume();
                self.ensure_playback_tick(cx);
            }
            cx.notify();
            return;
        }

        self.audio_player.unlock();

        if !self.begin_download(&message_id, cx) {
            return;
        }

        let Some(client) = &self.client else {
            warn!("Cannot download audio: client is unavailable");
            self.finish_download(&message_id);
            self.notify_user(
                crate::tr!(CannotDownloadAudioWhileDisconnected),
                Tone::Problem,
                cx,
            );
            return;
        };
        let download_rx = client.download_downloadable_media(downloadable);

        self.stop_user_media();
        self.pending_media_request = Some(PendingMedia::Audio(message_id.clone()));

        let msg_id = message_id.clone();

        info!("Starting audio download for message {}", msg_id);

        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            match download_with_timeout(download_rx).await {
                Ok(data) => {
                    info!("Audio downloaded: {} bytes", data.len());
                    let _ = entity.update(cx, |app, cx| {
                        app.finish_download(&msg_id);
                        app.update_message_media_data(&msg_id, data.clone(), cx);
                        if app
                            .pending_media_request
                            .as_ref()
                            .is_some_and(|pending| pending.is_audio(&msg_id))
                        {
                            app.play_audio(msg_id, (*data).clone(), cx);
                        } else {
                            cx.notify();
                        }
                    });
                }
                Err(e) => {
                    error!("Failed to download audio: {}", e);
                    say(
                        &entity,
                        cx,
                        what_went_wrong(crate::tr!(CouldNotDownloadThatAudio), &e),
                    );
                    let _ = entity.update(cx, |app, cx| {
                        app.finish_download(&msg_id);
                        cx.notify();
                    });
                }
            }
        })
        .detach();

        cx.notify();
    }

    pub fn download_image(
        &mut self,
        chat_jid: String,
        message_id: String,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        self.fetch_image(message_id, downloadable, true, Some(chat_jid), cx);
    }

    fn fetch_image(
        &mut self,
        message_id: String,
        downloadable: DownloadableMedia,
        user_initiated: bool,
        chat_jid: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.begin_download(&message_id, cx) {
            return;
        }
        let preview = downloadable.is_thumbnail;
        let download_rx = {
            let Some(client) = &self.client else {
                warn!("Cannot download image: client is unavailable");
                self.finish_download(&message_id);
                return;
            };
            client.download_downloadable_media(downloadable)
        };

        info!(
            target: "gpui_diag",
            "fetch_image start: jid={} msg_id={} preview={} user_initiated={}",
            chat_jid.as_deref().unwrap_or(""),
            message_id,
            preview,
            user_initiated,
        );
        self.image_downloads_in_flight.insert(message_id.clone());
        let account = MediaAccount::capture(self);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = download_with_timeout(download_rx).await;
            let _ = entity.update(cx, |app, cx| {
                if !account.is_current(app) {
                    return;
                }
                app.image_downloads_in_flight.remove(&message_id);
                app.finish_download(&message_id);
                if !user_initiated
                    && let Some(chat) = &chat_jid
                    && let Some(success) = app
                        .channel_preview_attempts
                        .get_mut(&(chat.clone(), message_id.clone()))
                {
                    *success = result.is_ok();
                }
                match result {
                    Ok(data) => {
                        info!(
                            target: "gpui_diag",
                            "fetch_image done: jid={} msg_id={} bytes={} preview={}",
                            chat_jid.as_deref().unwrap_or(""),
                            message_id,
                            data.len(),
                            preview,
                        );
                        info!("Image downloaded: {} bytes", data.len());
                        app.update_chat_media_data(
                            chat_jid.as_deref(),
                            &message_id,
                            data,
                            preview,
                            cx,
                        );
                    }
                    Err(error) => {
                        error!("Failed to download image: {error}");
                        if user_initiated {
                            app.notify_user(
                                what_went_wrong(crate::tr!(CouldNotDownloadThatImage), &error),
                                Tone::Problem,
                                cx,
                            );
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub fn improve_channel_preview(
        &mut self,
        chat_jid: String,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        if !crate::platform::channel_preview::AUTOMATIC
            || self.visible_chat.as_deref() != Some(chat_jid.as_str())
            || !self.is_connected()
            || self.downloads_in_flight.len() >= 2
            || self.is_downloading(&message_id)
            || self.channel_preview_attempts.len() >= 256
            || !chat_jid.ends_with("@newsletter")
        {
            return;
        }
        let Some(chat) = self
            .selected_chat
            .as_ref()
            .filter(|jid| **jid == chat_jid)
            .and_then(|jid| self.find_chat(jid))
        else {
            return;
        };
        let Some(media) = chat
            .messages
            .iter()
            .find(|m| m.id == message_id)
            .and_then(|m| m.media.as_ref())
        else {
            return;
        };
        let Some(downloadable) = media
            .preview_downloadable
            .as_ref()
            .or(media.downloadable.as_ref())
            .filter(|d| {
                media.media_type == oxidezap_core::MediaType::Image
                    && (media.data_is_preview || media.data.is_empty())
                    && d.is_channel_preview_candidate()
            })
            .cloned()
        else {
            return;
        };
        match self
            .channel_preview_attempts
            .entry((chat_jid.clone(), message_id.clone()))
        {
            std::collections::hash_map::Entry::Occupied(_) => return,
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(false);
            }
        }
        self.fetch_image(message_id, downloadable, false, Some(chat_jid), cx);
    }

    pub fn is_downloading(&self, message_id: &str) -> bool {
        self.downloads_in_flight.contains(message_id)
    }

    fn begin_download(&mut self, message_id: &str, cx: &mut Context<Self>) -> bool {
        if !self.downloads_in_flight.insert(message_id.to_string()) {
            return false;
        }
        cx.notify();
        true
    }

    fn finish_download(&mut self, message_id: &str) {
        self.downloads_in_flight.remove(message_id);
    }

    pub(super) fn invalidate_document_downloads(&mut self) {
        self.document_state_generation = self.document_state_generation.wrapping_add(1);
        for id in self.image_downloads_in_flight.drain() {
            self.downloads_in_flight.remove(&id);
        }
        self.channel_preview_attempts.clear();
        self.saved_documents.clear();
        self.document_downloads_in_flight.clear();
    }

    pub fn download_document(
        &mut self,
        message_id: String,
        file_name: String,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        let Some(chat_jid) = self.selected_chat.clone() else {
            return;
        };
        self.download_document_in_chat(chat_jid, message_id, file_name, downloadable, cx);
    }

    pub fn download_document_in_chat(
        &mut self,
        chat_jid: String,
        message_id: String,
        file_name: String,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = &self.client else {
            warn!("Cannot download document: client is unavailable");
            return;
        };
        let scope = DocumentScope {
            account: self.account_selection.active,
            chat: chat_jid,
            message_id: message_id.clone(),
        };
        if !self.document_downloads_in_flight.insert(scope.clone()) {
            return;
        }
        cx.notify();
        let download_rx = client.download_downloadable_media(downloadable);
        let account = MediaAccount::capture(self);

        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let result = match download_with_timeout(download_rx).await {
                Ok(data) => {
                    let current = entity
                        .update(cx, |app, _| account.is_current(app))
                        .unwrap_or(false);
                    if current {
                        Some(hand_to_user(cx, file_name, data).await)
                    } else {
                        None
                    }
                }
                Err(error) => Some(Err(what_went_wrong(
                    crate::tr!(CouldNotDownloadThatFile),
                    &error,
                ))),
            };
            if let Some(Err(error)) = &result {
                warn!("Document {message_id}: {error}");
            }
            let _ = entity.update(cx, |app, cx| {
                app.finish_document_download(scope, &account, result, cx);
            });
        })
        .detach();
    }

    fn finish_document_download(
        &mut self,
        scope: DocumentScope,
        account: &MediaAccount,
        result: Option<Result<DownloadOutcome, String>>,
        cx: &mut Context<Self>,
    ) {
        if self.document_state_generation != account.generation {
            return;
        }
        self.document_downloads_in_flight.remove(&scope);
        if account.is_current(self)
            && let Some(result) = result
        {
            match result {
                Ok(DownloadOutcome::NativeFile(path)) => {
                    info!("Document {} saved to {}", scope.message_id, path.display());
                    self.saved_documents.insert(scope, path);
                }
                Ok(DownloadOutcome::BrowserDownloadRequested(destination)) => {
                    info!("Document {} handed to {destination}", scope.message_id);
                }
                Err(error) => self.notify_user(error, Tone::Problem, cx),
            }
        }
        cx.notify();
    }

    fn account_scope(&self) -> String {
        format!(
            "{}|{}",
            self.account_jid.as_deref().unwrap_or(""),
            self.account_lid.as_deref().unwrap_or("")
        )
    }

    fn document_scope(&self, message_id: &str) -> Option<DocumentScope> {
        Some(DocumentScope {
            account: self.account_selection.active,
            chat: self.selected_chat.clone()?,
            message_id: message_id.to_owned(),
        })
    }

    pub fn is_document_downloading(&self, message_id: &str) -> bool {
        self.document_scope(message_id)
            .is_some_and(|scope| self.document_downloads_in_flight.contains(&scope))
    }

    pub fn saved_document_path(&self, message_id: &str) -> Option<std::path::PathBuf> {
        self.saved_documents
            .get(&self.document_scope(message_id)?)
            .cloned()
    }

    pub fn open_saved_document(&mut self, message_id: &str, cx: &mut Context<Self>) {
        let Some(path) = self.saved_document_path(message_id) else {
            return;
        };
        if path.is_file() {
            cx.open_with_system(&path);
        } else if let Some(scope) = self.document_scope(message_id) {
            self.saved_documents.remove(&scope);
            cx.notify();
            self.notify_user(
                crate::tr!(ThatFileIsNoLongerInDownloadsSaveItAgainToOpenIt),
                Tone::Problem,
                cx,
            );
        }
    }

    pub fn reveal_saved_document(&mut self, message_id: &str, cx: &mut Context<Self>) {
        let Some(path) = self.saved_document_path(message_id) else {
            return;
        };
        if path.is_file() {
            cx.reveal_path(&path);
        } else if let Some(scope) = self.document_scope(message_id) {
            self.saved_documents.remove(&scope);
            cx.notify();
            self.notify_user(
                crate::tr!(ThatFileIsNoLongerInDownloadsSaveItAgainToShowIt),
                Tone::Problem,
                cx,
            );
        }
    }

    /// The media this window holds for one message of one chat,
    /// wherever it is held: the viewer's own copy first (it may
    /// show an older shared item the timeline never loaded), then
    /// that chat's timeline, then its shared pages under either
    /// alias spelling. Message ids repeat across chats, so no
    /// other chat's copy is ever a candidate, however complete.
    /// Full bytes win over a preview copy of the same message.
    pub(super) fn held_message_media(
        &self,
        jid: &str,
        message_id: &str,
        cx: &App,
    ) -> Option<MediaContent> {
        let mut candidates: Vec<MediaContent> = Vec::new();
        if self.viewer.read(cx).jid() == Some(jid)
            && let Some(message) = self.media_viewer_message(cx)
            && message.id == message_id
            && let Some(media) = message.media
        {
            candidates.push(media);
        }
        if let Some(media) = self
            .chat_named(jid)
            .and_then(|chat| chat.messages.iter().find(|m| m.id == message_id))
            .and_then(|message| message.media.clone())
        {
            candidates.push(media);
        }
        for ((chat, _), page) in &self.shared_media {
            if chat != jid && !page.items.iter().any(|item| item.chat_jid == jid) {
                continue;
            }
            if let Some(media) = page
                .items
                .iter()
                .find(|item| item.message_id == message_id)
                .and_then(|item| item.media.clone())
            {
                candidates.push(media);
            }
        }
        candidates
            .iter()
            .find(|media| !media.data.is_empty() && !media.data_is_preview)
            .or_else(|| candidates.iter().find(|media| !media.data.is_empty()))
            .cloned()
    }

    pub fn save_media(&mut self, jid: &str, message_id: &str, cx: &mut Context<Self>) {
        let Some(media) = self.held_message_media(jid, message_id, cx) else {
            warn!("nothing to save for {message_id}");
            return;
        };

        let file_name = media
            .file_name
            .clone()
            .unwrap_or_else(|| default_media_name(message_id, &media.mime_type));
        let data = Arc::clone(&media.data);
        let id = message_id.to_string();
        let account = MediaAccount::capture(self);

        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let (text, tone) = match hand_to_user(cx, file_name.clone(), data).await {
                Ok(outcome) => {
                    info!("Media {id} handed off: {outcome:?}");
                    (
                        media_save_notice(&outcome, &file_name, crate::i18n::Language::current()),
                        Tone::Info,
                    )
                }
                Err(error) => {
                    warn!("Failed to save {id}: {error}");
                    (error, Tone::Problem)
                }
            };
            let _ = entity.update(cx, |app, cx| {
                if account.is_current(app) {
                    app.notify_user(text, tone, cx);
                }
            });
        })
        .detach();
    }

    pub fn video_player_state(&self, chat: &str, message_id: &str) -> Option<VideoPlayerState> {
        self.video_player(chat, message_id).map(|p| p.state())
    }

    pub fn video_progress(&self, chat: &str, message_id: &str) -> f32 {
        self.video_player(chat, message_id)
            .map_or(0.0, |player| player.progress())
    }

    pub fn video_current_frame(
        &self,
        chat: &str,
        message_id: &str,
    ) -> Option<Arc<gpui::RenderImage>> {
        self.video_player(chat, message_id)
            .and_then(|p| p.current_frame())
    }

    pub fn get_decoded_image(
        &self,
        message_id: &str,
        media: &MediaContent,
        cx: &App,
    ) -> Option<RetainedImage> {
        let (data, format) = (&media.data, mime_to_image_format(&media.mime_type)?);

        let cached = Cached {
            bytes: data.len(),
            format,
            preview: media.data_is_preview,
            identity: media_identity(data),
        };
        {
            let mut cache = self.decoded_images.borrow_mut();
            if let Some(at) = cache.get_index_of(message_id) {
                let hit = cache.get_index(at).is_some_and(|(_, (seen, image))| {
                    seen.bytes == cached.bytes
                        && seen.format == cached.format
                        && seen.preview == cached.preview
                        && (seen.identity == cached.identity
                            || image.bytes.as_slice() == data.as_slice())
                });
                if hit {
                    if let Some((_, (seen, _))) = cache.get_index_mut(at) {
                        seen.identity = cached.identity;
                    }
                    let last = cache.len() - 1;
                    cache.move_index(at, last);
                    return cache.get_index(last).map(|(_, (_, image))| image.clone());
                }
            }
        }

        if media.media_type == oxidezap_core::MediaType::Sticker
            && !media.data_is_preview
            && mime_to_image_format(&media.mime_type) == Some(gpui::ImageFormat::Webp)
            && !self.sticker_payload_is_valid(message_id, media)
        {
            return None;
        }

        let image = RetainedImage::new(Image::from_bytes(format, data.to_vec()));

        let pinned = [self.viewer.read(cx).current_id(), self.status_pane.shown()];
        let mut cache = self.decoded_images.borrow_mut();

        let cost = image.bytes.len();
        let mut held: usize = cache.values().map(|(seen, _)| seen.bytes).sum();
        while super::over_budget(held + cost, cache.len()) {
            let Some(at) = cache
                .keys()
                .position(|key| !pinned.contains(&Some(key.as_str())))
            else {
                break;
            };
            if let Some((_, evicted)) = cache.shift_remove_index(at) {
                held = held.saturating_sub(evicted.0.bytes);
            }
        }

        cache.shift_remove(message_id);
        cache.insert(message_id.to_string(), (cached, image.clone()));
        Some(image)
    }

    fn sticker_payload_is_valid(&self, message_id: &str, media: &MediaContent) -> bool {
        let cached = Cached {
            bytes: media.data.len(),
            format: mime_to_image_format(&media.mime_type).unwrap_or(gpui::ImageFormat::Png),
            preview: media.data_is_preview,
            identity: media_identity(&media.data),
        };
        {
            let mut validation = self.sticker_validation.borrow_mut();
            if let Some((seen, valid, bytes)) = validation.get_mut(message_id)
                && seen.bytes == cached.bytes
                && seen.format == cached.format
                && seen.preview == cached.preview
                && (seen.identity == cached.identity || bytes.as_slice() == media.data.as_slice())
            {
                seen.identity = cached.identity;
                return *valid;
            }
        }
        let valid = sticker_payload_is_valid(media);
        const STICKER_VALIDATION_CACHE_BYTES: usize = 64 * 1024 * 1024;
        if media.data.len() > STICKER_VALIDATION_CACHE_BYTES {
            return valid;
        }
        let mut validation = self.sticker_validation.borrow_mut();
        let mut held: usize = validation.values().map(|(_, _, bytes)| bytes.len()).sum();
        while validation.len() >= MAX_DECODED_IMAGES
            || held.saturating_add(media.data.len()) > STICKER_VALIDATION_CACHE_BYTES
        {
            let Some((_, (_, _, bytes))) = validation.shift_remove_index(0) else {
                break;
            };
            held = held.saturating_sub(bytes.len());
        }
        validation.insert(
            message_id.to_string(),
            (cached, valid, Arc::clone(&media.data)),
        );
        valid
    }

    pub fn toggle_video(
        &mut self,
        chat: String,
        message_id: String,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        // One player per video, however its chat was spelled:
        // the PN drawer and the LID timeline naming the same
        // message resolve to the same key, so the second open
        // resumes the first download instead of starting one.
        let key = self.player_key(&chat, &message_id);
        let player_state = self.video_players.get(&key).map(|p| p.state());

        self.audio_player.unlock();

        match player_state {
            Some(VideoPlayerState::Playing) => {
                if let Some(player) = self.video_players.get_mut(&key) {
                    player.pause();
                }
                self.audio_player.pause();
                self.active_media = ActiveMedia::None;
                self.release_idle_decoders();
                self.video_update_task = None;
            }
            Some(VideoPlayerState::Paused) => {
                let owns_audio = self.audio.video_key() == Some(&key);
                if !self.active_media.is_playing_video(&key) && !owns_audio {
                    self.stop_user_media();
                }
                self.pending_media_request = Some(PendingMedia::Video(key.clone()));

                let (needs_audio, audio_data) =
                    if let Some(player) = self.video_players.get_mut(&key) {
                        let resume_pos = player.current_time();
                        let needs = player.play();
                        let data = if needs {
                            player
                                .get_audio()
                                .map(|a| (a.samples.clone(), 0, a.sample_rate))
                        } else if !owns_audio {
                            player.get_audio().map(|a| {
                                let offset = ((resume_pos.as_secs_f64() * a.sample_rate as f64)
                                    as usize)
                                    .min(a.samples.len());
                                (a.samples.clone(), offset, a.sample_rate)
                            })
                        } else {
                            None
                        };
                        (needs, data)
                    } else {
                        return;
                    };

                self.active_media = ActiveMedia::Video { key: key.clone() };
                self.start_video_update_task(cx);

                if let Some((samples, from, sample_rate)) = audio_data {
                    info!(
                        "Playing video audio: {} samples at {} Hz",
                        samples.len() - from,
                        sample_rate
                    );
                    if let Err(e) = self
                        .audio_player
                        .play_samples(&samples[from..], sample_rate)
                    {
                        warn!("Failed to play video audio: {}", e);
                    } else {
                        self.audio = AudioHolder::VideoTrack { key: key.clone() };
                    }
                } else if !needs_audio && self.audio.video_key() == Some(&key) {
                    self.audio_player.resume();
                }
            }
            Some(VideoPlayerState::Idle) | Some(VideoPlayerState::Error) => {
                self.start_video_download(key, downloadable, cx);
            }
            Some(VideoPlayerState::Downloading) | Some(VideoPlayerState::Decoding) => {
                self.pending_media_request = Some(PendingMedia::Video(key));
            }
            None => {
                self.start_video_download(key, downloadable, cx);
            }
        }
        cx.notify();
    }

    fn start_video_download(
        &mut self,
        key: MediaKey,
        downloadable: DownloadableMedia,
        cx: &mut Context<Self>,
    ) {
        if let Some(reason) = crate::platform::video_decode_unavailable() {
            warn!("not downloading a video: {reason}");
            self.notify_user(reason.to_string(), Tone::Problem, cx);
            return;
        }
        let Some(client) = &self.client else {
            warn!("Cannot download video: client is unavailable");
            return;
        };
        let download_rx = client.download_downloadable_media(downloadable);
        let playing = self.playing_video_key().cloned();

        self.stop_user_media();
        self.pending_media_request = Some(PendingMedia::Video(key.clone()));

        if self.video_players.len() >= MAX_VIDEO_PLAYERS {
            let to_remove: Vec<_> = self
                .video_players
                .iter()
                .filter(|(held, player)| {
                    Some(*held) != playing.as_ref()
                        && **held != key
                        && !matches!(
                            player.state(),
                            VideoPlayerState::Downloading | VideoPlayerState::Decoding
                        )
                })
                .map(|(held, _)| held.clone())
                .take(MAX_VIDEO_PLAYERS / 2)
                .collect();
            for key in to_remove {
                self.video_players.remove(&key);
            }
        }

        let player = self.video_players.entry(key.clone()).or_default();
        let preparation = player.set_downloading();

        let key = key.clone();

        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            match download_with_timeout(download_rx).await {
                Ok(data) => {
                    info!("Video downloaded: {} bytes", data.len());

                    let current = entity
                        .update(cx, |app, cx| {
                            // Re-resolve: a shared page landing
                            // during the download taught the
                            // canonical spelling and moved the
                            // player and pending start to it; the
                            // captured alias finds neither.
                            let key = app.player_key(key.chat(), key.message_id());
                            let Some(player) = app
                                .video_players
                                .get_mut(&key)
                                .filter(|player| player.owns_preparation(&preparation))
                            else {
                                return false;
                            };
                            player.set_decoding();
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !current {
                        return;
                    }

                    let decode_result = crate::video::build_decoder(cx, data).await;

                    let _ = entity.update(cx, |app, cx| {
                        let key = app.player_key(key.chat(), key.message_id());
                        if !app
                            .video_players
                            .get(&key)
                            .is_some_and(|player| player.owns_preparation(&preparation))
                        {
                            return;
                        }
                        match decode_result {
                            Ok(mut decoder) => {
                                info!(
                                    "Video decoded: {} frames, {:.1}s",
                                    decoder.frame_count(),
                                    decoder.duration().as_secs_f64()
                                );

                                let audio = decoder.take_audio();

                                if let Some(player) = app.video_players.get_mut(&key) {
                                    player.load(decoder);
                                    if let Some(ref audio_data) = audio {
                                        player.set_audio(audio_data.clone());
                                    }
                                }

                                if let Some(jid) = app.selected_chat.clone() {
                                    app.invalidate_message_cache(&jid, cx);
                                }

                                let key_for_play = key.clone();
                                let audio_for_play = audio;
                                cx.spawn(async move |entity: WeakEntity<Self>, cx| {
                                    crate::platform::sleep(std::time::Duration::from_millis(16))
                                        .await;

                                    let _ =
                                        entity.update(cx, |app, cx| {
                                            let key_for_play = app.player_key(
                                                key_for_play.chat(),
                                                key_for_play.message_id(),
                                            );
                                            if app.pending_media_request.as_ref().is_some_and(
                                                |pending| pending.is_video(&key_for_play),
                                            ) && let Some(player) =
                                                app.video_players.get_mut(&key_for_play)
                                                && player.owns_preparation(&preparation)
                                                && player.state() == VideoPlayerState::Paused
                                            {
                                                let needs_audio = player.play();
                                                app.active_media = ActiveMedia::Video {
                                                    key: key_for_play.clone(),
                                                };
                                                app.start_video_update_task(cx);

                                                if needs_audio && let Some(audio) = audio_for_play {
                                                    info!(
                                                        "Playing video audio: {} samples at {} Hz",
                                                        audio.samples.len(),
                                                        audio.sample_rate
                                                    );
                                                    if let Err(e) = app.audio_player.play_samples(
                                                        &audio.samples,
                                                        audio.sample_rate,
                                                    ) {
                                                        warn!("Failed to play video audio: {}", e);
                                                    } else {
                                                        app.audio = AudioHolder::VideoTrack {
                                                            key: key_for_play.clone(),
                                                        };
                                                    }
                                                }
                                            }
                                            cx.notify();
                                        });
                                })
                                .detach();
                            }
                            Err(e) => {
                                error!("Failed to decode video: {}", e);
                                if let Some(player) = app.video_players.get_mut(&key) {
                                    player.set_error(e.to_string());
                                }
                            }
                        }
                        cx.notify();
                    });
                }
                Err(e) => {
                    error!("Failed to download video: {}", e);
                    let _ = entity.update(cx, |app, cx| {
                        let key = app.player_key(key.chat(), key.message_id());
                        if let Some(player) = app
                            .video_players
                            .get_mut(&key)
                            .filter(|player| player.owns_preparation(&preparation))
                        {
                            player.set_error(what_went_wrong(
                                crate::tr!(CouldNotDownloadThatVideo),
                                &e,
                            ));
                        }
                        cx.notify();
                    });
                }
            }
        })
        .detach();

        cx.notify();
    }
}

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
pub(super) struct DocumentScope {
    account: AccountId,
    chat: String,
    message_id: String,
}

struct MediaAccount {
    id: AccountId,
    generation: u64,
    identity: String,
}

impl MediaAccount {
    fn capture(app: &WhatsAppApp) -> Self {
        Self {
            id: app.account_selection.active,
            generation: app.document_state_generation,
            identity: app.account_scope(),
        }
    }

    fn is_current(&self, app: &WhatsAppApp) -> bool {
        self.id == app.account_selection.active
            && media_account_scope_matches(
                app.document_state_generation,
                &app.account_scope(),
                self.generation,
                &self.identity,
            )
    }
}

fn media_account_scope_matches(
    current_generation: u64,
    current_account: &str,
    expected_generation: u64,
    expected_account: &str,
) -> bool {
    if current_generation != expected_generation {
        return false;
    }
    if current_account == expected_account {
        return true;
    }

    let (Some((current_jid, current_lid)), Some((expected_jid, expected_lid))) = (
        current_account.split_once('|'),
        expected_account.split_once('|'),
    ) else {
        return false;
    };
    (expected_jid.is_empty() || expected_jid == current_jid)
        && (expected_lid.is_empty() || expected_lid == current_lid)
}

fn media_save_notice(
    outcome: &crate::platform::download::DownloadOutcome,
    file_name: &str,
    language: crate::i18n::Language,
) -> String {
    match outcome {
        crate::platform::download::DownloadOutcome::NativeFile(path) => {
            language.media_saved(path.display())
        }
        crate::platform::download::DownloadOutcome::BrowserDownloadRequested(_) => {
            language.media_download_requested(file_name)
        }
    }
}

fn say(entity: &WeakEntity<WhatsAppApp>, cx: &mut gpui::AsyncApp, text: String) {
    let _ = entity.update(cx, |app, cx| {
        app.notify_user(text, Tone::Problem, cx);
    });
}

async fn hand_to_user(
    cx: &mut gpui::AsyncApp,
    file_name: String,
    data: std::sync::Arc<Vec<u8>>,
) -> Result<crate::platform::download::DownloadOutcome, String> {
    if crate::platform::download::SAVES_OFF_THREAD {
        cx.background_spawn(async move { crate::platform::download::save(&file_name, &data) })
            .await
    } else {
        crate::platform::download::save(&file_name, &data)
    }
}

#[cfg(test)]
mod tests {
    use super::{RetainedGroup, media_recoverable, release_recoverable, retained_evictions};
    use oxidezap_core::{MediaType, fixtures};
    use std::sync::Arc;

    #[test]
    fn cache_only_bytes_release_and_keep_their_key() {
        let mut photo = fixtures::media(MediaType::Image);
        photo.data = Arc::new(vec![1, 2, 3]);
        assert!(!media_recoverable(&photo));
        assert_eq!(release_recoverable(&mut photo), 0);
        photo.cache_key = Some("full".into());
        assert!(media_recoverable(&photo));
        assert_eq!(release_recoverable(&mut photo), 3);
        assert!(photo.data.is_empty());
        assert_eq!(photo.cache_key.as_deref(), Some("full"));
    }

    /// An inline preview whose only source is its own evictable
    /// cache entry is irreplaceable: releasing it turned a
    /// daemon eviction into a permanently blank bubble. A
    /// downloadable or server-preview descriptor behind it is
    /// a real source and makes it releasable again.
    #[test]
    fn an_inline_preview_without_a_source_is_never_released() {
        let mut photo = fixtures::media(MediaType::Image);
        photo.data = Arc::new(vec![1, 2, 3]);
        photo.data_is_preview = true;
        photo.preview_cache_key = Some("thumb".into());
        assert!(!media_recoverable(&photo));
        assert_eq!(release_recoverable(&mut photo), 0);
        assert_eq!(photo.data.as_slice(), [1, 2, 3]);

        let downloadable: oxidezap_core::DownloadableMedia =
            serde_json::from_value(serde_json::json!({
                "direct_path":"/v/t62", "media_key":[1], "file_enc_sha256":[2],
                "file_sha256":[], "file_length":3, "mime_type":"image/jpeg",
                "duration_secs":null, "download_type":"image"
            }))
            .unwrap();
        photo.downloadable = Some(downloadable);
        assert!(media_recoverable(&photo));
        assert_eq!(release_recoverable(&mut photo), 3);
        assert!(photo.data.is_empty());
        assert_eq!(photo.preview_cache_key.as_deref(), Some("thumb"));
    }

    fn group(
        payload: usize,
        weight: usize,
        tier: u8,
        visible_index: usize,
        timestamp_ms: i64,
    ) -> RetainedGroup {
        RetainedGroup {
            payload,
            weight,
            tier,
            visible_index,
            timestamp_ms,
            evictable: true,
        }
    }

    /// One budget across every holder, viewport first in
    /// display order but not exempt, then the surface's newest,
    /// then the rest: scrolling to older tiles evicts the newer
    /// off-screen files instead of stacking on top of them, and
    /// two visible album tiles are kept or let go together by
    /// display order, never one evicting the other in a loop.
    #[test]
    fn one_budget_keeps_the_viewport_then_the_newest() {
        // Budget 12. Visible older tiles o1, o2 (4 each), newer
        // off-screen n1..n3 (4 each), an unrelated chat's file.
        let groups = vec![
            group(1, 4, 1, 0, 10),
            group(2, 4, 1, 1, 20),
            group(3, 4, 2, usize::MAX, 300),
            group(4, 4, 2, usize::MAX, 200),
            group(5, 4, 2, usize::MAX, 100),
            group(6, 4, 3, usize::MAX, 400),
        ];
        assert_eq!(retained_evictions(&groups, 12), [4, 5, 6]);

        // The viewport alone exceeds the budget: display order
        // decides and the excess goes. A smaller off-screen
        // file that fits the remaining room is still kept —
        // the budget is a ceiling, not a reservation.
        let groups = vec![
            group(1, 8, 1, 0, 10),
            group(2, 8, 1, 1, 20),
            group(3, 4, 2, usize::MAX, 300),
        ];
        assert_eq!(retained_evictions(&groups, 12), [2]);

        // Irreplaceable bytes are kept and counted: they spend
        // the budget the evictable ones then cannot use.
        let mut irreplaceable = group(1, 10, 1, 0, 10);
        irreplaceable.evictable = false;
        let groups = vec![irreplaceable, group(2, 4, 2, usize::MAX, 300)];
        assert_eq!(retained_evictions(&groups, 12), [2]);

        // Counted first, wherever they sit in priority order:
        // a visible recoverable photo ahead of an irreplaceable
        // file used to be kept before the file was counted, so
        // the sweep held 14 against a budget of 12 every time
        // instead of freeing the photo. A smaller recoverable
        // file that fits beside the irreplaceable one stays.
        let mut irreplaceable = group(2, 6, 3, usize::MAX, 10);
        irreplaceable.evictable = false;
        let groups = vec![
            group(1, 8, 1, 0, 20),
            irreplaceable,
            group(3, 4, 2, usize::MAX, 300),
        ];
        assert_eq!(retained_evictions(&groups, 12), [1]);
    }
}
