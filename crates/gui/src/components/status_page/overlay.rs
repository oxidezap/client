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
use oxidezap_core::{ChatMessage, MediaType, STATUS_BROADCAST_JID, StatusAuthor};

use super::{composer, own_identity, privacy, viewer};
use crate::stores::{self, StatusStore, StatusViewerState};
use crate::video::VideoPlayer;
use crate::widgets::{InputEvent, TextInputState};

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
        cx.observe(&status, |this, st, cx| {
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
                this.active_video_msg_id = None;
                this.video_player = None;
                this.audio_player.stop();
                let Some((_, msg)) = this.active_viewer_message(cx) else {
                    this.stop_viewer(cx);
                    return;
                };
                if st.read(cx).viewer().is_some_and(|v| v.viewing_mine) {
                    crate::hooks::load_status_viewers(msg.id, cx);
                }
                this.restart_autoplay_if_needed(cx);
            } else if open_seq.is_none() && this.autoplay_task.is_some() {
                this.autoplay_task = None;
                this.video_player = None;
                this.audio_player.stop();
                this.active_video_msg_id = None;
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
                stores::status(cx).update(cx, |st, cx| {
                    st.update_viewer(|v| v.paused = !v.paused, cx);
                });
                true
            }
            _ => false,
        }
    }

    /// True once the active status slide's media is fully ready to play / count down.
    pub(super) fn is_active_media_ready(&self, msg: &ChatMessage, cx: &App) -> bool {
        let Some(media) = msg.media.as_ref() else {
            return true; // text status is immediately ready
        };
        match media.media_type {
            MediaType::Video => {
                self.active_video_msg_id.as_deref() == Some(msg.id.as_str())
                    && self.video_player.as_ref().is_some_and(|vp| vp.has_frame())
            }
            MediaType::Audio => stores::timeline(cx)
                .read(cx)
                .downloaded_media_for(&msg.id)
                .is_some(),
            _ => {
                stores::timeline(cx)
                    .read(cx)
                    .downloaded_media_for(&msg.id)
                    .is_some()
                    || (media.downloadable.is_none()
                        && !media.data_is_preview
                        && (!media.data.is_empty() || media.cache_key.is_some()))
            }
        }
    }

    pub(super) fn stop_viewer(&mut self, cx: &mut Context<Self>) {
        self.autoplay_task = None;
        self.video_player = None;
        self.audio_player.stop();
        self.active_video_msg_id = None;
        stores::status(cx).update(cx, |st, cx| st.close_viewer(cx));
        cx.notify();
    }

    fn active_viewer_message(&self, cx: &App) -> Option<(String, ChatMessage)> {
        let v = stores::status(cx).read(cx).viewer()?.clone();
        let (own_jid, own_lid) = own_identity(cx);
        let msgs = stores::timeline(cx)
            .read(cx)
            .messages_for(STATUS_BROADCAST_JID);
        let now = oxidezap_core::time::now_utc();
        let feed = stores::status(cx).read(cx).build_feed(
            &msgs,
            stores::chats(cx).read(cx),
            own_jid.as_deref(),
            own_lid.as_deref(),
            now,
        );
        let author = if v.viewing_mine {
            feed.mine()?
        } else {
            feed.author(&v.author_jid)?
        };
        let msg = feed.updates_of(author).nth(v.index)?.clone();
        let target = if v.viewing_mine {
            String::new()
        } else {
            author.jid.clone()
        };
        Some((target, msg))
    }

    fn current_slide_meta(
        &self,
        author_jid: &str,
        index: usize,
        viewing_mine: bool,
        cx: &App,
    ) -> Option<(String, u64, bool)> {
        let (own_jid, own_lid) = own_identity(cx);
        let msgs = stores::timeline(cx)
            .read(cx)
            .messages_for(STATUS_BROADCAST_JID);
        let now = oxidezap_core::time::now_utc();
        let feed = stores::status(cx).read(cx).build_feed(
            &msgs,
            stores::chats(cx).read(cx),
            own_jid.as_deref(),
            own_lid.as_deref(),
            now,
        );
        let author = if viewing_mine {
            feed.mine()?
        } else {
            feed.author(author_jid)?
        };
        let msg = feed.updates_of(author).nth(index)?;
        Some((
            msg.id.clone(),
            StatusStore::slide_duration_ms(msg),
            !msg.is_read,
        ))
    }

    pub(super) fn step_viewer(&mut self, forward: bool, cx: &mut Context<Self>) {
        let Some(current) = stores::status(cx).read(cx).viewer().cloned() else {
            return;
        };
        let (own_jid, own_lid) = own_identity(cx);
        let msgs = stores::timeline(cx)
            .read(cx)
            .messages_for(STATUS_BROADCAST_JID);
        let now = oxidezap_core::time::now_utc();
        let feed = stores::status(cx).read(cx).build_feed(
            &msgs,
            stores::chats(cx).read(cx),
            own_jid.as_deref(),
            own_lid.as_deref(),
            now,
        );

        let next_target: Option<(String, usize, bool)> = if current.viewing_mine {
            let total = feed.mine().map_or(0, |a| a.updates.len());
            if forward {
                (current.index + 1 < total).then(|| (current.author_jid, current.index + 1, true))
            } else {
                (current.index > 0).then(|| (current.author_jid, current.index - 1, true))
            }
        } else {
            let authors: Vec<StatusAuthor> = feed.authors().to_vec();
            let Some(pos) = authors.iter().position(|a| a.jid == current.author_jid) else {
                self.stop_viewer(cx);
                return;
            };
            let update_len = authors[pos].updates.len();
            if forward {
                if current.index + 1 < update_len {
                    Some((current.author_jid, current.index + 1, false))
                } else {
                    authors
                        .get(pos + 1)
                        .map(|next_a| (next_a.jid.clone(), 0, false))
                }
            } else if current.index > 0 {
                Some((current.author_jid, current.index - 1, false))
            } else if pos > 0 {
                authors.get(pos - 1).map(|prev_a| {
                    (
                        prev_a.jid.clone(),
                        prev_a.updates.len().saturating_sub(1),
                        false,
                    )
                })
            } else {
                None
            }
        };

        let Some((author_jid, index, viewing_mine)) = next_target else {
            if forward {
                self.stop_viewer(cx);
            }
            return;
        };
        let Some((msg_id, duration_ms, is_unseen)) =
            self.current_slide_meta(&author_jid, index, viewing_mine, cx)
        else {
            self.stop_viewer(cx);
            return;
        };

        self.viewer_reply_input.update(cx, |i, cx| i.clear(cx));
        self.active_video_msg_id = None;
        self.video_player = None;
        self.audio_player.stop();
        stores::status(cx).update(cx, |st, cx| {
            st.step_or_open_viewer(
                author_jid,
                index,
                duration_ms,
                viewing_mine,
                false,
                forward,
                cx,
            );
        });
        if !viewing_mine && is_unseen {
            crate::hooks::mark_status_watched(vec![msg_id], cx);
        } else if viewing_mine {
            crate::hooks::load_status_viewers(msg_id, cx);
        }
        self.restart_autoplay_if_needed(cx);
    }

    fn playback_paused(&self, viewer: &StatusViewerState, cx: &App) -> bool {
        viewer.paused
            || viewer.menu_open
            || viewer.emoji_open
            || viewer.caption_expanded
            || viewer.viewers_sheet_open
            || !self.viewer_reply_input.read(cx).value().is_empty()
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
        if player.is_completed() || player.state().is_error() {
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
                    let next_ms = v.progress_ms.saturating_add(dt_ms);
                    if next_ms >= v.duration_ms {
                        overlay.step_viewer(true, cx);
                        return 0u8;
                    }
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
            return;
        };
        if stores::timeline(cx).read(cx).needs_viewer_download(&msg.id)
            && let Some(dl) = media.downloadable.clone()
        {
            crate::hooks::enqueue_media_priority(msg.id.clone(), dl, cx);
        }

        if media.media_type != MediaType::Video {
            self.active_video_msg_id = None;
            self.video_player = None;
            self.audio_player.stop();
            return;
        }

        let is_new = self.active_video_msg_id.as_deref() != Some(msg.id.as_str());
        if is_new {
            let downloaded = stores::timeline(cx)
                .read(cx)
                .downloaded_media_for(&msg.id)
                .or_else(|| {
                    (!media.data_is_preview && !media.data.is_empty()).then(|| media.data.clone())
                });
            if downloaded.is_none() {
                crate::hooks::ensure_video_poster(
                    msg.id.clone(),
                    media.cache_key.clone(),
                    None,
                    cx,
                );
            } else if let Some(bytes) = downloaded {
                self.active_video_msg_id = Some(msg.id.clone());
                let mut vp = VideoPlayer::new();
                let prep = vp.set_downloading();
                let msg_id = msg.id.clone();
                self.video_player = Some(vp);
                cx.spawn(async move |this, cx| {
                    let decoded = crate::video::build_decoder(cx, bytes).await;
                    let _ = this.update(cx, |overlay, cx| {
                        if overlay.active_video_msg_id.as_deref() != Some(msg_id.as_str()) {
                            return;
                        }
                        if let Some(ref mut vp) = overlay.video_player
                            && vp.owns_preparation(&prep)
                        {
                            let mut decoder = match decoded {
                                Ok(decoder) => decoder,
                                Err(error) => {
                                    vp.set_error(error.to_string());
                                    cx.notify();
                                    return;
                                }
                            };
                            if let Some(audio) = decoder.take_audio() {
                                vp.set_audio(audio);
                            }
                            vp.load(decoder);
                            if let Some(frame) = vp.current_frame() {
                                let poster = crate::video::video_image(frame);
                                let mid_p = msg_id.clone();
                                stores::timeline(cx).update(cx, |tl, cx| {
                                    tl.apply_video_poster(mid_p, poster, cx);
                                });
                            }
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }

        let paused = self.playback_paused(viewer, cx);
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

        let (own_jid, own_lid) = own_identity(cx);
        let now = oxidezap_core::time::now_utc();
        let status_msgs = stores::timeline(cx)
            .read(cx)
            .messages_for(STATUS_BROADCAST_JID);

        let (feed_mine, feed_authors, admin_channels) = {
            let chats_entity = stores::chats(cx);
            let chats = chats_entity.read(cx);
            let feed = stores::status(cx).read(cx).build_feed(
                &status_msgs,
                chats,
                own_jid.as_deref(),
                own_lid.as_deref(),
                now,
            );
            let mine: Vec<ChatMessage> = feed
                .mine()
                .map(|m| feed.updates_of(m).cloned().collect())
                .unwrap_or_default();
            let authors: Vec<(StatusAuthor, Vec<ChatMessage>)> = feed
                .authors()
                .iter()
                .cloned()
                .map(|a| {
                    let updates = feed.updates_of(&a).cloned().collect();
                    (a, updates)
                })
                .collect();
            let ch = chats.owned_or_admin_channels();
            (mine, authors, ch)
        };

        if let Some(ref v) = viewer_state {
            let active_msg = if v.viewing_mine {
                feed_mine.get(v.index)
            } else {
                feed_authors
                    .iter()
                    .find(|(a, _)| a.jid == v.author_jid)
                    .and_then(|(_, updates)| updates.get(v.index))
            };
            if let Some(msg) = active_msg {
                self.sync_active_media(msg, v, cx);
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
            }
        }

        let picker_overlay = privacy_picker_mode.map(|mode| {
            privacy::render_privacy_picker_modal(
                mode,
                self.privacy_search_input.clone(),
                self.picker_scroll.clone(),
                cx,
            )
        });
        let viewer_overlay = viewer_state.as_ref().map(|v| {
            viewer::render_status_viewer(self, v, &feed_mine, &feed_authors, now, window, cx)
        });
        let composer_overlay = composer_state
            .as_ref()
            .map(|c| composer::render_status_composer(self, c, &admin_channels, window, cx));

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
    use oxidezap_core::fixtures;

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
                s.open_viewer(fixtures::PEER.into(), 0, 5000, false, cx)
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
            s.open_viewer(fixtures::PEER.into(), 0, 5000, false, cx)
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
            s.open_viewer(fixtures::PEER.into(), 0, 5000, false, cx);
            s.update_viewer(|v| v.paused = true, cx);
        });
        cx.update(|cx| stores::nav(cx).update(cx, |nav, cx| nav.open_page(NavPage::Status, cx)));
        status.update(cx, |s, cx| {
            s.resume_drafts(cx);
            assert!(s.viewer().is_some());
            assert!(s.privacy_picker_mode().is_none());
        });
        slide.mark_revoked();
        timeline.update(cx, |t, cx| {
            t.set_test_messages(STATUS_BROADCAST_JID, vec![slide], cx)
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
