//! Global full-window Status overlays (`StatusOverlay`):
//! - Auto-playing Status Viewer (with video/audio playback & 50ms progress tick)
//! - Text & Photo/Video Status Composers (+ `Post to channel` modal)
//! - Status Privacy Contact Picker modal
//!
//! Mounted once at the root of `WorkspaceScreen` so clicking a contact's
//! status ring in `ChatListColumn` opens their Status Viewer directly from
//! the Chats page as well as from the Status page.

use std::time::Duration;

use gpui::{
    App, AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, ScrollHandle,
    Subscription, Task, Window, div, prelude::FluentBuilder as _,
};
use oxidezap_core::{ChatMessage, MediaType, StatusAuthor, StatusFeed};

use super::{composer, current_feed, privacy, viewer};
use crate::stores::{self, StatusStore, StatusViewerState};
use crate::video::VideoPlayer;
use crate::widgets::{InputEvent, TextInputState};

pub(super) struct ActiveSlide<'a> {
    pub author: &'a StatusAuthor,
    pub index: usize,
    pub message: &'a ChatMessage,
}

impl<'a> ActiveSlide<'a> {
    fn resolve(feed: &'a StatusFeed, viewer: &StatusViewerState) -> Option<Self> {
        let author = if viewer.viewing_mine {
            feed.mine()?
        } else {
            feed.author(&viewer.author_jid)?
        };
        let (index, message) = feed
            .updates_of(author)
            .enumerate()
            .find(|(_, msg)| msg.id == viewer.message_id)?;
        Some(Self {
            author,
            index,
            message,
        })
    }
}

enum SlideAsset {
    Photo(std::sync::Arc<gpui::RenderImage>),
    Voice(oxidezap_audio::VoiceClip),
    Failed,
}

enum SlideDecoder {
    Photo,
    Voice(oxidezap_audio::VoiceDecoder),
}

enum SourceMiss {
    Corrupt,
    Unsupported,
}

fn voice_result(
    result: Result<oxidezap_audio::VoiceClip, oxidezap_audio::PlayerError>,
) -> Result<SlideAsset, SourceMiss> {
    use oxidezap_audio::PlayerError;
    match result {
        Ok(clip) => Ok(SlideAsset::Voice(clip)),
        Err(PlayerError::EmptyAudio | PlayerError::DecodeError(_)) => Err(SourceMiss::Corrupt),
        Err(PlayerError::NoSupportedConfig) => Err(SourceMiss::Unsupported),
        Err(_) => Ok(SlideAsset::Failed),
    }
}

impl SlideDecoder {
    async fn prepare(
        &self,
        cx: &mut gpui::AsyncApp,
        bytes: std::sync::Arc<Vec<u8>>,
    ) -> Result<SlideAsset, SourceMiss> {
        match self {
            Self::Photo => cx
                .background_spawn(async move { crate::utils::status_photo(&bytes) })
                .await
                .map(SlideAsset::Photo)
                .ok_or(SourceMiss::Corrupt),
            Self::Voice(decoder) => {
                let prepared = cx
                    .background_spawn(async move { oxidezap_audio::VoiceDecoder::prepare(bytes) })
                    .await;
                voice_result(match prepared {
                    Ok(data) => decoder.finish(data).await,
                    Err(error) => Err(error),
                })
            }
        }
    }
}

// Native playback starts a slice at the unmute offset. Web Audio keeps
// the entire clip. Both clocks agree on how much audio remains.
fn voice_position_ms(duration_ms: u64, total: f32, elapsed: f32) -> u64 {
    let remaining = ((total - elapsed).max(0.0) * 1000.0).round() as u64;
    duration_ms.saturating_sub(remaining)
}

pub struct StatusOverlay {
    picker_scroll: ScrollHandle,
    pub(super) viewer_caption_scroll: ScrollHandle,
    privacy_search_input: Entity<TextInputState>,
    pub(super) viewer_reply_input: Entity<TextInputState>,
    pub(super) composer_text_input: Entity<TextInputState>,
    pub(super) composer_caption_input: Entity<TextInputState>,
    pub(super) video_player: Option<VideoPlayer>,
    audio_player: oxidezap_audio::AudioPlayer,
    active_video_msg_id: Option<String>,
    media_task: Option<Task<()>>,
    asset: Option<SlideAsset>,
    last_open_seq: u64,
    autoplay_task: Option<Task<()>>,
    _input_subs: Vec<Subscription>,
}

impl StatusOverlay {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chats = stores::chats(cx);
        let timeline = stores::timeline(cx);
        let session = stores::session(cx);
        let status = stores::status(cx);

        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&timeline, |this, _, cx| {
            if stores::status(cx).read(cx).viewer().is_some()
                && this.active_viewer_message(cx).is_none()
            {
                this.stop_viewer(cx);
            } else {
                cx.notify();
            }
        })
        .detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        let mut account_generation = status.read(cx).account_generation();
        cx.observe(&status, move |this, st, cx| {
            if account_generation != st.read(cx).account_generation() {
                account_generation = st.read(cx).account_generation();
                this.autoplay_task = None;
                this.release_media(cx);
                for input in [
                    &this.composer_text_input,
                    &this.composer_caption_input,
                    &this.privacy_search_input,
                    &this.viewer_reply_input,
                ] {
                    input.update(cx, |i, cx| i.clear(cx));
                }
            }
            if st.read(cx).can_resume_privacy()
                && stores::nav(cx).read(cx).active_page() == stores::NavPage::Status
            {
                st.update(cx, |s, cx| s.resume_drafts(cx));
            }
            let open_seq = st.read(cx).viewer().map(|v| v.open_seq);
            if let Some(seq) = open_seq
                && seq != this.last_open_seq
            {
                this.last_open_seq = seq;
                this.viewer_reply_input.update(cx, |i, cx| i.clear(cx));
                this.release_media(cx);
                let Some((_, msg)) = this.active_viewer_message(cx) else {
                    this.stop_viewer(cx);
                    return;
                };
                // Resume in the opening gesture, before any download or decode.
                if st.read(cx).viewer().is_some_and(|v| !v.muted) {
                    this.unlock_audio();
                }
                if st.read(cx).viewer().is_some_and(|v| v.viewing_mine) {
                    crate::hooks::load_status_viewers(msg.id, cx);
                }
                this.restart_autoplay_if_needed(cx);
            } else if open_seq.is_none() && this.autoplay_task.is_some() {
                this.autoplay_task = None;
                this.release_media(cx);
            }
            cx.notify();
        })
        .detach();

        let privacy_search_input =
            cx.new(|cx| TextInputState::new(crate::tr!(SearchNameOrNumber), cx));
        let viewer_reply_input =
            cx.new(|cx| TextInputState::new(crate::tr!(TypeAReply), cx).max_len(1024));
        let composer_text_input =
            cx.new(|cx| TextInputState::new(crate::tr!(TypeAStatus), cx).max_len(700));
        let composer_caption_input =
            cx.new(|cx| TextInputState::new(crate::tr!(AddACaption), cx).max_len(1024));

        let mut subs = Vec::new();
        subs.push(
            cx.subscribe(&privacy_search_input, |_, _, _: &InputEvent, cx| {
                cx.notify();
            }),
        );
        subs.push(
            cx.subscribe(&viewer_reply_input, |this, input, ev: &InputEvent, cx| {
                if let InputEvent::Change(_) = ev {
                    cx.notify();
                }
                if let InputEvent::Submit(text) = ev {
                    let trimmed = text.trim().to_string();
                    if !trimmed.is_empty()
                        && let Some((author_jid, msg)) = this.active_viewer_message(cx)
                        && !author_jid.is_empty()
                    {
                        crate::hooks::reply_to_status(author_jid, &msg, trimmed, cx);
                        input.update(cx, |i, cx| i.clear(cx));
                        stores::status(cx).update(cx, |st, cx| {
                            st.update_viewer(
                                |v| v.reply_toast = Some(crate::tr!(ReplySent).to_string()),
                                cx,
                            );
                        });
                        this.restart_autoplay_if_needed(cx);
                    }
                }
            }),
        );
        subs.push(
            cx.subscribe(&composer_text_input, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change(_)) {
                    cx.notify();
                }
            }),
        );
        subs.push(
            cx.subscribe(&composer_caption_input, |_, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change(_)) {
                    cx.notify();
                }
            }),
        );

        Self {
            picker_scroll: ScrollHandle::new(),
            viewer_caption_scroll: ScrollHandle::new(),
            privacy_search_input,
            viewer_reply_input,
            composer_text_input,
            composer_caption_input,
            video_player: None,
            audio_player: oxidezap_audio::AudioPlayer::new(),
            active_video_msg_id: None,
            media_task: None,
            asset: None,
            last_open_seq: 0,
            autoplay_task: None,
            _input_subs: subs,
        }
    }

    /// Handle Escape key inside any open Status overlay (viewer, composer, picker).
    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        let status_entity = stores::status(cx);
        let (has_viewer, cap_expanded, menu_open, emoji_open, has_composer, has_picker) = {
            let st = status_entity.read(cx);
            let v = st.viewer();
            (
                v.is_some(),
                v.is_some_and(|v| v.caption_expanded),
                v.is_some_and(|v| v.menu_open),
                v.is_some_and(|v| v.emoji_open),
                st.composer().is_some(),
                st.privacy_picker_mode().is_some(),
            )
        };
        if menu_open || emoji_open {
            status_entity.update(cx, |st, cx| {
                st.update_viewer(
                    |v| {
                        v.menu_open = false;
                        v.emoji_open = false;
                    },
                    cx,
                );
            });
            return true;
        }
        if cap_expanded {
            status_entity.update(cx, |st, cx| {
                st.update_viewer(|v| v.caption_expanded = false, cx);
            });
            return true;
        }
        if has_viewer {
            self.stop_viewer(cx);
            return true;
        }
        if has_picker {
            status_entity.update(cx, |st, cx| st.close_privacy_picker(cx));
            return true;
        }
        if has_composer {
            status_entity.update(cx, |st, cx| st.close_composer(cx));
            return true;
        }
        false
    }

    /// Handle Left / Right / Space keys inside the Status Viewer when the reply
    /// input is not focused.
    pub fn handle_keystroke(&mut self, key: &str, window: &Window, cx: &mut Context<Self>) -> bool {
        if stores::status(cx).read(cx).viewer().is_none() {
            return false;
        }
        if self.viewer_reply_input.read(cx).is_focused(window) {
            return false;
        }
        match key {
            "left" => {
                self.step_viewer(false, cx);
                true
            }
            "right" => {
                self.step_viewer(true, cx);
                true
            }
            "space" => {
                self.toggle_playback(cx);
                true
            }
            _ => false,
        }
    }

    /// True once the active status slide's media is fully ready to play / count down.
    pub(super) fn is_active_media_ready(&self, msg: &ChatMessage, _cx: &App) -> bool {
        let Some(media) = msg.media.as_ref() else {
            return true;
        };
        match media.media_type {
            MediaType::Video => {
                self.active_video_msg_id.as_deref() == Some(msg.id.as_str())
                    && self.video_player.as_ref().is_some_and(|vp| vp.has_frame())
            }
            MediaType::Audio => matches!(self.asset, Some(SlideAsset::Voice(_))),
            _ => matches!(self.asset, Some(SlideAsset::Photo(_))),
        }
    }

    pub(super) fn load_failed(&self) -> bool {
        matches!(self.asset, Some(SlideAsset::Failed))
            || self
                .video_player
                .as_ref()
                .is_some_and(|p| p.state().is_error() && !p.has_frame())
    }

    pub(super) fn photo(&self) -> Option<gpui::ImageSource> {
        match &self.asset {
            Some(SlideAsset::Photo(image)) => Some(gpui::ImageSource::Render(image.clone())),
            _ => None,
        }
    }

    pub(super) fn release_media(&mut self, cx: &mut Context<Self>) {
        self.media_task = None;
        self.active_video_msg_id = None;
        match self.asset.take() {
            Some(SlideAsset::Photo(image)) => crate::utils::queue_gpu_drop(image),
            Some(SlideAsset::Voice(_)) => self.audio_player.stop(),
            _ => {}
        }
        if self.video_player.take().is_some() {
            self.audio_player.stop();
            stores::timeline(cx).update(cx, |tl, cx| tl.retry_video_posters(cx));
        }
    }

    pub(super) fn stop_viewer(&mut self, cx: &mut Context<Self>) {
        self.autoplay_task = None;
        self.release_media(cx);
        stores::status(cx).update(cx, |st, cx| st.close_viewer(cx));
        cx.notify();
    }

    fn active_viewer_message(&self, cx: &App) -> Option<(String, ChatMessage)> {
        let store = stores::status(cx);
        let v = store.read(cx).viewer()?;
        let feed = current_feed(cx, oxidezap_core::time::now_utc());
        let active = ActiveSlide::resolve(&feed, v)?;
        Some((active.author.jid.clone(), active.message.clone()))
    }

    pub(super) fn step_viewer(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(current) = stores::status(cx).read(cx).viewer().cloned() else {
            return;
        };
        let feed = current_feed(cx, oxidezap_core::time::now_utc());
        let Some(active) = ActiveSlide::resolve(&feed, &current) else {
            self.stop_viewer(cx);
            return;
        };
        let next = if forward && active.index + 1 < active.author.updates.len() {
            Some((active.author, active.index + 1))
        } else if !forward && active.index > 0 {
            Some((active.author, active.index - 1))
        } else if current.viewing_mine {
            None
        } else {
            let authors = feed.authors();
            let pos = authors.iter().position(|a| a.jid == current.author_jid);
            if forward {
                pos.and_then(|i| authors.get(i + 1)).map(|a| (a, 0))
            } else {
                pos.and_then(|i| i.checked_sub(1))
                    .and_then(|i| authors.get(i))
                    .map(|a| (a, a.updates.len().saturating_sub(1)))
            }
        };
        let Some((author, index)) = next else {
            if forward {
                self.stop_viewer(cx);
            }
            return;
        };
        let Some(message) = feed.updates_of(author).nth(index) else {
            self.stop_viewer(cx);
            return;
        };
        let msg_id = message.id.clone();
        let viewing_mine = current.viewing_mine;
        self.viewer_reply_input.update(cx, |i, cx| i.clear(cx));
        self.release_media(cx);
        stores::status(cx).update(cx, |st, cx| {
            st.step_or_open_viewer(
                author.jid.clone(),
                msg_id.clone(),
                StatusStore::slide_duration_ms(message),
                viewing_mine,
                false,
                forward,
                cx,
            );
        });
        if !viewing_mine && !message.is_read {
            crate::hooks::mark_status_watched(vec![msg_id], cx);
        } else if viewing_mine {
            crate::hooks::load_status_viewers(msg_id, cx);
        }
        self.restart_autoplay_if_needed(cx);
    }

    pub(super) fn unlock_audio(&mut self) {
        self.audio_player.unlock();
    }

    pub(super) fn toggle_playback(&mut self, cx: &mut Context<Self>) {
        if stores::status(cx)
            .read(cx)
            .viewer()
            .is_some_and(|v| v.paused && !v.muted)
        {
            self.unlock_audio();
        }
        stores::status(cx).update(cx, |st, cx| st.update_viewer(|v| v.paused = !v.paused, cx));
    }

    fn playback_paused(&self, viewer: &StatusViewerState, cx: &App) -> bool {
        viewer.paused
            || viewer.menu_open
            || viewer.emoji_open
            || viewer.caption_expanded
            || viewer.viewers_sheet_open
            || !self.viewer_reply_input.read(cx).value().is_empty()
    }

    fn voice_finished(&self, viewer: &StatusViewerState) -> bool {
        // Pausing after the last full buffer drops the stream before it can
        // report completion. An active player still owns its final samples.
        self.audio_player.is_finished()
            || (!self.audio_player.is_active() && viewer.progress_ms >= viewer.duration_ms)
    }

    fn advance_video(&mut self, msg: &ChatMessage, cx: &mut Context<Self>) -> bool {
        if self.active_video_msg_id.as_deref() != Some(&msg.id) {
            return false;
        }
        let Some(player) = self.video_player.as_mut() else {
            return false;
        };
        player.update();
        // Completion resets the playback clock and leaves the player paused.
        if player.is_completed() || (player.state().is_error() && player.has_frame()) {
            self.step_viewer(true, cx);
            return true;
        }
        false
    }

    fn restart_autoplay_if_needed(&mut self, cx: &mut Context<Self>) {
        self.autoplay_task = None;
        if stores::status(cx).read(cx).viewer().is_none() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            let mut last = wacore::time::Instant::now();
            loop {
                crate::platform::sleep(Duration::from_millis(100)).await;
                let now = wacore::time::Instant::now();
                let dt_ms = now.saturating_duration_since(last).as_millis() as u64;
                last = now;

                let action = this.update(cx, |overlay, cx| {
                    let Some(v) = stores::status(cx).read(cx).viewer().cloned() else {
                        return 0u8;
                    };
                    if overlay.playback_paused(&v, cx) {
                        // A browser decoder may deliver its first frame after pause.
                        if let Some(player) = &mut overlay.video_player
                            && player.state().is_paused()
                            && !player.has_frame()
                        {
                            player.update();
                            if player.has_frame() {
                                cx.notify();
                            }
                        }
                        return 1u8;
                    }
                    let Some((_author, active_msg)) = overlay.active_viewer_message(cx) else {
                        overlay.stop_viewer(cx);
                        return 0u8;
                    };
                    if overlay.advance_video(&active_msg, cx) {
                        return 0u8;
                    }
                    let media_ready = overlay.is_active_media_ready(&active_msg, cx);
                    if !media_ready {
                        return 1u8;
                    }
                    let is_video = active_msg
                        .media
                        .as_ref()
                        .is_some_and(|m| m.media_type == MediaType::Video);
                    if is_video
                        && let Some(vp) = overlay.video_player.as_ref()
                        && vp.duration().as_millis() > 0
                    {
                        let cur_ms = vp.current_time().as_millis() as u64;
                        let dur_ms = vp.duration().as_millis() as u64;
                        stores::status(cx).update(cx, |st, cx| {
                            st.update_viewer(
                                |state| {
                                    state.progress_ms = cur_ms.min(dur_ms);
                                    state.duration_ms = dur_ms;
                                    if cur_ms > 2_000 {
                                        state.reply_toast = None;
                                    }
                                },
                                cx,
                            );
                        });
                        cx.notify();
                        return 1u8;
                    }
                    let next_ms = if !v.muted && matches!(overlay.asset, Some(SlideAsset::Voice(_)))
                    {
                        let player = &overlay.audio_player;
                        if player.playback_error().is_some() {
                            overlay.audio_player.stop();
                            overlay.asset = Some(SlideAsset::Failed);
                            cx.notify();
                            return 1u8;
                        }
                        if overlay.voice_finished(&v) {
                            overlay.step_viewer(true, cx);
                            return 0u8;
                        }
                        if !player.is_playing() {
                            return 1u8;
                        }
                        if player.output_suspended() {
                            overlay.audio_player.stop();
                            stores::status(cx)
                                .update(cx, |st, cx| st.update_viewer(|v| v.paused = true, cx));
                            return 1u8;
                        }
                        voice_position_ms(v.duration_ms, player.total_secs(), player.elapsed_secs())
                    } else {
                        let next = v.progress_ms.saturating_add(dt_ms);
                        if next >= v.duration_ms {
                            overlay.step_viewer(true, cx);
                            return 0u8;
                        }
                        next
                    };
                    stores::status(cx).update(cx, |st, cx| {
                        st.update_viewer(
                            |state| {
                                state.progress_ms = next_ms;
                                if next_ms > 2_000 {
                                    state.reply_toast = None;
                                }
                            },
                            cx,
                        );
                    });
                    cx.notify();
                    1u8
                });
                match action {
                    Ok(1) => {}
                    _ => break,
                }
            }
        });
        self.autoplay_task = Some(task);
    }

    fn sync_active_media(
        &mut self,
        msg: &ChatMessage,
        viewer: &StatusViewerState,
        cx: &mut Context<Self>,
    ) {
        let Some(media) = msg.media.as_ref() else {
            self.release_media(cx);
            return;
        };
        if self.media_task.is_none() && self.video_player.is_none() && self.asset.is_none() {
            let id = msg.id.clone();
            let slide = viewer.slide_seq;
            let generation = stores::status(cx).read(cx).account_generation();
            let current = move |cx: &App| {
                let status = stores::status(cx);
                let st = status.read(cx);
                st.account_generation() == generation
                    && st.viewer().is_some_and(|v| v.slide_seq == slide)
            };
            let key = media.cache_key.clone();
            let client = stores::session(cx).read(cx).client_arc();
            let dl = media.downloadable.clone();
            let kind = media.media_type.clone();
            if kind == MediaType::Video {
                let local = stores::timeline(cx)
                    .read(cx)
                    .video_sources(&id, media)
                    .collect::<smallvec::SmallVec<[_; 3]>>();
                let mut player = VideoPlayer::new();
                player.set_downloading();
                self.video_player = Some(player);
                self.active_video_msg_id = Some(id.clone());
                self.media_task = Some(cx.spawn(async move |this, cx| {
                    let result = crate::hooks::media_queue::load_video(
                        cx,
                        local,
                        key,
                        dl,
                        client,
                        |cx, stage| {
                            this.update(cx, |overlay, cx| {
                                if !current(cx) {
                                    return false;
                                }
                                let Some(player) = &mut overlay.video_player else {
                                    return false;
                                };
                                player.set_load_stage(stage);
                                cx.notify();
                                true
                            })
                            .unwrap_or(false)
                        },
                    )
                    .await;
                    let _ = this.update(cx, |overlay, cx| {
                        if !current(cx) {
                            return;
                        }
                        let Some(player) = &mut overlay.video_player else {
                            return;
                        };
                        match result {
                            Ok((mut decoder, _)) => {
                                if let Some(audio) = decoder.take_audio() {
                                    player.set_audio(audio);
                                }
                                player.load(decoder);
                                if let Some(poster) = player.poster() {
                                    stores::timeline(cx)
                                        .update(cx, |tl, cx| tl.apply_video_poster(id, poster, cx));
                                }
                            }
                            Err(error) => player.set_error(error.to_string()),
                        }
                        cx.notify();
                    });
                }));
            } else {
                let decoder = if kind == MediaType::Audio {
                    let Ok(decoder) = self.audio_player.voice_decoder() else {
                        self.asset = Some(SlideAsset::Failed);
                        return;
                    };
                    SlideDecoder::Voice(decoder)
                } else {
                    SlideDecoder::Photo
                };
                let downloaded = stores::timeline(cx).read(cx).downloaded_media_for(&id);
                let inline =
                    (!media.data_is_preview && !media.data.is_empty()).then(|| media.data.clone());
                self.media_task = Some(cx.spawn(async move |this, cx| {
                    let mut asset = Err(SourceMiss::Corrupt);
                    let mut unsupported = false;
                    for bytes in downloaded.into_iter().chain(inline) {
                        asset = decoder.prepare(cx, bytes).await;
                        unsupported |= matches!(asset, Err(SourceMiss::Unsupported));
                        if asset.is_ok() {
                            break;
                        }
                    }
                    let mut rejected = None;
                    if asset.is_err()
                        && let (Some(client), Some(key)) = (&client, key)
                        && let Ok(Ok(bytes)) = client
                            .media_cache()
                            .read_deferred(&key, crate::hooks::media_queue::MAX_VIDEO_BYTES)
                            .await
                    {
                        asset = decoder.prepare(cx, bytes).await;
                        match asset {
                            Err(SourceMiss::Corrupt) => rejected = Some(key),
                            Err(SourceMiss::Unsupported) => unsupported = true,
                            Ok(_) => {}
                        }
                    }
                    if asset.is_err()
                        && let Some(dl) = dl
                    {
                        let hash = dl.content_hash().to_vec();
                        if !hash.is_empty()
                            && let Ok(Some(bytes)) =
                                crate::session::read_persistent_media_async(hash.clone()).await
                        {
                            asset = decoder.prepare(cx, std::sync::Arc::new(bytes)).await;
                        }
                        if asset.is_err()
                            && (rejected.is_some()
                                || (!unsupported && !matches!(asset, Err(SourceMiss::Unsupported))))
                            && cx.update(|cx| current(cx))
                            && let Some(client) = client
                            && let Ok(Ok(bytes)) =
                                client.download_after_cache_read(dl, rejected).await
                        {
                            asset = decoder.prepare(cx, bytes.clone()).await;
                            if matches!(asset, Ok(SlideAsset::Photo(_) | SlideAsset::Voice(_)))
                                && !hash.is_empty()
                                && cx.update(|cx| current(cx))
                            {
                                crate::session::write_persistent_media_async(hash, bytes);
                            }
                        }
                    }
                    let _ = this.update(cx, |overlay, cx| {
                        if current(cx) {
                            if let Ok(SlideAsset::Voice(clip)) = &asset {
                                let duration_ms = (clip.duration().as_millis() as u64).max(1);
                                stores::status(cx).update(cx, |st, cx| {
                                    st.update_viewer(|v| v.duration_ms = duration_ms, cx);
                                });
                            }
                            overlay.asset = Some(asset.unwrap_or(SlideAsset::Failed));
                            cx.notify();
                        }
                    });
                }));
            }
        }

        let paused = self.playback_paused(viewer, cx);
        if let Some(SlideAsset::Voice(clip)) = &self.asset {
            let elapsed = Duration::from_millis(viewer.progress_ms);
            if paused || viewer.muted {
                if self.audio_player.is_active() {
                    self.audio_player.stop();
                }
            } else if !self.audio_player.is_active()
                && !self.voice_finished(viewer)
                && elapsed < clip.duration()
                && clip.play_from(&mut self.audio_player, elapsed).is_err()
            {
                self.audio_player.stop();
                self.asset = Some(SlideAsset::Failed);
                cx.notify();
            }
        }
        if let Some(ref mut vp) = self.video_player {
            let should_play =
                !paused && vp.has_frame() && !vp.is_completed() && !vp.state().is_error();
            let playing = vp.state().is_playing();
            if should_play && vp.state().is_paused() {
                vp.play();
            } else if !should_play && playing {
                vp.pause();
            }

            if viewer.muted || !should_play {
                self.audio_player.stop();
            } else if vp.state().is_playing() && !self.audio_player.is_active() {
                vp.start_audio(&mut self.audio_player);
            }
        }
    }
}

impl Render for StatusOverlay {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::StatusOverlay,
        );
        let (viewer_state, composer_state, privacy_picker_mode) = {
            let st = stores::status(cx);
            let store = st.read(cx);
            (
                store.viewer().cloned(),
                store.composer().cloned(),
                store.privacy_picker_mode(),
            )
        };

        if viewer_state.is_none() && composer_state.is_none() && privacy_picker_mode.is_none() {
            return div();
        }

        let now = oxidezap_core::time::now_utc();
        let viewer_overlay = viewer_state.as_ref().and_then(|v| {
            let feed = current_feed(cx, now);
            if let Some(active) = ActiveSlide::resolve(&feed, v) {
                self.sync_active_media(active.message, v, cx);
                Some(viewer::render_status_viewer(
                    self, v, active, now, window, cx,
                ))
            } else {
                // A paused slide can expire without a timeline notification.
                let slide = v.slide_seq;
                cx.defer_in(window, move |this, _, cx| {
                    if stores::status(cx)
                        .read(cx)
                        .viewer()
                        .is_some_and(|v| v.slide_seq == slide)
                        && this.active_viewer_message(cx).is_none()
                    {
                        this.stop_viewer(cx);
                    }
                });
                None
            }
        });

        let picker_overlay = privacy_picker_mode.map(|mode| {
            privacy::render_privacy_picker_modal(
                mode,
                self.privacy_search_input.clone(),
                self.picker_scroll.clone(),
                cx,
            )
        });
        let composer_overlay = composer_state.as_ref().map(|c| {
            let admin_channels = stores::chats(cx).read(cx).owned_or_admin_channels();
            composer::render_status_composer(self, c, &admin_channels, window, cx)
        });

        div()
            .when_some(picker_overlay, |el, ov| el.child(ov))
            .when_some(viewer_overlay, |el, ov| el.child(ov))
            .when_some(composer_overlay, |el, ov| el.child(ov))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stores::{NavPage, StatusPrivacyOption};
    use oxidezap_core::{STATUS_BROADCAST_JID, fixtures};

    #[cfg(not(target_family = "wasm"))]
    fn with_status_video(
        cx: &mut gpui::TestAppContext,
        check: impl FnOnce(
            &mut StatusOverlay,
            &ChatMessage,
            &mut StatusViewerState,
            &mut Context<StatusOverlay>,
        ),
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let mut clip = fixtures::message("clip", fixtures::PEER, "");
        clip.media = Some(fixtures::media(MediaType::Video));
        clip.timestamp = oxidezap_core::time::now_utc();
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |t, cx| {
                t.set_test_messages(STATUS_BROADCAST_JID, vec![clip.clone()], cx)
            });
            stores::status(cx).update(cx, |s, cx| {
                s.open_viewer(fixtures::PEER.into(), "clip".into(), 5000, false, cx)
            });
        });
        overlay.update(cx, |v, cx| {
            let mut viewer = stores::status(cx).read(cx).viewer().unwrap().clone();
            let decoder =
                crate::video::StreamingVideoDecoder::new(&crate::video::synthetic_video()).unwrap();
            let mut player = VideoPlayer::new();
            player.load(decoder);
            player.play();
            v.video_player = Some(player);
            v.active_video_msg_id = Some(clip.id.clone());
            check(v, &clip, &mut viewer, cx);
        });
    }

    #[test]
    fn unmuted_voice_progress_follows_playback_not_the_poll_interval() {
        assert_eq!(voice_position_ms(2000, 2.0, 0.0), 0);
        assert_eq!(voice_position_ms(2000, 2.0, 1.95), 1950);
        assert_eq!(voice_position_ms(2000, 0.5, 0.45), 1950);
    }

    #[test]
    fn unsupported_voice_keeps_other_sources_eligible() {
        assert!(matches!(
            voice_result(Err(oxidezap_audio::PlayerError::NoSupportedConfig)),
            Err(SourceMiss::Unsupported)
        ));
    }

    #[test]
    fn only_unreadable_voice_data_allows_cache_replacement() {
        use oxidezap_audio::PlayerError;
        for error in [
            PlayerError::EmptyAudio,
            PlayerError::DecodeError("corrupt".into()),
        ] {
            assert!(matches!(voice_result(Err(error)), Err(SourceMiss::Corrupt)));
        }
        for error in [
            PlayerError::NoOutputDevice,
            PlayerError::DeviceError("offline".into()),
            PlayerError::StreamError("stream".into()),
        ] {
            assert!(matches!(voice_result(Err(error)), Ok(SlideAsset::Failed)));
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn voice_slide_uses_decoded_duration_even_when_muted(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let mut msg = fixtures::message("voice", fixtures::PEER, "");
        msg.timestamp = oxidezap_core::time::now_utc();
        let note = oxidezap_audio::RecordedAudio {
            samples: vec![0.0; 32000],
            sample_rate: 16000,
            duration_secs: 2,
        }
        .prepare();
        let mut media = fixtures::media(MediaType::Audio);
        media.duration_secs = Some(2);
        media.adopt_full_bytes(std::sync::Arc::new(
            oxidezap_audio::encode_to_opus_ogg(&note).unwrap(),
        ));
        msg.media = Some(media);
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(STATUS_BROADCAST_JID, vec![msg.clone()], cx);
                tl.apply_media_downloaded(msg.id.clone(), std::sync::Arc::new(vec![1, 2]), cx);
            });
            stores::status(cx).update(cx, |s, cx| {
                s.open_viewer(fixtures::PEER.into(), msg.id.clone(), 3000, false, cx);
                s.update_viewer(|state| state.muted = true, cx);
            });
        });
        overlay.update(cx, |v, cx| {
            let viewer = stores::status(cx).read(cx).viewer().unwrap().clone();
            v.sync_active_media(&msg, &viewer, cx);
            assert!(!v.is_active_media_ready(&msg, cx));
        });
        cx.run_until_parked();
        overlay.update(cx, |v, cx| {
            assert!(v.is_active_media_ready(&msg, cx));
            let duration = stores::status(cx).read(cx).viewer().unwrap().duration_ms;
            assert_eq!(duration, 2000);
            assert!(!v.audio_player.is_active());
            let mut resumed = stores::status(cx).read(cx).viewer().unwrap().clone();
            resumed.muted = false;
            resumed.progress_ms = duration - 1;
            assert!(!v.voice_finished(&resumed));
            resumed.progress_ms = duration;
            v.audio_player.stop();
            v.sync_active_media(&msg, &resumed, cx);
            assert!(v.voice_finished(&resumed));
            v.stop_viewer(cx);
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn inline_photo_survives_download_failure_and_closing_releases_it(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let mut msg = fixtures::message("photo", fixtures::PEER, "caption");
        msg.timestamp = oxidezap_core::time::now_utc();
        msg.media = Some(fixtures::image(
            stores::generate_qr_png("status photo").unwrap(),
        ));
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(STATUS_BROADCAST_JID, vec![msg.clone()], cx);
                tl.fail_media_download(
                    &msg.id,
                    stores::timeline::DownloadFailure::Transient,
                    tl.download_epoch(),
                    cx,
                );
            });
            stores::status(cx).update(cx, |s, cx| {
                s.open_viewer(fixtures::PEER.into(), msg.id.clone(), 5000, false, cx)
            });
        });
        overlay.update(cx, |v, cx| {
            let viewer = stores::status(cx).read(cx).viewer().unwrap().clone();
            v.sync_active_media(&msg, &viewer, cx);
            assert!(!v.is_active_media_ready(&msg, cx));
        });
        cx.run_until_parked();
        overlay.update(cx, |v, cx| {
            assert!(v.photo().is_some());
            assert!(!v.load_failed());
            v.stop_viewer(cx);
            assert!(v.photo().is_none());
            assert!(v.media_task.is_none());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn local_status_video_plays_despite_a_previous_download_failure(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let mut msg = fixtures::message("cached", fixtures::PEER, "");
        msg.timestamp = oxidezap_core::time::now_utc();
        msg.media = Some(fixtures::media(MediaType::Video));
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(STATUS_BROADCAST_JID, vec![msg.clone()], cx);
                tl.apply_video_downloaded(
                    msg.id.clone(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
                tl.fail_media_download(
                    &msg.id,
                    stores::timeline::DownloadFailure::Permanent,
                    tl.download_epoch(),
                    cx,
                );
            });
            stores::status(cx).update(cx, |s, cx| {
                s.open_viewer(fixtures::PEER.into(), msg.id.clone(), 5000, false, cx)
            });
        });
        overlay.update(cx, |v, cx| {
            let viewer = stores::status(cx).read(cx).viewer().unwrap().clone();
            v.sync_active_media(&msg, &viewer, cx);
        });
        cx.run_until_parked();
        overlay.update(cx, |v, cx| {
            assert!(v.is_active_media_ready(&msg, cx));
            let viewer = stores::status(cx).read(cx).viewer().unwrap().clone();
            v.sync_active_media(&msg, &viewer, cx);
            assert!(v.video_player.as_ref().unwrap().state().is_playing());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn stepping_from_video_to_text_retries_deferred_posters(cx: &mut gpui::TestAppContext) {
        with_status_video(cx, |v, clip, _, cx| {
            let mut next = fixtures::message("next", fixtures::PEER, "text");
            next.timestamp = clip.timestamp + chrono::Duration::seconds(1);
            let timeline = stores::timeline(cx);
            timeline.update(cx, |tl, cx| {
                tl.set_test_messages(STATUS_BROADCAST_JID, vec![clip.clone(), next], cx);
                let token = tl.mark_video_poster_requested("waiting");
                tl.finish_video_poster("waiting".into(), token, None, cx);
            });
            assert!(!timeline.read(cx).needs_video_poster("waiting"));
            v.step_viewer(true, cx);
            assert_eq!(v.active_viewer_message(cx).unwrap().1.id, "next");
            assert!(timeline.read(cx).needs_video_poster("waiting"));
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn status_waits_for_the_first_frame_before_starting_the_clock(cx: &mut gpui::TestAppContext) {
        with_status_video(cx, |v, clip, viewer, cx| {
            v.video_player.as_mut().unwrap().withhold_first_frame();
            v.sync_active_media(clip, viewer, cx);
            let player = v.video_player.as_ref().unwrap();
            assert!(!player.state().is_playing());
            assert_eq!(player.current_time(), Duration::ZERO);
            assert!(!v.advance_video(clip, cx));
            assert!(v.is_active_media_ready(clip, cx));
            v.sync_active_media(clip, viewer, cx);
            assert!(v.video_player.as_ref().unwrap().state().is_playing());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn a_decoder_error_after_a_frame_ends_the_slide(cx: &mut gpui::TestAppContext) {
        with_status_video(cx, |v, clip, viewer, cx| {
            assert!(v.is_active_media_ready(clip, cx));
            v.video_player
                .as_mut()
                .unwrap()
                .set_error("decode failed".into());
            v.sync_active_media(clip, viewer, cx);
            assert!(v.advance_video(clip, cx));
            assert!(stores::status(cx).read(cx).viewer().is_none());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn a_paused_status_keeps_its_decoded_frame(cx: &mut gpui::TestAppContext) {
        with_status_video(cx, |v, clip, viewer, cx| {
            viewer.menu_open = true;
            v.sync_active_media(clip, viewer, cx);
            assert!(v.video_player.as_ref().unwrap().state().is_paused());
            assert!(v.is_active_media_ready(clip, cx));
            viewer.menu_open = false;
            viewer.paused = true;
            v.sync_active_media(clip, viewer, cx);
            assert!(v.is_active_media_ready(clip, cx));
            viewer.paused = false;
            v.sync_active_media(clip, viewer, cx);
            assert!(v.video_player.as_ref().unwrap().state().is_playing());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn a_tick_past_the_video_end_does_not_restart_it(cx: &mut gpui::TestAppContext) {
        with_status_video(cx, |v, clip, viewer, cx| {
            let player = v.video_player.as_mut().unwrap();
            player.seek_fraction(1.0);
            player.update();
            assert_eq!(player.progress(), 1.0);
            v.sync_active_media(clip, viewer, cx);
            assert_eq!(v.video_player.as_ref().unwrap().progress(), 1.0);
            assert!(v.video_player.as_ref().unwrap().state().is_paused());
            assert!(v.advance_video(clip, cx));
            assert!(stores::status(cx).read(cx).viewer().is_none());
        });
    }

    #[gpui::test]
    fn clearing_an_account_drops_suspended_editor_text(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        overlay.update(cx, |v, cx| {
            v.composer_text_input
                .update(cx, |i, cx| i.set_value("draft", cx));
            v.composer_caption_input
                .update(cx, |i, cx| i.set_value("caption", cx));
            v.privacy_search_input
                .update(cx, |i, cx| i.set_value("query", cx));
            v.viewer_reply_input
                .update(cx, |i, cx| i.set_value("reply", cx));
        });
        status.update(cx, |s, cx| {
            s.open_text_composer(false, cx);
            s.suspend_drafts(cx);
        });
        overlay.read_with(cx, |v, cx| {
            assert_eq!(v.composer_text_input.read(cx).value(), "draft")
        });
        status.update(cx, |s, cx| s.clear(cx));
        overlay.read_with(cx, |v, cx| {
            for input in [
                &v.composer_text_input,
                &v.composer_caption_input,
                &v.privacy_search_input,
                &v.viewer_reply_input,
            ] {
                assert!(input.read(cx).value().is_empty());
            }
        });
    }

    #[gpui::test]
    fn first_slide_after_account_reset_starts_its_own_timer(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        let mut msg = fixtures::message("clip", fixtures::PEER, "hello");
        msg.timestamp = oxidezap_core::time::now_utc();
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |t, cx| {
                t.set_test_messages(STATUS_BROADCAST_JID, vec![msg], cx)
            })
        });
        for _ in 0..2 {
            status.update(cx, |s, cx| {
                s.open_viewer(fixtures::PEER.into(), "clip".into(), 5000, false, cx)
            });
            overlay.read_with(cx, |v, _| assert!(v.autoplay_task.is_some()));
            status.update(cx, |s, cx| s.clear(cx));
            overlay.read_with(cx, |v, _| assert!(v.autoplay_task.is_none()));
        }
    }

    #[gpui::test]
    fn paused_viewer_follows_the_message_when_older_updates_arrive(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        let timeline = cx.update(|cx| stores::timeline(cx));
        let mut active = fixtures::message("active", fixtures::PEER, "watched");
        active.timestamp = oxidezap_core::time::now_utc() - chrono::Duration::seconds(2);
        let mut earlier = fixtures::message("earlier", fixtures::PEER, "older");
        earlier.timestamp = active.timestamp - chrono::Duration::seconds(1);
        let mut later = fixtures::message("later", fixtures::PEER, "newer");
        later.timestamp = active.timestamp + chrono::Duration::seconds(1);
        timeline.update(cx, |t, cx| {
            t.set_test_messages(
                STATUS_BROADCAST_JID,
                vec![active.clone(), later.clone()],
                cx,
            )
        });
        status.update(cx, |s, cx| {
            s.open_viewer(fixtures::PEER.into(), "active".into(), 5000, false, cx);
            s.update_viewer(|v| v.paused = true, cx);
        });
        timeline.update(cx, |t, cx| {
            t.set_test_messages(STATUS_BROADCAST_JID, vec![earlier, active, later], cx)
        });
        overlay.update(cx, |v, cx| {
            assert_eq!(v.active_viewer_message(cx).unwrap().1.id, "active");
            assert!(status.read(cx).viewer().unwrap().paused);
            v.step_viewer(true, cx);
            assert_eq!(v.active_viewer_message(cx).unwrap().1.id, "later");
        });
    }

    #[gpui::test]
    fn automatic_status_cleanup_preserves_a_chat_video(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let _overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        let timeline = cx.update(|cx| stores::timeline(cx));
        let mut slide = fixtures::message("text", fixtures::PEER, "text");
        slide.timestamp = oxidezap_core::time::now_utc();
        timeline.update(cx, |t, cx| {
            t.set_test_messages(STATUS_BROADCAST_JID, vec![slide.clone()], cx)
        });
        status.update(cx, |s, cx| {
            s.open_viewer(fixtures::PEER.into(), "text".into(), 5000, false, cx)
        });
        status.read_with(cx, |s, _| assert!(s.viewer().is_some()));
        let video = std::sync::Arc::new(vec![1, 2, 3]);
        timeline.update(cx, |t, cx| {
            slide.mark_revoked();
            t.set_test_messages(STATUS_BROADCAST_JID, vec![slide], cx);
            t.apply_video_downloaded("chat-video".into(), video.clone(), cx);
        });
        status.read_with(cx, |s, _| assert!(s.viewer().is_none()));
        timeline.read_with(cx, |t, _| {
            assert!(
                t.downloaded_video_for("chat-video")
                    .is_some_and(|bytes| std::sync::Arc::ptr_eq(&bytes, &video))
            )
        });
    }

    #[gpui::test]
    fn a_removed_paused_slide_releases_the_privacy_picker(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        let timeline = cx.update(|cx| stores::timeline(cx));
        let mut slide = fixtures::message("slide", fixtures::PEER, "hello");
        slide.timestamp = oxidezap_core::time::now_utc();
        timeline.update(cx, |t, cx| {
            t.set_test_messages(STATUS_BROADCAST_JID, vec![slide.clone()], cx)
        });
        status.update(cx, |s, cx| {
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            s.suspend_drafts(cx);
            s.open_viewer(fixtures::PEER.into(), "slide".into(), 5000, false, cx);
            s.update_viewer(|v| v.paused = true, cx);
        });
        cx.update(|cx| stores::nav(cx).update(cx, |nav, cx| nav.open_page(NavPage::Status, cx)));
        status.update(cx, |s, cx| {
            s.resume_drafts(cx);
            assert!(s.viewer().is_some());
            assert!(s.privacy_picker_mode().is_none());
        });
        let mut next = fixtures::message("next", fixtures::PEER, "another");
        next.timestamp = slide.timestamp;
        slide.mark_revoked();
        timeline.update(cx, |t, cx| {
            t.set_test_messages(STATUS_BROADCAST_JID, vec![slide, next], cx)
        });
        status.read_with(cx, |s, _| {
            assert!(s.viewer().is_none());
            assert_eq!(
                s.privacy_picker_mode(),
                Some(StatusPrivacyOption::OnlyShareWith)
            );
            assert_eq!(s.privacy_picker_draft(), [fixtures::PEER]);
        });
        overlay.read_with(cx, |v, _| assert!(v.autoplay_task.is_none()));
    }

    #[gpui::test]
    fn closing_a_resumed_post_on_status_restores_privacy_immediately(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let _overlay = cx.new(StatusOverlay::new);
        let status = cx.update(|cx| stores::status(cx));
        status.update(cx, |s, cx| {
            s.open_privacy_picker(StatusPrivacyOption::OnlyShareWith, cx);
            s.toggle_privacy_draft_jid(fixtures::PEER, cx);
            s.suspend_drafts(cx);
            s.open_text_composer(true, cx);
            s.suspend_drafts(cx);
        });
        cx.update(|cx| stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Status, cx)));
        status.update(cx, |s, cx| {
            s.resume_drafts(cx);
            assert!(s.composer().is_some());
            assert!(s.privacy_picker_mode().is_none());
        });
        status.update(cx, |s, cx| s.close_composer(cx));
        status.read_with(cx, |s, _| {
            assert_eq!(
                s.privacy_picker_mode(),
                Some(StatusPrivacyOption::OnlyShareWith)
            );
            assert_eq!(s.privacy_picker_draft(), [fixtures::PEER]);
        });
    }
}
