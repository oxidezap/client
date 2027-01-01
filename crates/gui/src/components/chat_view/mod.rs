//! Live Group & 1:1 Conversation view (`ChatView`) wired to `ChatsStore`,
//! `TimelineStore`, and `crate::hooks` with WhatsApp rich-text formatting,
//! compact bubbles, real sender avatars & cached media, message multi-select,
//! `Message info`, and full right-click context menu + quick-reaction bar.

mod album;
mod bubble;
pub(crate) mod channel_info;
mod composer;
mod contact_info;
mod document;
mod event_card;
mod forwarded_channel;
pub mod group_info;
mod header;
mod history_scroll;
mod interactive_modals;
pub(crate) mod media_viewer;
mod picker_popover;
mod reactions;
pub(crate) mod rich_text;
mod schedule;
mod search_messages;
mod sticker_pack_modal;
mod sticker_sound;
mod view_once;
mod wallpaper;

use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike as _, Local};
use gpui::{
    Animation, AnimationExt as _, App, AppContext as _, ClipboardItem, Context, Entity, FontWeight,
    ImageSource, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels,
    Point, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled as _, Task,
    Window, anchored, deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{
    AccountId, Availability, ChannelRole, MediaType, MessageStatus, QuotedKind, QuotedMessage,
    VisibleMessage,
};

use self::bubble::{
    BubbleCallbacks, BubbleProps, VoicePlaybackState, format_msg_time, render_date_divider,
    render_message_bubble, render_system_notice,
};
use self::composer::{
    AttachAction, ComposerCallbacks, VoiceBarProps, VoiceRecordMode, render_attach_menu,
    render_composer,
};
use self::header::{ChatHeaderCallbacks, render_chat_header};
use self::picker_popover::{
    EmojiCategory, PickerCallbacks, PickerTab, StickerTab, render_picker_popover,
};
use crate::stores::{self, ChatListSubPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, NORMAL_MS, ease_out_cubic};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, Heading, IconButton, IconName, InputEvent, Relevancy,
    Text, TextInputState, TextScale, secondary_press,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ChatMoreSubmenu {
    Mute,
    AddToList,
}

fn export_chat_transcript(
    chat_name: &str,
    messages: &[std::sync::Arc<oxidezap_core::ChatMessage>],
    own_jid: Option<&str>,
    own_lid: Option<&str>,
    cx: &mut App,
) {
    let mut lines = Vec::with_capacity(messages.len());
    let store_ref = stores::chats(cx).read(cx);
    for m in messages {
        let ts = m.timestamp.with_timezone(&Local).format("%d/%m/%Y, %H:%M");
        let sender = if m.is_from_me {
            "You".to_string()
        } else {
            store_ref
                .sender_display_name(&m.sender, None, false, own_jid, own_lid)
                .0
        };
        let body = if m.view_once.is_some() || m.scheduled.is_some() {
            m.preview_text()
        } else if !m.content.trim().is_empty() {
            m.content.clone()
        } else if let Some(media) = &m.media {
            media
                .caption
                .clone()
                .filter(|c| !c.trim().is_empty())
                .unwrap_or_else(|| format!("[{:?}]", media.media_type))
        } else {
            String::new()
        };
        lines.push(format!("[{ts}] {sender}: {body}"));
    }
    let data = lines.join("\n").into_bytes();
    let safe_title: String = chat_name
        .chars()
        .map(|c| if c.is_alphanumeric() { c } else { '_' })
        .collect();
    let file_name = format!("WhatsApp Chat with {safe_title}.txt");
    let fut = crate::platform::download::save_with_dialog(cx, &file_name, data.into());
    cx.spawn(async move |_cx| {
        if let Err(err) = fut.await {
            log::warn!("[chat] export failed: {err}");
        }
    })
    .detach();
}

const QUICK_REACTIONS: [&str; 6] = ["👍", "❤️", "😂", "😮", "😢", "🙏"];

fn format_last_seen(ts: chrono::DateTime<chrono::Utc>) -> String {
    let now = oxidezap_core::time::now_utc().with_timezone(&Local);
    let local = ts.with_timezone(&Local);
    if local.date_naive() == now.date_naive() {
        format!("last seen today at {}", local.format("%H:%M"))
    } else if now
        .date_naive()
        .signed_duration_since(local.date_naive())
        .num_days()
        == 1
    {
        format!("last seen yesterday at {}", local.format("%H:%M"))
    } else if local.year() == now.year() {
        format!("last seen {}", local.format("%d/%m at %H:%M"))
    } else {
        format!("last seen {}", local.format("%d/%m/%y"))
    }
}

fn voice_download<T>(
    reply: Result<Result<T, crate::session::Failure>, tokio::sync::oneshot::error::RecvError>,
) -> Result<T, String> {
    let detail = match reply {
        Ok(Ok(bytes)) => return Ok(bytes),
        Ok(Err(error)) => error.detail,
        Err(error) => error.to_string(),
    };
    let label = crate::tr!(CouldNotDownloadThatAudio);
    if detail.trim().is_empty() {
        Err(label.to_owned())
    } else {
        Err(format!("{label}\n{detail}"))
    }
}

pub struct ChatView {
    composer_input: Entity<TextInputState>,
    composer_writable: bool,
    composer_owner: Option<(oxidezap_core::AccountId, String)>,
    rec_encode_task: Option<Task<()>>,
    search_input: Entity<TextInputState>,
    search_open: bool,
    search_query: String,
    search_filter_date: Option<chrono::NaiveDate>,
    search_calendar_open: bool,
    search_calendar_year: i32,
    search_calendar_month: u32,
    search_scroll: ScrollHandle,
    search_drawer_seq: u64,
    caption_expanded: bool,
    caption_scroll: ScrollHandle,
    attach_menu_open: bool,
    picker_open: bool,
    picker_tab: PickerTab,
    emoji_category: EmojiCategory,
    sticker_tab: StickerTab,
    picker_search_input: Entity<TextInputState>,
    picker_scroll: ScrollHandle,
    recorder: oxidezap_audio::AudioRecorder,
    rec_mode: VoiceRecordMode,
    rec_prior_samples: Vec<f32>,
    rec_sample_rate: u32,
    rec_started_at: Option<wacore::time::Instant>,
    rec_elapsed_prior_secs: u32,
    rec_elapsed_secs: u32,
    rec_bars: Vec<u8>,
    rec_view_once: bool,
    rec_encoded: Option<std::sync::Arc<oxidezap_audio::EncodedNote>>,
    rec_preview_playing: bool,
    rec_tick_task: Option<Task<()>>,
    select_mode: bool,
    selected_msg_ids: HashSet<String>,
    info_msg_id: Option<String>,
    event_responses_id: Option<String>,
    document: Option<document::Dialog>,
    schedule: Option<schedule::Picker>,
    schedule_uncertain: Vec<schedule::Uncertain>,
    schedule_seq: u64,
    schedule_date_input: Entity<TextInputState>,
    schedule_time_input: Entity<TextInputState>,
    business_dialog: Option<interactive_modals::Dialog>,
    business_pending: Option<u64>,
    poll_votes_msg_id: Option<String>,
    sticker_pack_msg_id: Option<String>,
    contact_info_jid: Option<String>,
    contact_edit_mode: bool,
    edit_first_name: Entity<TextInputState>,
    edit_last_name: Entity<TextInputState>,
    edit_phone: Entity<TextInputState>,
    edit_sync_to_phone: bool,
    contact_info_scroll: ScrollHandle,
    copied_toast: Option<String>,
    _toast_task: Option<Task<()>>,
    media_viewer_msg_id: Option<String>,
    reveal: Option<view_once::Reveal>,
    video_player: crate::video::VideoPlayer,
    audio_player: oxidezap_audio::AudioPlayer,
    video_muted: bool,
    video_fullscreen: bool,
    video_pip: bool,
    video_tick_task: Option<Task<()>>,
    video_load_seq: u64,
    voice_msg_id: Option<String>,
    looping_sticker: bool,
    voice_downloading_id: Option<String>,
    voice_error: Option<String>,
    voice_speed: f32,
    voice_tick_task: Option<Task<()>>,
    voice_load_task: Option<Task<()>>,
    voice_load_seq: u64,
    chat_enter_seq: u64,
    contact_info_seq: u64,
    media_viewer_seq: u64,
    active_pin_index: usize,
    pin_menu_anchor: Option<(Point<Pixels>, u64)>,
    channel_more_menu: Option<(Point<Pixels>, u64)>,
    channel_status_menu: Option<(Point<Pixels>, u64)>,
    chat_more_menu: Option<(Point<Pixels>, u64)>,
    chat_more_submenu: Option<ChatMoreSubmenu>,
    community_switcher_menu: Option<(Point<Pixels>, u64)>,
    channel_info_sub: channel_info::ChannelInfoSubPage,
    channel_modal: Option<channel_info::ChannelModal>,
    channel_admin_info: Option<crate::session::ChannelAdminInfoPayload>,
    channel_reaction_mode: String,
    channel_follower_alerts_muted: bool,
    channel_admin_alerts_muted: bool,
    channel_desc_expanded: bool,
    channel_editing_name: bool,
    channel_editing_desc: bool,
    channel_name_input: Entity<TextInputState>,
    channel_desc_input: Entity<TextInputState>,
    channel_transfer_search_input: Entity<TextInputState>,
    channel_invite_search_input: Entity<TextInputState>,
    channel_invite_caption_input: Entity<TextInputState>,
    channel_invite_selected: HashSet<String>,
    channel_privacy_banner_dismissed: bool,
    group_info_sub: group_info::GroupInfoSubPage,
    group_info_modal: Option<group_info::GroupInfoModal>,
    group_starred_menu_open: bool,
    group_member_search: Entity<TextInputState>,
    group_starred_search: Entity<TextInputState>,
    group_admin_search: Entity<TextInputState>,
    reaction_popup: Option<reactions::ReactionPopup>,
    react_menu: Option<(String, Point<Pixels>, u64)>,
    msg_menu: Option<(String, Point<Pixels>, u64)>,
    bg_menu: Option<(Point<Pixels>, u64)>,
    menu_seq: u64,
    subtitle_tick: u64,
    _subtitle_task: Task<()>,
    scroll: ScrollHandle,
    pinned_to_bottom: bool,
    last_max_scroll_y: f32,
    last_chat_jid: Option<String>,
    last_chat_account: AccountId,
    history_start: Option<history_scroll::HistoryStart>,
    resume_reading: bool,
    resume_requested_from: Option<oxidezap_ipc::PageCursor>,
    viewport_read_task: Option<Task<()>>,
    viewport_read_retries: u8,
    gallery_reads: Vec<VisibleMessage>,

    last_msg_count: usize,
    last_tail_len: usize,
}

impl ChatView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let composer_input = cx.new(|cx| {
            TextInputState::new(crate::tr!(TypeAMessage), cx)
                .multiline()
                .max_len(4096)
        });
        cx.subscribe(&composer_input, |this, input, event: &InputEvent, cx| {
            if let InputEvent::Submit(text) = event {
                this.submit_text(text.clone(), input.clone(), cx);
            } else if let InputEvent::Change(text) = event {
                if let Some((account, jid)) = &this.composer_owner
                    && *account == stores::session(cx).read(cx).active_account()
                    && text == input.read(cx).value()
                {
                    stores::timeline(cx).update(cx, |t, cx| t.set_draft(jid, text.clone(), cx));
                }
                cx.notify();
            }
        })
        .detach();

        let search_input = cx.new(|cx| TextInputState::new(crate::tr!(SearchInConversation), cx));
        cx.subscribe(&search_input, |this, _, event: &InputEvent, cx| {
            if let InputEvent::Change(q) = event {
                this.search_query = q.clone();
                cx.notify();
            }
        })
        .detach();

        let edit_first_name = cx.new(|cx| TextInputState::new(crate::tr!(FirstName), cx));
        let edit_last_name = cx.new(|cx| TextInputState::new(crate::tr!(LastName), cx));
        let edit_phone = cx.new(|cx| TextInputState::new(crate::tr!(PhoneNumber), cx));
        let channel_name_input = cx.new(|cx| TextInputState::new(crate::tr!(Channels), cx));
        let channel_desc_input =
            cx.new(|cx| TextInputState::new(crate::tr!(AddChannelDescription), cx));
        let channel_transfer_search_input =
            cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        let channel_invite_search_input = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        let channel_invite_caption_input =
            cx.new(|cx| TextInputState::new(crate::tr!(ChannelAdminInvite), cx));
        let group_member_search = cx.new(|cx| TextInputState::new("Search contacts", cx));
        let group_starred_search = cx.new(|cx| TextInputState::new(crate::tr!(Search), cx));
        let group_admin_search = cx.new(|cx| TextInputState::new("Search name or number", cx));
        cx.subscribe(&group_member_search, |_, _, _, cx| cx.notify())
            .detach();
        cx.subscribe(&group_starred_search, |_, _, _, cx| cx.notify())
            .detach();
        cx.subscribe(&group_admin_search, |_, _, _, cx| cx.notify())
            .detach();
        cx.subscribe(&channel_transfer_search_input, |_, _, _, cx| cx.notify())
            .detach();
        cx.subscribe(&channel_invite_search_input, |_, _, _, cx| cx.notify())
            .detach();

        let chats = stores::chats(cx);
        let timeline = stores::timeline(cx);
        let session = stores::session(cx);
        let stickers = stores::stickers(cx);
        let picker_search_input = cx.new(|cx| TextInputState::new("Search emoji", cx));
        cx.subscribe(&picker_search_input, |_, _, _, cx| cx.notify())
            .detach();
        let schedule_date_input = cx.new(|cx| TextInputState::new("YYYY-MM-DD", cx));
        let schedule_time_input = cx.new(|cx| TextInputState::new("HH:MM", cx));
        for input in [&schedule_date_input, &schedule_time_input] {
            cx.subscribe(input, |this, _, event: &InputEvent, cx| match event {
                InputEvent::Submit(_) => this.confirm_schedule(cx),
                InputEvent::Change(_) => {
                    if let Some(picker) = this.schedule.as_mut() {
                        picker.error = None;
                    }
                    cx.notify();
                }
            })
            .detach();
        }
        cx.observe(&chats, |v, _, cx| {
            v.sync_composer(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&timeline, |v, timeline, cx| {
            v.sync_composer(cx);
            if let Some(id) = &v.sticker_pack_msg_id
                && !stores::chats(cx)
                    .read(cx)
                    .selected_jid()
                    .is_some_and(|jid| timeline.read(cx).sticker_pack(jid, id).is_some())
            {
                v.dismiss_popovers(cx);
            }
            if let Some(id) = &v.voice_msg_id
                && !stores::chats(cx)
                    .read(cx)
                    .selected_jid()
                    .is_some_and(|jid| timeline.read(cx).media_message(jid, id).is_some())
            {
                v.stop_voice_playback();
            }
            if let Some(id) = &v.media_viewer_msg_id
                && !stores::chats(cx)
                    .read(cx)
                    .selected_jid()
                    .and_then(|jid| timeline.read(cx).viewer_message(jid, id))
                    .is_some_and(|m| m.view_once.is_some() == v.reveal.is_some())
            {
                v.close_media_viewer(cx);
            }
            cx.notify();
        })
        .detach();
        cx.observe(&session, |v, _, cx| {
            v.sync_composer(cx);
            cx.notify();
        })
        .detach();
        cx.observe(&stores::ui(cx), |v, ui, cx| {
            if ui.read(cx).is_app_locked() {
                if v.reveal.is_some() {
                    v.close_media_viewer(cx);
                }
                if v.document.take().is_some() {
                    cx.notify();
                }
            }
        })
        .detach();
        cx.observe(&stickers, |_, _, cx| cx.notify()).detach();

        let subtitle_task = cx.spawn(async move |this, cx| {
            loop {
                crate::platform::sleep(Duration::from_secs(4)).await;
                let ok = this.update(cx, |v, cx| {
                    let should_tick = {
                        let c = stores::chats(cx);
                        let store = c.read(cx);
                        let Some(sel) = store.selected_jid() else {
                            return;
                        };
                        if sel.ends_with("@newsletter")
                            || sel.ends_with("@g.us")
                            || stores::chats::is_bot_jid(sel)
                        {
                            return;
                        }
                        let s = stores::session(cx);
                        let sstore = s.read(cx);
                        let own_jid = sstore.account().and_then(|a| a.jid.as_deref());
                        let own_lid = sstore.account().and_then(|a| a.lid.as_deref());
                        store.chat_by_jid(sel).is_some_and(|ch| {
                            !ch.is_group && !stores::ChatsStore::is_self_chat(&ch, own_jid, own_lid)
                        })
                    };
                    if should_tick {
                        v.subtitle_tick = v.subtitle_tick.wrapping_add(1);
                        cx.notify();
                    }
                });
                if ok.is_err() {
                    break;
                }
            }
        });

        let today_local = oxidezap_core::time::now_utc()
            .with_timezone(&Local)
            .date_naive();

        Self {
            composer_input,
            composer_owner: None,
            composer_writable: false,
            rec_encode_task: None,
            search_input,
            search_open: false,
            search_query: String::new(),
            search_filter_date: None,
            search_calendar_open: false,
            search_calendar_year: today_local.year(),
            search_calendar_month: today_local.month(),
            search_scroll: ScrollHandle::new(),
            search_drawer_seq: 1,
            caption_expanded: false,
            caption_scroll: ScrollHandle::new(),
            attach_menu_open: false,
            picker_open: false,
            picker_tab: PickerTab::Emoji,
            emoji_category: EmojiCategory::Smileys,
            sticker_tab: StickerTab::Favorites,
            picker_search_input,
            picker_scroll: ScrollHandle::new(),
            recorder: oxidezap_audio::AudioRecorder::new(),
            rec_mode: VoiceRecordMode::Idle,
            rec_prior_samples: Vec::new(),
            rec_sample_rate: 48_000,
            rec_started_at: None,
            rec_elapsed_prior_secs: 0,
            rec_elapsed_secs: 0,
            rec_bars: Vec::new(),
            rec_view_once: false,
            rec_encoded: None,
            rec_preview_playing: false,
            rec_tick_task: None,
            select_mode: false,
            selected_msg_ids: HashSet::new(),
            info_msg_id: None,
            event_responses_id: None,
            document: None,
            schedule: None,
            schedule_uncertain: Vec::new(),
            schedule_seq: 0,
            schedule_date_input,
            schedule_time_input,
            business_dialog: None,
            business_pending: None,
            poll_votes_msg_id: None,
            sticker_pack_msg_id: None,
            contact_info_jid: None,
            contact_edit_mode: false,
            edit_first_name,
            edit_last_name,
            edit_phone,
            edit_sync_to_phone: true,
            contact_info_scroll: ScrollHandle::new(),
            copied_toast: None,
            _toast_task: None,
            media_viewer_msg_id: None,
            reveal: None,
            video_player: crate::video::VideoPlayer::new(),
            audio_player: oxidezap_audio::AudioPlayer::new(),
            video_muted: false,
            video_fullscreen: false,
            video_pip: false,
            video_tick_task: None,
            video_load_seq: 0,
            voice_msg_id: None,
            looping_sticker: false,
            voice_downloading_id: None,
            voice_error: None,
            voice_speed: 1.0,
            voice_tick_task: None,
            voice_load_task: None,
            voice_load_seq: 0,
            chat_enter_seq: 1,
            contact_info_seq: 1,
            media_viewer_seq: 1,
            active_pin_index: 0,
            pin_menu_anchor: None,
            channel_more_menu: None,
            channel_status_menu: None,
            chat_more_menu: None,
            chat_more_submenu: None,
            community_switcher_menu: None,
            channel_info_sub: channel_info::ChannelInfoSubPage::Main,
            channel_modal: None,
            channel_admin_info: None,
            channel_reaction_mode: "ALL".to_string(),
            channel_follower_alerts_muted: false,
            channel_admin_alerts_muted: false,
            channel_desc_expanded: false,
            channel_editing_name: false,
            channel_editing_desc: false,
            channel_name_input,
            channel_desc_input,
            channel_transfer_search_input,
            channel_invite_search_input,
            channel_invite_caption_input,
            channel_invite_selected: HashSet::new(),
            channel_privacy_banner_dismissed: false,
            group_info_sub: group_info::GroupInfoSubPage::Main,
            group_info_modal: None,
            group_starred_menu_open: false,
            group_member_search,
            group_starred_search,
            group_admin_search,
            reaction_popup: None,
            react_menu: None,
            msg_menu: None,
            bg_menu: None,
            menu_seq: 1,
            subtitle_tick: 0,
            _subtitle_task: subtitle_task,
            scroll: ScrollHandle::new(),
            pinned_to_bottom: true,
            last_max_scroll_y: 0.0,
            last_chat_jid: None,
            last_chat_account: session.read(cx).active_account(),
            history_start: None,
            resume_reading: true,
            resume_requested_from: None,
            viewport_read_task: None,
            viewport_read_retries: 0,
            gallery_reads: Vec::new(),

            last_msg_count: 0,
            last_tail_len: 0,
        }
    }

    fn next_seq(&mut self) -> u64 {
        let s = self.menu_seq;
        self.menu_seq = self.menu_seq.wrapping_add(1);
        s
    }

    fn sync_composer(&mut self, cx: &mut Context<Self>) {
        let account = stores::session(cx).read(cx).active_account();
        let chats = stores::chats(cx);
        let selected = chats.read(cx).selected_jid();
        let owner = self.composer_owner.as_ref().map(|(a, j)| (*a, j.as_str()));
        let changed = owner != selected.map(|jid| (account, jid));
        if changed {
            self.composer_writable = false;
            self.business_dialog = None;
            self.document = None;
            self.schedule = None;
            self.business_pending = None;
            self.sticker_pack_msg_id = None;
            self.composer_owner = selected.map(|jid| (account, jid.to_owned()));
            stores::stickers(cx).update(cx, |s, cx| s.close_pack(cx));
            self.discard_voice_recording(cx);
            self.stop_voice_playback();
            self.reaction_popup = None;
            if self.media_viewer_msg_id.is_some() {
                self.close_media_viewer(cx);
            }
            self.picker_open = false;
            self.attach_menu_open = false;
        }
        let timeline = stores::timeline(cx);
        let draft = self
            .composer_owner
            .as_ref()
            .map(|(_, jid)| timeline.read(cx).draft_for(jid))
            .unwrap_or_default();
        if changed || self.composer_input.read(cx).value() != draft {
            let draft = draft.to_owned();
            self.composer_input
                .update(cx, |i, cx| i.set_value(draft, cx));
        }
    }

    fn owns_composer(&self, jid: &str, cx: &App) -> bool {
        self.composer_owner
            .as_ref()
            .is_some_and(|(a, j)| *a == stores::session(cx).read(cx).active_account() && j == jid)
            && stores::chats(cx).read(cx).selected_jid() == Some(jid)
    }

    fn submit_text(&mut self, text: String, input: Entity<TextInputState>, cx: &mut Context<Self>) {
        let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned) else {
            return;
        };
        if stores::calls(cx).read(cx).calls.is_busy()
            || self.business_dialog.is_some()
            || self.schedule.is_some()
            || self.document.is_some()
            || self.event_responses_id.is_some()
            || self.sticker_pack_msg_id.is_some()
            || (self.media_viewer_msg_id.is_some() && !self.video_pip)
            || !self.owns_composer(&jid, cx)
            || !stores::chats(cx).read(cx).can_post(&jid)
            || text.trim().is_empty()
            || input.read(cx).value() != text
        {
            return;
        }
        let quoted = stores::timeline(cx).read(cx).reply_target_for(&jid);
        input.update(cx, |i, cx| i.clear(cx));
        self.picker_open = false;
        crate::hooks::send_text(jid, text, quoted, cx);
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn voice_failed(&mut self, detail: String, cx: &mut Context<Self>) {
        self.stop_voice_playback();
        self.voice_error = Some(detail);
        cx.notify();
    }

    fn stop_voice_playback(&mut self) {
        self.voice_error = None;
        self.looping_sticker = false;
        self.voice_tick_task = None;
        self.voice_load_task = None;
        self.voice_load_seq = self.voice_load_seq.wrapping_add(1);
        self.voice_downloading_id = None;
        if self.voice_msg_id.take().is_some() {
            self.audio_player.stop();
        }
    }

    fn install_voice(
        &mut self,
        prepared: oxidezap_audio::PreparedAudio,
        looping: bool,
        cx: &mut Context<Self>,
    ) -> Result<(), oxidezap_audio::PlayerError> {
        let completion = self.audio_player.on_complete();
        if looping {
            self.audio_player.play_looped(prepared)?;
        } else {
            self.audio_player.play_prepared(prepared)?;
        }
        let seq = self.voice_load_seq;
        // Pausing stops repaint ticks. The stream can still fail while paused.
        cx.spawn(async move |this, cx| {
            if completion.await.is_ok() {
                let _ = this.update(cx, |view, cx| {
                    if view.voice_load_seq == seq
                        && view.voice_msg_id.is_some()
                        && let Some(error) = view.audio_player.playback_error()
                    {
                        view.voice_failed(error, cx);
                    }
                });
            }
        })
        .detach();
        if !looping || self.audio_player.is_loading() {
            self.spawn_voice_tick(cx);
        }
        Ok(())
    }

    fn spawn_voice_tick(&mut self, cx: &mut Context<Self>) {
        if self.voice_tick_task.is_some() {
            return;
        }
        let task = cx.spawn(async move |this, cx| {
            loop {
                crate::platform::sleep(Duration::from_millis(50)).await;
                let keep = this
                    .update(cx, |v, cx| {
                        let active = v.audio_player.is_playing() || v.audio_player.is_loading();
                        let finished = v.audio_player.is_finished();
                        if v.voice_msg_id.is_some()
                            && let Some(error) = v.audio_player.playback_error()
                        {
                            v.voice_failed(error, cx);
                            return false;
                        }
                        if finished {
                            v.voice_msg_id = None;
                        }
                        let keep = v.voice_msg_id.is_some()
                            && active
                            && (!v.looping_sticker || v.audio_player.is_loading());
                        if !keep {
                            v.voice_tick_task = None;
                        }
                        cx.notify();
                        keep
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.voice_tick_task = Some(task);
    }

    pub fn toggle_voice_message(&mut self, msg_id: String, cx: &mut Context<Self>) {
        if !self.looping_sticker
            && self.voice_msg_id.as_deref() == Some(msg_id.as_str())
            && (self.audio_player.is_loading() || self.audio_player.total_secs() > 0.0)
            && !self.audio_player.is_finished()
        {
            if self.audio_player.is_active() {
                self.audio_player.pause();
            } else {
                self.audio_player.resume();
            }
            self.spawn_voice_tick(cx);
            cx.notify();
            return;
        }

        self.close_media_viewer(cx);
        self.play_message_audio(msg_id, false, cx);
    }

    fn play_message_audio(&mut self, msg_id: String, looping: bool, cx: &mut Context<Self>) {
        self.stop_voice_playback();
        self.audio_player.unlock();
        let seq = self.voice_load_seq;
        self.voice_msg_id = Some(msg_id.clone());
        self.looping_sticker = looping;
        let speed = if looping { 1.0 } else { self.voice_speed };
        let private = matches!(self.reveal, Some(view_once::Reveal::Audio));
        let cached_bytes = if private {
            self.voice_downloading_id = Some(msg_id.clone());
            None
        } else {
            stores::timeline(cx).read(cx).downloaded_audio_for(&msg_id)
        };
        let row = stores::chats(cx).read(cx).selected_jid().and_then(|jid| {
            stores::timeline(cx)
                .read(cx)
                .media_message(jid, &msg_id)
                .cloned()
        });
        let media = row
            .as_ref()
            .filter(|m| m.view_once.is_some() == private)
            .and_then(|m| m.media.as_ref());
        let voice = media.filter(|m| m.media_type == MediaType::Audio);
        let inline_bytes = voice
            .filter(|md| !md.data.is_empty())
            .map(|md| md.data.clone());
        let cache_key = voice.and_then(|m| m.cache_key.as_deref());
        let dl_meta = if looping {
            media.and_then(|m| m.sticker_audio.as_deref().cloned())
        } else {
            voice.and_then(|m| m.downloadable.clone())
        };

        let client = stores::session(cx).read(cx).client_arc();
        let read_rx = if cached_bytes.is_none() && inline_bytes.is_none() {
            cache_key.and_then(|k| {
                client
                    .as_ref()
                    .map(|c| c.media_cache().read_deferred(k, 64 * 1024 * 1024))
            })
        } else {
            None
        };

        if looping || (cached_bytes.is_none() && inline_bytes.is_none() && read_rx.is_none()) {
            self.voice_downloading_id = Some(msg_id.clone());
        }
        cx.notify();

        self.voice_load_task = Some(cx.spawn(async move |this, cx| {
            let (bytes, cache) = if let Some(b) = cached_bytes.or(inline_bytes) {
                (Ok(b), false)
            } else if let Some(rx) = read_rx
                && let Ok(Ok(b)) = rx.await
            {
                (Ok(b), true)
            } else if let (Some(client), Some(dl)) = (client, dl_meta) {
                (
                    voice_download(client.download_downloadable_media(dl).await),
                    true,
                )
            } else {
                (Err(crate::tr!(AudioUnavailable).to_string()), false)
            };
            let Ok(Some(bytes)) = this.update(cx, |v, cx| {
                if v.voice_load_seq != seq {
                    return None;
                }
                match bytes {
                    Ok(bytes) => {
                        if cache && !private {
                            stores::timeline(cx).update(cx, |tl, cx| {
                                tl.apply_audio_downloaded(msg_id, bytes.clone(), cx);
                            });
                        }
                        Some(bytes)
                    }
                    Err(detail) => {
                        v.voice_failed(detail, cx);
                        None
                    }
                }
            }) else {
                return;
            };

            let prepared = cx
                .background_spawn(async move {
                    oxidezap_audio::AudioPlayer::prepare(bytes.to_vec(), speed)
                })
                .await;

            let _ = this.update(cx, |v, cx| {
                if v.voice_load_seq != seq {
                    return;
                }
                v.voice_downloading_id = None;
                v.audio_player.set_speed(speed);
                if let Err(error) = prepared.and_then(|p| v.install_voice(p, looping, cx)) {
                    return v.voice_failed(error.to_string(), cx);
                }
                cx.notify();
            });
        }));
    }

    pub fn cycle_voice_speed(&mut self, msg_id: String, cx: &mut Context<Self>) {
        let cur = self.voice_speed;
        let next = if (cur - 1.0).abs() < 0.05 {
            1.5
        } else if (cur - 1.5).abs() < 0.05 {
            2.0
        } else {
            1.0
        };
        self.voice_speed = next;
        if self.looping_sticker {
            cx.notify();
            return;
        }
        self.audio_player.set_speed(next);

        if self.voice_msg_id.as_deref() == Some(msg_id.as_str())
            && self.audio_player.voice_rate_requires_restart()
            && self.audio_player.is_active()
            && let Some(bytes) = stores::timeline(cx).read(cx).downloaded_audio_for(&msg_id)
        {
            let seq = self.voice_load_seq;
            cx.spawn(async move |this, cx| {
                let prepared = cx
                    .background_spawn(async move {
                        oxidezap_audio::AudioPlayer::prepare(bytes.to_vec(), next)
                    })
                    .await;
                let _ = this.update(cx, |v, cx| {
                    if v.voice_load_seq != seq
                        || v.voice_speed != next
                        || v.audio_player.is_finished()
                        || v.voice_msg_id.is_none()
                    {
                        return;
                    }
                    let frac = v.audio_player.progress();
                    let was_playing = v.audio_player.is_active();
                    v.voice_load_seq = v.voice_load_seq.wrapping_add(1);
                    if let Err(error) = prepared.and_then(|p| v.install_voice(p, false, cx)) {
                        return v.voice_failed(error.to_string(), cx);
                    }
                    let _ = v.audio_player.seek(frac);
                    if !was_playing {
                        v.audio_player.pause();
                    }
                    cx.notify();
                });
            })
            .detach();
        }
        cx.notify();
    }

    pub fn seek_voice_message(&mut self, msg_id: String, fraction: f32, cx: &mut Context<Self>) {
        if self.voice_msg_id.as_deref() == Some(msg_id.as_str()) && self.audio_player.is_active() {
            let _ = self.audio_player.seek(fraction);
            cx.notify();
        }
    }

    fn switch_media_item(&mut self, next: Option<String>, cx: &mut Context<Self>) {
        if self.reveal.take().is_some() || self.looping_sticker {
            self.stop_voice_playback();
        }
        self.audio_player.stop();
        self.rec_preview_playing = false;
        self.video_tick_task = None;
        self.video_load_seq = self.video_load_seq.wrapping_add(1);
        self.video_player.unload();
        self.video_fullscreen = false;
        self.video_pip = false;
        self.caption_expanded = false;
        let previous = std::mem::replace(&mut self.media_viewer_msg_id, next);
        if let Some(id) = previous
            && self.media_viewer_msg_id.as_ref() != Some(&id)
        {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.evict_video(&id, cx);
                tl.retry_video_posters(cx);
            });
        }
        stores::nav(cx).update(cx, |n, cx| {
            n.set_viewer_open(self.media_viewer_msg_id.is_some(), cx)
        });
    }

    pub(crate) fn step_gallery(
        &mut self,
        step: media_viewer::GalleryStep,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(active) = self.media_viewer_msg_id.as_deref() else {
            return false;
        };
        if self.video_pip || self.video_fullscreen || self.reveal.is_some() {
            return false;
        }
        let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned) else {
            return false;
        };
        let messages = stores::timeline(cx).read(cx).messages_for(&jid);
        let Some(row) = messages
            .iter()
            .find(|m| m.id == active && album::gallery_item(m))
        else {
            return false;
        };
        let gallery = album::gallery(&messages, row);
        if let Some(position) = gallery.iter().position(|m| m.id == active)
            && let Some(next) = step.neighbor(&gallery, position)
        {
            self.open_media_viewer(next.id.clone(), cx);
        }
        true
    }

    pub fn open_media_viewer(&mut self, msg_id: String, cx: &mut Context<Self>) {
        let Some(row) = stores::chats(cx).read(cx).selected_jid().and_then(|jid| {
            stores::timeline(cx)
                .read(cx)
                .viewer_message(jid, &msg_id)
                .cloned()
        }) else {
            return;
        };
        if row.view_once.is_some() && stores::ui(cx).read(cx).is_app_locked() {
            return;
        }
        self.dismiss_popovers(cx);
        self.stop_voice_playback();
        self.media_viewer_seq = self.media_viewer_seq.wrapping_add(1);
        self.switch_media_item(Some(msg_id.clone()), cx);
        if row.view_once.is_none()
            && let Some(media) = row.media.as_ref()
            && (media.media_type == MediaType::Sticker
                || (album::is_grouped(&row) && media.media_type == MediaType::Image))
            && media.cache_key.is_none()
            && (media.data_is_preview || media.data.is_empty())
            && let Some(dl) = media
                .downloadable
                .as_ref()
                .or(media.preview_downloadable.as_ref())
        {
            crate::hooks::enqueue_media_priority(msg_id.clone(), dl.clone(), cx);
        }

        if let Some(once) = row.view_once {
            self.open_view_once(&row, once.kind, cx);
        } else if let Some(media) = row
            .media
            .as_ref()
            .filter(|media| media.media_type == MediaType::Video)
        {
            self.start_video_for_message(msg_id, media, cx);
        }
        cx.notify();
    }

    pub fn close_media_viewer(&mut self, cx: &mut Context<Self>) {
        self.switch_media_item(None, cx);
        cx.notify();
    }

    fn start_video_for_message(
        &mut self,
        msg_id: String,
        media: &oxidezap_core::MediaContent,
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
        let prep = self.video_player.set_downloading();
        let account = stores::session(cx).read(cx).active_account();
        let client = stores::session(cx).read(cx).client_arc();

        let key = media.cache_key.clone();
        let request =
            stores::timeline(cx).update(cx, |tl, _| tl.mark_video_poster_requested(&msg_id));
        cx.spawn(async move |this, cx| {
            let current = |v: &Self, cx: &App| {
                v.video_load_seq == seq
                    && v.video_player.owns_preparation(&prep)
                    && stores::session(cx).read(cx).active_account() == account
                    && stores::timeline(cx)
                        .read(cx)
                        .poster_is_current(&msg_id, request)
            };
            let result = crate::hooks::media_queue::load_video(
                cx,
                cached_bytes,
                key,
                dl_meta,
                client,
                |cx, stage| {
                    this.update(cx, |v, cx| {
                        if !current(v, cx) {
                            return false;
                        }
                        v.video_player.set_load_stage(stage);
                        cx.notify();
                        true
                    })
                    .unwrap_or(false)
                },
            )
            .await;
            let visible = this.update(cx, |v, cx| current(v, cx)).unwrap_or(false);
            // Closing the gallery releases the payload but a successful decode
            // still belongs to the timeline until its request is invalidated.
            cx.update(|cx| {
                stores::timeline(cx).update(cx, |tl, cx| {
                    if !tl.poster_is_current(&msg_id, request) {
                        return;
                    }
                    let poster = result
                        .as_ref()
                        .ok()
                        .and_then(|(d, _)| d.current_frame())
                        .and_then(|f| f.poster());
                    tl.finish_video_poster(msg_id.clone(), request, poster, cx);
                    if visible && let Ok((_, bytes)) = &result {
                        tl.apply_video_downloaded(msg_id.clone(), bytes.clone(), cx);
                    }
                });
            });
            if !visible {
                return;
            }
            let _ = this.update(cx, |v, cx| {
                if v.video_load_seq != seq
                    || !v.video_player.owns_preparation(&prep)
                    || stores::session(cx).read(cx).active_account() != account
                {
                    return;
                }
                match result {
                    Ok((mut decoder, _)) => {
                        if let Some(audio) = decoder.take_audio() {
                            v.video_player.set_audio(audio);
                        }
                        v.video_player.load(decoder);
                        v.video_loaded(cx);
                    }
                    Err(e) => {
                        v.video_player.set_error(e.to_string());
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn cache_video_poster(&self, cx: &mut Context<Self>) {
        if self.reveal.is_none()
            && let Some(id) = &self.media_viewer_msg_id
            && stores::timeline(cx).read(cx).video_poster_for(id).is_none()
            && let Some(poster) = self.video_player.poster()
        {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.apply_video_poster(id.clone(), poster, cx);
            });
        }
    }

    fn video_loaded(&mut self, cx: &mut Context<Self>) {
        self.cache_video_poster(cx);
        if !self.rec_preview_playing || self.audio_player.is_finished() {
            self.toggle_video_playback(cx);
        } else {
            self.sync_video_tick(cx);
        }
    }

    fn needs_video_tick(&self) -> bool {
        let state = self.video_player.state();
        state.is_playing() || (state.is_paused() && self.video_player.needs_frame())
    }

    fn tick_video(&mut self, cx: &mut Context<Self>) -> bool {
        let was_playing = self.video_player.state().is_playing();
        let had_frame = self.video_player.has_frame();
        let changed = self.video_player.update();
        let first_frame = !had_frame && self.video_player.has_frame();
        if first_frame {
            self.cache_video_poster(cx);
        }
        if was_playing && !self.video_player.state().is_playing() {
            self.audio_player.stop();
        }
        let keep = self.needs_video_tick();
        if !keep {
            self.video_tick_task = None;
        }
        if first_frame || changed || !keep {
            cx.notify();
        }
        keep
    }

    fn sync_video_tick(&mut self, cx: &mut Context<Self>) {
        if !self.needs_video_tick() {
            self.video_tick_task = None;
            return;
        }
        if self.video_tick_task.is_some() {
            return;
        }
        self.video_tick_task = Some(cx.spawn(async move |this, cx| {
            loop {
                crate::platform::sleep(Duration::from_millis(33)).await;
                if !this.update(cx, |v, cx| v.tick_video(cx)).unwrap_or(false) {
                    break;
                }
            }
        }));
    }

    fn sync_video_audio(&mut self) {
        let state = self.video_player.state();
        if state.is_playing() {
            self.stop_voice_preview();
            if !self.video_muted {
                self.video_player.start_audio(&mut self.audio_player);
            }
        } else if state.is_error() && !self.rec_preview_playing && self.voice_msg_id.is_none() {
            // A rejected seek cancels the tick before it can stop the soundtrack.
            self.audio_player.stop();
        }
    }

    pub fn toggle_video_playback(&mut self, cx: &mut Context<Self>) {
        if self.video_player.state().is_playing() {
            self.video_player.pause();
            self.audio_player.pause();
        } else {
            self.video_player.play();
            self.sync_video_audio();
        }
        self.sync_video_tick(cx);
        cx.notify();
    }

    pub fn toggle_video_mute(&mut self, cx: &mut Context<Self>) {
        self.video_muted = !self.video_muted;
        if self.video_muted && !self.rec_preview_playing {
            self.audio_player.stop();
        } else {
            self.sync_video_audio();
        }
        cx.notify();
    }

    pub fn seek_video(&mut self, fraction: f32, cx: &mut Context<Self>) {
        let _ = self.video_player.seek_fraction(fraction);
        self.sync_video_tick(cx);
        self.sync_video_audio();
        cx.notify();
    }

    pub fn cycle_video_speed(&mut self, cx: &mut Context<Self>) {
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
        let state = self.video_player.state();
        if !self.video_muted
            && (state.is_playing()
                || (state.is_paused() && !self.rec_preview_playing && self.voice_msg_id.is_none()))
        {
            self.audio_player.stop();
            if state.is_playing() {
                self.sync_video_audio();
            }
        }
        cx.notify();
    }

    pub fn open_contact_info(&mut self, jid: String, cx: &mut Context<Self>) {
        self.dismiss_popovers(cx);
        self.search_open = false;
        self.search_calendar_open = false;
        self.contact_info_jid = Some(jid.clone());
        self.contact_info_seq = self.contact_info_seq.wrapping_add(1);
        self.contact_edit_mode = false;
        self.group_info_sub = group_info::GroupInfoSubPage::Main;
        self.group_info_modal = None;
        self.channel_info_sub = channel_info::ChannelInfoSubPage::Main;
        self.channel_modal = None;
        self.channel_editing_name = false;
        self.channel_editing_desc = false;
        self.channel_desc_expanded = false;
        if jid.ends_with("@newsletter") {
            let is_admin = stores::chats(cx)
                .read(cx)
                .chat_by_jid(&jid)
                .and_then(|c| c.channel_info.as_ref().map(|i| i.role))
                .is_some_and(|r| matches!(r, ChannelRole::Owner | ChannelRole::Admin));
            if is_admin {
                let this = cx.entity();
                crate::hooks::load_channel_admin_info(
                    jid,
                    move |info, cx| {
                        this.update(cx, |v, cx| {
                            v.channel_admin_info = Some(info);
                            cx.notify();
                        });
                    },
                    cx,
                );
            }
        } else {
            if !jid.ends_with("@g.us") || stores::chats(cx).read(cx).needs_chat_info(&jid) {
                crate::hooks::load_chat_info(jid.clone(), cx);
            }
            crate::hooks::load_shared_media(jid, cx);
        }
        cx.notify();
    }

    pub fn show_copied_toast(&mut self, text: String, cx: &mut Context<Self>) {
        self.copied_toast = Some(text);
        self._toast_task = Some(cx.spawn(async move |this, cx| {
            crate::platform::sleep(Duration::from_secs(2)).await;
            let _ = this.update(cx, |v, cx| {
                v.copied_toast = None;
                v._toast_task = None;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn start_voice_recording(&mut self, resume: bool, cx: &mut Context<Self>) {
        self.stop_voice_playback();
        self.attach_menu_open = false;
        self.picker_open = false;
        self.stop_voice_preview();
        if !resume {
            self.rec_prior_samples.clear();
            self.rec_bars.clear();
            self.rec_elapsed_prior_secs = 0;
            self.rec_elapsed_secs = 0;
            self.rec_encoded = None;
            self.rec_view_once = false;
        }
        if let Err(err) = self.recorder.start() {
            log::warn!("[voice] failed to start recorder: {err}");
            self.show_copied_toast("Microphone unavailable".to_string(), cx);
            return;
        }
        self.rec_encode_task = None;
        self.rec_encoded = None;
        self.rec_mode = VoiceRecordMode::Recording;
        self.rec_started_at = Some(wacore::time::Instant::now());
        self.spawn_rec_tick(cx);
        cx.notify();
    }

    fn spawn_rec_tick(&mut self, cx: &mut Context<Self>) {
        self.rec_tick_task = None;
        let task = cx.spawn(async move |this, cx| {
            loop {
                crate::platform::sleep(Duration::from_millis(120)).await;
                let keep = this
                    .update(cx, |v, cx| {
                        if v.rec_mode != VoiceRecordMode::Recording {
                            v.rec_tick_task = None;
                            return false;
                        }
                        let level = (v.recorder.level() * 100.0).round().clamp(10.0, 100.0) as u8;
                        v.rec_bars.push(level);
                        if v.rec_bars.len() > 48 {
                            let excess = v.rec_bars.len() - 48;
                            v.rec_bars.drain(..excess);
                        }
                        if let Some(started) = v.rec_started_at {
                            v.rec_elapsed_secs =
                                v.rec_elapsed_prior_secs + started.elapsed().as_secs() as u32;
                        }
                        cx.notify();
                        true
                    })
                    .unwrap_or(false);
                if !keep {
                    break;
                }
            }
        });
        self.rec_tick_task = Some(task);
    }

    fn pause_voice_recording(&mut self, cx: &mut Context<Self>) {
        if self.rec_mode != VoiceRecordMode::Recording {
            return;
        }
        self.rec_tick_task = None;
        self.rec_mode = VoiceRecordMode::Paused;
        let stop_res = self.recorder.stop();
        if let Ok(oxidezap_audio::Recording::Samples(captured)) = stop_res {
            self.rec_sample_rate = captured.sample_rate.max(1);
            self.rec_prior_samples.extend(captured.samples);
            self.rec_elapsed_prior_secs =
                (self.rec_prior_samples.len() as f64 / f64::from(self.rec_sample_rate)) as u32;
            self.rec_elapsed_secs = self.rec_elapsed_prior_secs;
            let samples = self.rec_prior_samples.clone();
            let rate = self.rec_sample_rate;
            let dur = self.rec_elapsed_secs.max(1);
            self.rec_encode_task = Some(cx.spawn(async move |this, cx| {
                let encoded = cx
                    .background_spawn(async move {
                        let rec = oxidezap_audio::RecordedAudio {
                            samples,
                            sample_rate: rate,
                            duration_secs: dur,
                        };
                        let prepared = rec.prepare();
                        oxidezap_audio::encode_to_opus_ogg(&prepared)
                            .ok()
                            .map(|bytes| {
                                std::sync::Arc::new(oxidezap_audio::EncodedNote {
                                    bytes,
                                    waveform: prepared.waveform,
                                    duration_secs: prepared.duration_secs,
                                })
                            })
                    })
                    .await;
                if let Some(note) = encoded {
                    let _ = this.update(cx, |v, cx| {
                        v.rec_encoded = Some(note);
                        cx.notify();
                    });
                }
            }));
        }
        cx.notify();
    }

    fn discard_voice_recording(&mut self, cx: &mut Context<Self>) {
        self.rec_tick_task = None;
        if self.rec_mode == VoiceRecordMode::Recording {
            self.recorder.cancel();
        }
        self.stop_voice_preview();
        self.rec_encode_task = None;
        self.rec_mode = VoiceRecordMode::Idle;
        self.rec_prior_samples.clear();
        self.rec_bars.clear();
        self.rec_started_at = None;
        self.rec_elapsed_prior_secs = 0;
        self.rec_elapsed_secs = 0;
        self.rec_view_once = false;
        self.rec_encoded = None;
        cx.notify();
    }

    fn stop_voice_preview(&mut self) {
        if std::mem::take(&mut self.rec_preview_playing) {
            self.audio_player.stop();
        }
    }

    fn toggle_voice_preview_play(&mut self, cx: &mut Context<Self>) {
        if self.rec_preview_playing {
            self.stop_voice_preview();
            cx.notify();
            return;
        }
        let Some(note) = self.rec_encoded.clone() else {
            return;
        };
        self.stop_voice_playback();
        self.video_player.pause();
        self.sync_video_tick(cx);
        self.audio_player.stop();
        self.audio_player.set_speed(1.0);
        if self.audio_player.play(note.bytes.clone()).is_ok() {
            self.rec_preview_playing = true;
        }
        cx.notify();
    }

    fn send_recorded_voice(&mut self, jid: String, cx: &mut Context<Self>) {
        if !self.owns_composer(&jid, cx)
            || (self.rec_mode != VoiceRecordMode::Recording && self.rec_encoded.is_none())
        {
            return;
        }
        let account = stores::session(cx).read(cx).active_account();
        let view_once = self.rec_view_once;
        let quoted = stores::timeline(cx).update(cx, |t, cx| {
            let q = t.reply_target_for(&jid);
            if q.is_some() {
                t.clear_reply_target(&jid, cx);
            }
            q
        });
        if self.rec_mode == VoiceRecordMode::Recording {
            self.rec_tick_task = None;
            if let Ok(oxidezap_audio::Recording::Samples(captured)) = self.recorder.stop() {
                self.rec_sample_rate = captured.sample_rate.max(1);
                self.rec_prior_samples.extend(captured.samples);
            }
            let samples = std::mem::take(&mut self.rec_prior_samples);
            let rate = self.rec_sample_rate.max(1);
            let dur = ((samples.len() as f64 / f64::from(rate)) as u32).max(1);
            self.discard_voice_recording(cx);
            cx.spawn(async move |_, cx| {
                let encoded = cx
                    .background_spawn(async move {
                        let rec = oxidezap_audio::RecordedAudio {
                            samples,
                            sample_rate: rate,
                            duration_secs: dur,
                        };
                        let prepared = rec.prepare();
                        oxidezap_audio::encode_to_opus_ogg(&prepared)
                            .ok()
                            .map(|bytes| (bytes, prepared.waveform, prepared.duration_secs.max(1)))
                    })
                    .await;
                if let Some((bytes, waveform, secs)) = encoded {
                    cx.update(|cx| {
                        if stores::session(cx).read(cx).active_account() != account {
                            return;
                        }
                        crate::hooks::send_voice_note(
                            jid, bytes, secs, waveform, view_once, quoted, cx,
                        );
                    });
                }
            })
            .detach();
            return;
        }
        if let Some(note) = self.rec_encoded.clone() {
            crate::hooks::send_voice_note(
                jid,
                note.bytes.clone(),
                note.duration_secs.max(1),
                note.waveform.clone(),
                view_once,
                quoted,
                cx,
            );
            self.discard_voice_recording(cx);
        }
    }

    fn handle_attach_action(&mut self, action: AttachAction, jid: String, cx: &mut Context<Self>) {
        self.attach_menu_open = false;
        cx.notify();
        match action {
            AttachAction::Document => {
                let rx = crate::platform::picker::choose_category(
                    cx,
                    crate::platform::picker::AttachmentCategory::Document,
                );
                cx.spawn(async move |_, cx| {
                    if let Ok(chosen) = rx.await
                        && !chosen.files.is_empty()
                    {
                        cx.update(|cx| {
                            crate::hooks::send_picked_files(jid, chosen.files, None, cx);
                        });
                    }
                })
                .detach();
            }
            AttachAction::PhotosVideos | AttachAction::Camera | AttachAction::NewSticker => {
                let rx = crate::platform::picker::choose_category(
                    cx,
                    crate::platform::picker::AttachmentCategory::PhotosVideos,
                );
                cx.spawn(async move |_, cx| {
                    if let Ok(chosen) = rx.await
                        && !chosen.files.is_empty()
                    {
                        cx.update(|cx| {
                            crate::hooks::send_picked_files(jid, chosen.files, None, cx);
                        });
                    }
                })
                .detach();
            }
            AttachAction::Audio => {
                let rx = crate::platform::picker::choose(cx);
                cx.spawn(async move |_, cx| {
                    if let Ok(chosen) = rx.await
                        && !chosen.files.is_empty()
                    {
                        cx.update(|cx| {
                            crate::hooks::send_picked_files(jid, chosen.files, None, cx);
                        });
                    }
                })
                .detach();
            }
            AttachAction::Contact => {
                self.show_copied_toast("Select a contact to share".to_string(), cx)
            }
            AttachAction::Poll => {
                self.show_copied_toast("Poll composer coming soon".to_string(), cx)
            }
            AttachAction::Event => {
                self.show_copied_toast("Event composer coming soon".to_string(), cx)
            }
        }
    }

    fn has_popover(&self) -> bool {
        self.pin_menu_anchor.is_some()
            || self.channel_more_menu.is_some()
            || self.channel_status_menu.is_some()
            || self.chat_more_menu.is_some()
            || self.community_switcher_menu.is_some()
            || self.reaction_popup.is_some()
            || self.react_menu.is_some()
            || self.msg_menu.is_some()
            || self.bg_menu.is_some()
            || self.info_msg_id.is_some()
            || self.event_responses_id.is_some()
            || self.document.is_some()
            || self.business_dialog.is_some()
            || self.poll_votes_msg_id.is_some()
            || self.sticker_pack_msg_id.is_some()
            || self.attach_menu_open
            || self.picker_open
    }

    pub fn dismiss_popovers(&mut self, cx: &mut Context<Self>) {
        let had = self.has_popover();
        self.pin_menu_anchor = None;
        self.channel_more_menu = None;
        self.channel_status_menu = None;
        self.chat_more_menu = None;
        self.chat_more_submenu = None;
        self.community_switcher_menu = None;
        self.reaction_popup = None;
        self.react_menu = None;
        self.msg_menu = None;
        self.bg_menu = None;
        self.info_msg_id = None;
        self.event_responses_id = None;
        self.document = None;
        self.business_dialog = None;
        self.poll_votes_msg_id = None;
        self.sticker_pack_msg_id = None;
        stores::stickers(cx).update(cx, |s, cx| s.close_pack(cx));
        self.attach_menu_open = false;
        self.picker_open = false;
        if had {
            cx.notify();
        }
    }

    fn read_viewport(
        &mut self,
        jid: String,
        candidates: Vec<(usize, std::sync::Arc<oxidezap_core::ChatMessage>)>,
        visible_tiles: album::VisibleAlbumReads,
        cx: &mut Context<Self>,
    ) {
        if !crate::hooks::attention::timeline_visible(&jid, cx) {
            return;
        }
        let visible =
            history_scroll::visible_items(&self.scroll, candidates.iter().map(|(index, _)| *index));
        let mut messages: Vec<VisibleMessage> = candidates
            .iter()
            .filter(|(index, _)| visible.contains(index))
            .map(|(_, row)| VisibleMessage {
                id: row.id.clone(),
                sender: row.sender.clone(),
            })
            .collect();
        let remaining = oxidezap_core::MAX_VISIBLE_READ.saturating_sub(messages.len());
        messages.extend(visible_tiles.take().into_iter().take(remaining));
        let manually_unread = stores::chats(cx)
            .read(cx)
            .chat_by_jid(&jid)
            .is_some_and(|chat| chat.manually_unread);
        self.submit_visible_reads(jid, messages, manually_unread, cx);
    }

    fn submit_visible_reads(
        &mut self,
        jid: String,
        timeline: Vec<VisibleMessage>,
        manually_unread: bool,
        cx: &mut Context<Self>,
    ) {
        if self.viewport_read_task.is_some()
            || !crate::hooks::attention::chat_visible(&jid, cx)
            || self.business_dialog.is_some()
            || self.document.is_some()
            || self.event_responses_id.is_some()
            || self.sticker_pack_msg_id.is_some()
        {
            return;
        }
        let session = stores::session(cx);
        if !matches!(
            session.read(cx).app_state(),
            oxidezap_core::AppState::Connected
        ) {
            return;
        }
        let Some(client) = session.read(cx).client_arc() else {
            return;
        };
        let messages: Vec<_> = self
            .gallery_reads
            .iter()
            .cloned()
            .chain(
                timeline
                    .into_iter()
                    .filter(|key| !self.gallery_reads.contains(key)),
            )
            .take(oxidezap_core::MAX_VISIBLE_READ)
            .collect();
        if messages.is_empty() && !manually_unread {
            return;
        }
        let rx = client.mark_visible_read(jid.clone(), messages.clone());
        let retries = self.viewport_read_retries;
        self.viewport_read_task = Some(cx.spawn(async move |view, cx| {
            let result = rx.await;
            let retry = retries < 3 && matches!(&result, Ok(Err(error)) if error.retryable);
            if retry {
                crate::platform::sleep(Duration::from_millis(250 << retries)).await;
            }
            let _ = view.update(cx, |v, cx| {
                v.viewport_read_task = None;
                if !stores::session(cx)
                    .read(cx)
                    .client_arc()
                    .is_some_and(|current| std::sync::Arc::ptr_eq(&client, &current))
                {
                    return;
                }
                if matches!(result, Ok(Ok(()))) {
                    v.viewport_read_retries = 0;
                    v.gallery_reads.retain(|key| !messages.contains(key));
                    stores::timeline(cx).update(cx, |tl, cx| {
                        tl.acknowledge_visible_read(&jid, &messages, cx)
                    });
                    if !v.gallery_reads.is_empty() {
                        cx.notify();
                    }
                } else if retry && crate::hooks::attention::chat_visible(&jid, cx) {
                    v.viewport_read_retries = retries + 1;
                    cx.notify();
                }
            });
        }));
    }

    fn timeline_scrolled(&mut self, jid: &str, cx: &mut Context<Self>) {
        self.resume_reading = false;
        self.viewport_read_retries = 0;
        let maximum = f32::from(self.scroll.max_offset().y).max(0.);
        let position = (-f32::from(self.scroll.offset().y)).max(0.);
        self.pinned_to_bottom = (maximum - position) <= 1.;
        self.last_max_scroll_y = maximum;
        crate::hooks::message_sync::maybe_load_older_on_scroll(jid, position, maximum, cx);
        cx.notify();
    }

    pub fn page_history(&mut self, down: bool, cx: &mut Context<Self>) -> bool {
        let Some(jid) = self.last_chat_jid.as_deref() else {
            return false;
        };
        if self.search_open
            || self.contact_info_jid.is_some()
            || self.has_popover()
            || self.group_info_modal.is_some()
            || self.channel_modal.is_some()
            || self.media_viewer_msg_id.is_some()
            || !crate::hooks::attention::timeline_visible(jid, cx)
        {
            return false;
        }
        let offset = self.scroll.offset();
        let maximum = self.scroll.max_offset().y;
        let y = crate::platform::keyboard::page_offset(
            offset.y,
            self.scroll.bounds().size.height,
            maximum,
            down,
        );
        if y != offset.y {
            self.scroll.set_offset(point(offset.x, y));
            self.pinned_to_bottom = y == -maximum;
            cx.notify();
        }
        if !down {
            if y == Pixels::ZERO {
                if stores::timeline(cx).read(cx).has_older(jid) {
                    self.pinned_to_bottom = false;
                }
                crate::hooks::load_older_messages(jid.to_owned(), cx);
            } else {
                crate::hooks::message_sync::maybe_load_older_on_scroll(
                    jid,
                    f32::from(-y),
                    f32::from(maximum),
                    cx,
                );
            }
        }
        true
    }

    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.schedule.is_some() {
            if !self.schedule.as_ref().is_some_and(|p| p.pending) {
                self.close_schedule_picker(cx);
            }
            return true;
        }
        if self.media_viewer_msg_id.is_some() {
            if self.caption_expanded {
                self.caption_expanded = false;
                cx.notify();
            } else if self.video_fullscreen {
                self.video_fullscreen = false;
                cx.notify();
            } else {
                self.close_media_viewer(cx);
            }
            return true;
        }
        if self.has_popover() {
            self.dismiss_popovers(cx);
            return true;
        }
        if self.channel_modal.is_some() {
            self.channel_modal = None;
            cx.notify();
            return true;
        }
        if self.channel_editing_name || self.channel_editing_desc {
            self.channel_editing_name = false;
            self.channel_editing_desc = false;
            cx.notify();
            return true;
        }
        if self.contact_edit_mode {
            self.contact_edit_mode = false;
            cx.notify();
            return true;
        }
        if self.group_info_modal.is_some() {
            self.group_info_modal = None;
            cx.notify();
            return true;
        }
        if self.group_starred_menu_open {
            self.group_starred_menu_open = false;
            cx.notify();
            return true;
        }
        if self.group_info_sub != group_info::GroupInfoSubPage::Main {
            self.group_info_sub = group_info::GroupInfoSubPage::Main;
            cx.notify();
            return true;
        }
        if self.contact_info_jid.is_some() {
            self.contact_info_jid = None;
            cx.notify();
            return true;
        }
        if self.select_mode {
            self.select_mode = false;
            self.selected_msg_ids.clear();
            cx.notify();
            return true;
        }
        if self.search_calendar_open {
            self.search_calendar_open = false;
            cx.notify();
            return true;
        }
        if self.search_open {
            self.search_open = false;
            self.search_query.clear();
            self.search_filter_date = None;
            self.search_input.update(cx, |i, cx| i.clear(cx));
            cx.notify();
            return true;
        }
        if let Some(jid) = stores::chats(cx).read(cx).selected_jid().map(str::to_owned)
            && stores::timeline(cx)
                .read(cx)
                .reply_target_for(&jid)
                .is_some()
        {
            stores::timeline(cx).update(cx, |t, cx| t.clear_reply_target(&jid, cx));
            return true;
        }
        false
    }
}

fn menu_row(
    id: impl Into<SharedString>,
    icon: IconName,
    label: impl Into<SharedString>,
    danger: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let hover_bg = theme.list_hover;

    div()
        .id(id.into())
        .w_full()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_sm)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            svg()
                .path(icon.path())
                .size(icon_sm)
                .flex_shrink_0()
                .text_color(fg),
        )
        .child(
            div()
                .text_size(metrics.text_secondary())
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .child(label.into()),
        )
        .into_any_element()
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::ChatView,
        );
        let t_render_start = wacore::time::Instant::now();
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let selected_jid = stores::chats(cx).read(cx).selected_jid().map(str::to_owned);
        let Some(jid) = selected_jid else {
            self.last_chat_jid = None;
            return div()
                .id("chat-view-empty")
                .flex_1()
                .h_full()
                .bg(theme.surface)
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics.space_md())
                .child(
                    svg()
                        .path(IconName::NavChats.path())
                        .size(metrics.avatar_call())
                        .text_color(theme.muted_foreground.opacity(0.35)),
                )
                .child(
                    Text::new(crate::tr!(SelectChatPrompt))
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Muted),
                )
                .into_any_element();
        };

        let Some(chat) = stores::chats(cx).read(cx).chat_by_jid(&jid) else {
            return div()
                .id("chat-view-missing")
                .flex_1()
                .h_full()
                .bg(theme.surface)
                .into_any_element();
        };

        if let Some(pending_info) = stores::chats(cx)
            .update(cx, |c, _| c.take_pending_open_info())
            .filter(|p| p == &jid)
        {
            self.contact_info_jid = Some(pending_info.clone());
            self.contact_info_seq = self.contact_info_seq.wrapping_add(1);
            self.channel_info_sub = channel_info::ChannelInfoSubPage::Main;
            self.channel_modal = None;
            log::info!("[channels] auto-opened Channel info panel jid={pending_info}");
        }

        let (own_jid, own_lid, media_cache) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
                store.client_arc().map(|c| c.media_cache()),
            )
        };

        let writable = stores::chats(cx).read(cx).can_post(&jid);
        let is_channel = chat.jid.ends_with("@newsletter");
        let is_channel_admin = is_channel
            && chat
                .channel_info
                .as_ref()
                .is_some_and(|c| matches!(c.role, ChannelRole::Owner | ChannelRole::Admin));
        let is_channel_following = is_channel_admin
            || (is_channel && chat.channel_info.as_ref().is_some_and(|c| c.following));
        let is_channel_muted = is_channel
            && crate::utils::mute_active(chat.muted_until, oxidezap_core::time::now_utc());

        let (display_name, is_self, subtitle) = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            let name = store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
            let is_self = !is_channel
                && stores::ChatsStore::is_self_chat(&chat, own_jid.as_deref(), own_lid.as_deref());
            let sub = if is_channel {
                let followers = chat.channel_info.as_ref().map_or(0, |c| c.subscriber_count);
                Some(channel_info::format_followers_compact(followers))
            } else if is_self {
                Some(crate::tr!(MessageYourself).to_string())
            } else if let Some(kind) = store.presence_for(&jid) {
                Some(format!("{}…", kind.verb()))
            } else if stores::chats::is_bot_jid(&jid) {
                None
            } else if chat.is_group {
                match &chat.group_hierarchy {
                    Some(oxidezap_core::GroupHierarchy::Subgroup {
                        kind: oxidezap_core::SubgroupKind::Announcement,
                        ..
                    }) => Some(crate::tr!(Announcements).to_string()),
                    Some(oxidezap_core::GroupHierarchy::Subgroup { parent_jid, .. }) => store
                        .chat_by_jid(parent_jid)
                        .map(|p| store.display_name_for(&p, own_jid.as_deref(), own_lid.as_deref()))
                        .or_else(|| {
                            store.member_summary_for(&jid, own_jid.as_deref(), own_lid.as_deref())
                        })
                        .or_else(|| Some(crate::tr!(ClickHereForGroupInfo).to_string())),
                    _ => store
                        .member_summary_for(&jid, own_jid.as_deref(), own_lid.as_deref())
                        .or_else(|| Some(crate::tr!(ClickHereForGroupInfo).to_string())),
                }
            } else {
                let mut candidates: Vec<String> = Vec::new();
                match store.availability_for(&jid) {
                    Some(Availability::Online) => {
                        candidates.push(crate::tr!(Online).to_string());
                    }
                    Some(Availability::LastSeen(ts)) => {
                        candidates.push(format_last_seen(*ts));
                    }
                    _ => {}
                }
                if store.is_business_chat(&jid) {
                    candidates.push(crate::tr!(BusinessAccount).to_string());
                }
                candidates.push(crate::tr!(ClickHereForContactInfo).to_string());
                let idx = (self.subtitle_tick as usize) % candidates.len();
                candidates.into_iter().nth(idx)
            };
            (name, is_self, sub)
        };

        let (messages, has_older, is_loading, reply_target) = {
            let tl = stores::timeline(cx);
            let store = tl.read(cx);
            (
                store.messages_for(&jid),
                store.has_older(&jid),
                store.is_loading(&jid),
                store.reply_target_for(&jid),
            )
        };

        let viewport = window.viewport_size();
        // Pane math against the visible rectangle (safe-area insets shrink
        // the content box); overlays below still anchor to the viewport.
        let visible_w = window.fully_visible_bounds().size.width;
        let layout = stores::LayoutMode::for_viewport(visible_w, metrics);
        let is_narrow = layout.shows_one_pane();
        let sidebar_width = stores::ui(cx)
            .read(cx)
            .effective_sidebar_width(visible_w, metrics);
        // On a phone there is no rail to subtract: the conversation is the
        // whole viewport, and bubbles size against that.
        let detail_w = match layout {
            stores::LayoutMode::Phone => f32::from(visible_w),
            stores::LayoutMode::SinglePane => (f32::from(visible_w)
                - f32::from(metrics.nav_rail_width()))
            .max(f32::from(metrics.sidebar_width_min())),
            stores::LayoutMode::Split => (f32::from(visible_w)
                - f32::from(metrics.nav_rail_width())
                - f32::from(sidebar_width))
            .max(f32::from(metrics.sidebar_width_min())),
        };
        // The floor never exceeds the pane: at large font on a narrow
        // phone gallery_col_chat alone would overflow the conversation.
        let bubble_floor = f32::from(metrics.gallery_col_chat()).min(detail_w);
        let bubble_max_w = Pixels::from((detail_w * 0.78).clamp(
            bubble_floor,
            f32::from(metrics.bubble_max_width_compact()).max(bubble_floor),
        ));

        let max_y_before = f32::from(self.scroll.max_offset().y).max(0.0);
        let current_y_before = (-f32::from(self.scroll.offset().y)).clamp(0.0, max_y_before);
        let dist_from_bottom = max_y_before - current_y_before;
        let show_scroll_bottom = max_y_before > f32::from(metrics.space_xxl())
            && dist_from_bottom > f32::from(metrics.chat_row_height());

        let account = stores::session(cx).read(cx).active_account();
        let chat_changed = self.last_chat_jid.as_deref() != Some(jid.as_str())
            || self.last_chat_account != account;
        let first = messages.iter().find(|m| !album::is_grouped(m));
        // The first bubble follows its day divider and, when present, the load button.
        let first_index = 1 + usize::from(has_older);
        let start_changed = self
            .history_start
            .as_ref()
            .zip(first)
            .is_some_and(|(start, row)| !start.matches(row) || start.child != first_index);
        let mut previous_start = None;
        if chat_changed || start_changed || first.is_none() || self.history_start.is_none() {
            let old = self.history_start.take();
            if !chat_changed && !self.pinned_to_bottom {
                previous_start = old;
            }
            self.history_start =
                first.map(|row| history_scroll::HistoryStart::new(row, first_index));
        }
        let tail_len = messages.last().map_or(0, |m| m.content.len());
        let grew = messages.len() > self.last_msg_count;
        let tail_grew =
            !chat_changed && messages.len() == self.last_msg_count && tail_len > self.last_tail_len;
        if chat_changed {
            self.resume_reading = true;
            self.resume_requested_from = None;
            self.viewport_read_task = None;
            self.viewport_read_retries = 0;
            self.gallery_reads.clear();
            self.sync_composer(cx);
            self.scroll = ScrollHandle::new();
            self.last_chat_jid = Some(jid.clone());
            self.last_chat_account = account;
            self.last_msg_count = messages.len();
            self.last_tail_len = tail_len;
            self.pinned_to_bottom = true;
            self.last_max_scroll_y = 0.0;
            self.active_pin_index = 0;
            self.pin_menu_anchor = None;
            self.channel_more_menu = None;
            self.channel_status_menu = None;
            self.chat_more_menu = None;
            self.chat_more_submenu = None;
            self.community_switcher_menu = None;
            self.channel_privacy_banner_dismissed = false;
            self.composer_input.update(cx, |i, cx| {
                i.set_placeholder(
                    if is_channel && is_channel_admin {
                        crate::tr!(TypeAnUpdate)
                    } else {
                        crate::tr!(TypeAMessage)
                    },
                    cx,
                );
            });
            self.reaction_popup = None;
            self.react_menu = None;
            self.msg_menu = None;
            self.bg_menu = None;
            self.switch_media_item(None, cx);
            self.stop_voice_playback();
            self.chat_enter_seq = self.chat_enter_seq.wrapping_add(1);
            self.info_msg_id = None;
            self.event_responses_id = None;
            self.business_dialog = None;
            self.poll_votes_msg_id = None;
            self.select_mode = false;
            self.selected_msg_ids.clear();
        } else if grew || tail_grew {
            self.last_msg_count = messages.len();
            self.last_tail_len = tail_len;
            if self.pinned_to_bottom {
                self.scroll.scroll_to_bottom();
            }
        } else if self.pinned_to_bottom && max_y_before > self.last_max_scroll_y + 1.0 {
            self.scroll.scroll_to_bottom();
            self.last_max_scroll_y = max_y_before;
        }

        let jump_target = if messages.is_empty() {
            None
        } else {
            stores::timeline(cx).update(cx, |tl, _| tl.take_pending_jump(&jid))
        };

        if self.composer_writable != writable {
            self.composer_writable = writable;
            let handle = gpui::Focusable::focus_handle(self.composer_input.read(cx), cx);
            if !writable {
                self.discard_voice_recording(cx);
                self.picker_open = false;
                self.attach_menu_open = false;
                if handle.is_focused(window) {
                    window.blur(cx);
                }
            // On a coarse pointer this focus would summon the software
            // keyboard over the conversation just opened; there, focus
            // waits for the tap on the composer.
            } else if !crate::platform::keyboard::coarse_pointer()
                && !self.search_open
                && self.contact_info_jid.is_none()
                && !self.has_popover()
                && self.media_viewer_msg_id.is_none()
                && !stores::ui(cx).read(cx).is_app_locked()
                && !stores::calls(cx).read(cx).calls.is_busy()
                && !stores::nav(cx).read(cx).is_media_modal_open()
                && stores::status(cx).read(cx).viewer().is_none()
                && stores::status(cx).read(cx).composer().is_none()
                && stores::status(cx).read(cx).privacy_picker_mode().is_none()
            {
                handle.focus(window, cx);
            }
        }

        let this = cx.entity();
        let pin_count = chat.pinned_messages.len();
        let active_pin_id = if pin_count > 0 {
            chat.pinned_messages
                .get(self.active_pin_index % pin_count)
                .map(|p| p.message_id.clone())
        } else {
            None
        };

        let header_cb = ChatHeaderCallbacks {
            on_back: Rc::new(|_, cx| {
                crate::hooks::select_chat(None, cx);
            }),
            on_open_info: {
                let e = this.clone();
                let jid_info = jid.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.open_contact_info(jid_info.clone(), cx));
                })
            },
            on_open_channel_settings: {
                let e = this.clone();
                let jid_info = jid.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.open_contact_info(jid_info.clone(), cx);
                        v.channel_info_sub = channel_info::ChannelInfoSubPage::Settings;
                        cx.notify();
                    });
                })
            },
            on_open_channel_link: {
                let e = this.clone();
                let jid_info = jid.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.open_contact_info(jid_info.clone(), cx);
                        v.channel_info_sub = channel_info::ChannelInfoSubPage::Link;
                        cx.notify();
                    });
                })
            },
            on_follow_channel: {
                let jid_f = jid.clone();
                Rc::new(move |_, cx| {
                    crate::hooks::join_channel(jid_f.clone(), cx);
                })
            },
            on_toggle_channel_mute: {
                let jid_m = jid.clone();
                Rc::new(move |_, cx| {
                    crate::hooks::set_channel_mute(jid_m.clone(), !is_channel_muted, cx);
                })
            },
            on_toggle_channel_more: {
                let e = this.clone();
                Rc::new(move |pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.channel_status_menu = None;
                        if v.channel_more_menu.is_some() {
                            v.channel_more_menu = None;
                        } else {
                            let seq = v.next_seq();
                            v.channel_more_menu = Some((pos, seq));
                        }
                        cx.notify();
                    });
                })
            },
            on_toggle_channel_status: {
                let e = this.clone();
                Rc::new(move |pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.channel_more_menu = None;
                        if v.channel_status_menu.is_some() {
                            v.channel_status_menu = None;
                        } else {
                            let seq = v.next_seq();
                            v.channel_status_menu = Some((pos, seq));
                        }
                        cx.notify();
                    });
                })
            },
            on_toggle_chat_more: {
                let e = this.clone();
                Rc::new(move |pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.community_switcher_menu = None;
                        if v.chat_more_menu.is_some() {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                        } else {
                            let seq = v.next_seq();
                            v.chat_more_menu = Some((pos, seq));
                            v.chat_more_submenu = None;
                        }
                        cx.notify();
                    });
                })
            },
            on_toggle_community_switcher: {
                let e = this.clone();
                Rc::new(move |pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.chat_more_menu = None;
                        v.chat_more_submenu = None;
                        if v.community_switcher_menu.is_some() {
                            v.community_switcher_menu = None;
                        } else {
                            let seq = v.next_seq();
                            v.community_switcher_menu = Some((pos, seq));
                        }
                        cx.notify();
                    });
                })
            },
            on_toggle_search: {
                let e = this.clone();
                Rc::new(move |window, cx| {
                    e.update(cx, |v, cx| {
                        v.search_open = !v.search_open;
                        if v.search_open {
                            v.contact_info_jid = None;
                            v.contact_edit_mode = false;
                            v.search_drawer_seq = v.search_drawer_seq.wrapping_add(1);
                            let fh = gpui::Focusable::focus_handle(v.search_input.read(cx), cx);
                            fh.focus(window, cx);
                        } else {
                            v.search_calendar_open = false;
                            v.search_filter_date = None;
                            v.search_query.clear();
                            v.search_input.update(cx, |i, cx| i.clear(cx));
                        }
                        cx.notify();
                    });
                })
            },
            on_cycle_pin: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    if pin_count > 1 {
                        e.update(cx, |v, cx| {
                            v.active_pin_index = (v.active_pin_index + 1) % pin_count;
                            cx.notify();
                        });
                    }
                })
            },
            on_toggle_pin_menu: {
                let e = this.clone();
                Rc::new(move |pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.react_menu = None;
                        v.msg_menu = None;
                        if v.pin_menu_anchor.is_some() {
                            v.pin_menu_anchor = None;
                        } else {
                            let seq = v.next_seq();
                            v.pin_menu_anchor = Some((pos, seq));
                        }
                        cx.notify();
                    });
                })
            },
            on_close_pin_menu: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.pin_menu_anchor = None;
                        cx.notify();
                    });
                })
            },
            on_unpin_active: {
                let e = this.clone();
                let jid_u = jid.clone();
                let pid = active_pin_id;
                Rc::new(move |_, cx| {
                    if let Some(ref mid) = pid {
                        crate::hooks::pin_message(jid_u.clone(), mid.clone(), false, None, cx);
                    }
                    e.update(cx, |v, cx| {
                        v.pin_menu_anchor = None;
                        cx.notify();
                    });
                })
            },
            on_go_to_pin: {
                let e = this.clone();
                let msgs_ref = messages.clone();
                Rc::new(move |target_id, _, cx| {
                    e.update(cx, |v, cx| {
                        v.pin_menu_anchor = None;
                        if let Some(idx) = msgs_ref.iter().position(|m| m.id == target_id) {
                            let max_y = f32::from(v.scroll.max_offset().y).max(0.0);
                            let ratio = if msgs_ref.len() > 1 {
                                (idx as f32) / ((msgs_ref.len() - 1) as f32)
                            } else {
                                0.0
                            };
                            v.scroll.set_offset(point(
                                v.scroll.offset().x,
                                Pixels::from(-ratio * max_y),
                            ));
                        }
                        cx.notify();
                    });
                })
            },
        };

        let display_name_for_search = display_name.clone();
        let header = render_chat_header(
            &chat,
            is_self,
            is_narrow,
            display_name,
            subtitle,
            self.search_open,
            self.search_input.clone(),
            self.active_pin_index,
            self.pin_menu_anchor,
            header_cb,
            window,
            cx,
        );

        let q = self.search_query.trim().to_lowercase();
        let today = oxidezap_core::time::now_utc().date_naive();
        let mut items: Vec<gpui::AnyElement> = Vec::new();
        let mut unread_items = Vec::new();
        let mut unread_start = None;
        let mut unread_album = false;
        let visible_tiles = album::VisibleAlbumReads::default();
        let mut jump_item = None;

        let mut last_date = None;
        let mut last_sender: Option<(String, bool)> = None;

        let bubble_cb = BubbleCallbacks {
            on_quick_react: {
                let e = this.clone();
                Rc::new(move |mid, pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.pin_menu_anchor = None;
                        v.msg_menu = None;
                        let seq = v.next_seq();
                        v.react_menu = Some((mid, pos, seq));
                        cx.notify();
                    });
                })
            },
            on_open_menu: {
                let e = this.clone();
                Rc::new(move |mid, pos, _, cx| {
                    e.update(cx, |v, cx| {
                        v.pin_menu_anchor = None;
                        v.react_menu = None;
                        let seq = v.next_seq();
                        v.msg_menu = Some((mid, pos, seq));
                        cx.notify();
                    });
                })
            },
            on_reaction_details: {
                let view = this.clone();
                Rc::new(move |mid, pos, _, cx| {
                    view.update(cx, |v, cx| {
                        v.dismiss_popovers(cx);
                        v.reaction_popup = Some(reactions::ReactionPopup::Details(mid, pos));
                        cx.notify();
                    });
                })
            },
            on_toggle_select: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| {
                        if !v.selected_msg_ids.remove(&mid) {
                            v.selected_msg_ids.insert(mid);
                        }
                        cx.notify();
                    });
                })
            },
            on_document: {
                let view = this.clone();
                let target = jid.clone();
                Rc::new(move |msg, action, cx| {
                    view.update(cx, |v, cx| v.document_action(&target, msg, action, cx));
                })
            },
            on_download_media: Rc::new(move |mid, dl, _, cx| {
                crate::hooks::enqueue_media_priority(mid, dl, cx);
            }),
            on_open_media: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| v.open_media_viewer(mid, cx));
                })
            },
            on_voice_toggle: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| v.toggle_voice_message(mid, cx));
                })
            },
            on_voice_cycle_speed: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| v.cycle_voice_speed(mid, cx));
                })
            },
            on_voice_seek: {
                let e = this.clone();
                Rc::new(move |mid, frac, _, cx| {
                    e.update(cx, |v, cx| v.seek_voice_message(mid, frac, cx));
                })
            },
            on_open_channel: Rc::new(|source, _, cx| forwarded_channel::open(source, cx)),
            on_open_contact: Rc::new(|phone, _, cx| {
                if !phone.trim().is_empty() {
                    crate::hooks::check_and_open_phone(phone, cx);
                }
            }),
            on_open_contact_info: {
                let e = this.clone();
                Rc::new(move |sender_jid, _, cx| {
                    e.update(cx, |v, cx| v.open_contact_info(sender_jid, cx));
                })
            },
            on_copy_phone: {
                let e = this.clone();
                Rc::new(move |phone, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(phone));
                    e.update(cx, |v, cx| {
                        v.show_copied_toast(crate::tr!(PhoneCopied).to_string(), cx);
                    });
                })
            },
            on_save_contact: Rc::new(|_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.push_sub_page(ChatListSubPage::NewContact, cx);
                });
            }),
            on_vote_poll: {
                let jid_v = jid.clone();
                Rc::new(move |poll_id, selected, _, cx| {
                    crate::hooks::vote_poll(jid_v.clone(), poll_id, selected, cx);
                })
            },
            on_event: {
                let e = this.clone();
                let chat = jid.clone();
                Rc::new(move |mid, response, cx| {
                    e.update(cx, |v, cx| {
                        if let Some(answer) = response {
                            v.send_rsvp(chat.clone(), mid, answer, cx);
                        } else {
                            v.event_responses_id = Some(mid);
                            cx.notify();
                        }
                    });
                })
            },
            on_business: {
                let e = this.clone();
                let jid = jid.clone();
                Rc::new(move |mid, action, cx| {
                    e.update(cx, |v, cx| v.interact(jid.clone(), mid, action, cx));
                })
            },
            on_view_poll_votes: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| {
                        v.poll_votes_msg_id = Some(mid);
                        cx.notify();
                    });
                })
            },
            on_view_sticker_pack: {
                let e = this.clone();
                Rc::new(move |mid, _, cx| {
                    e.update(cx, |v, cx| {
                        v.open_pack(mid, cx);
                    });
                })
            },
        };

        // Group child media items under their parent album header message.
        let mut album_children: HashMap<&str, Vec<&oxidezap_core::ChatMessage>> = HashMap::new();
        for msg in &messages {
            if album::gallery_item(msg)
                && let Some(id) = album::parent(msg)
            {
                album_children.entry(id).or_default().push(msg);
            }
        }
        let mut auto_downloads: Vec<(String, oxidezap_core::DownloadableMedia)> = Vec::new();
        let mut poster_candidates = Vec::new();
        let self_avatar_src = {
            let s = stores::session(cx);
            let store = s.read(cx);
            store
                .account_avatar_source()
                .or_else(|| crate::hooks::resolve_avatar_image(store.account_avatar_key(), cx))
        };

        let t_loop_start = wacore::time::Instant::now();
        let hdr_ms = t_loop_start
            .saturating_duration_since(t_render_start)
            .as_secs_f64()
            * 1000.0;
        {
            let c_store = stores::chats(cx);
            let tl_store = stores::timeline(cx);
            let store = c_store.read(cx);
            let tl = tl_store.read(cx);
            let peer_memo = (!chat.is_group).then(|| {
                let (label, phone) = store.sender_display_name(
                    &jid,
                    Some(&chat.name),
                    false,
                    own_jid.as_deref(),
                    own_lid.as_deref(),
                );
                let av = crate::hooks::resolve_avatar_image(
                    store.avatar_key_for_sender(&jid).as_deref(),
                    cx,
                );
                (label, phone, av)
            });
            let mut sender_memo: HashMap<String, (String, Option<String>, Option<ImageSource>)> =
                HashMap::new();
            let auto_dl_start = messages
                .len()
                .saturating_sub(stores::timeline::AUTO_DOWNLOAD_WINDOW);
            for (msg_idx, msg) in messages.iter().enumerate() {
                let album_child = album::is_grouped(msg);
                let last_viewed = tl.last_viewed_video() == Some(msg.id.as_str());
                if album_child && !last_viewed {
                    continue;
                }
                let recent = msg.view_once.is_none() && msg_idx >= auto_dl_start;
                let video = msg
                    .media
                    .as_ref()
                    .filter(|_| msg.view_once.is_none())
                    .filter(|m| m.media_type == MediaType::Video);
                let video_image = video.and_then(|media| {
                    let poster = tl.video_poster_for(&msg.id);
                    let has_poster = poster.is_some();
                    let image = poster.or_else(|| {
                        tl.video_preview(msg, |key| media_cache.as_ref()?.image_source(key))
                    });
                    if last_viewed || (recent && !album_child) {
                        if has_poster || tl.video_poster_pending(&msg.id) {
                            poster_candidates.push((msg.as_ref(), None));
                        } else if image.is_none() && tl.needs_video_poster(&msg.id) {
                            let bytes = tl.video_sources(&msg.id, media).next();
                            if bytes.is_some()
                                || (media.cache_key.is_some() && media_cache.is_some())
                            {
                                poster_candidates
                                    .push((msg.as_ref(), Some((&media.cache_key, bytes))));
                            }
                        }
                    }
                    image
                });
                if album_child {
                    continue;
                }
                // Never filter out timeline messages when SearchMessages drawer is open;
                // search results live in the dedicated right-hand drawer.
                let date = msg.timestamp.date_naive();
                if last_date != Some(date) {
                    last_date = Some(date);
                    last_sender = None;
                    items.push(render_date_divider(date, today, cx));
                }
                if previous_start.as_ref().is_some_and(|old| old.matches(msg))
                    && let Some(old) = previous_start.take()
                {
                    history_scroll::preserve_position(
                        &self.scroll,
                        old.child,
                        items.len() + usize::from(has_older),
                        window,
                    );
                }
                let index = items.len() + usize::from(has_older);
                if jump_target.as_deref() == Some(&msg.id) {
                    jump_item = Some(index);
                }
                if msg.is_unread_incoming() {
                    unread_start.get_or_insert(index);
                    unread_items.push((index, msg.clone()));
                }
                if let Some(notice) = &msg.system {
                    last_sender = None;
                    items.push(render_system_notice(notice, cx));
                    continue;
                }
                let sender_key = (msg.sender.clone(), msg.is_from_me);
                let is_first_in_run = last_sender.as_ref() != Some(&sender_key);
                last_sender = Some(sender_key);

                let (sender_label, sender_phone, sender_avatar) = if msg.is_from_me {
                    ("You".to_string(), None, None)
                } else if let Some(ref peer) = peer_memo {
                    peer.clone()
                } else if let Some(cached) = sender_memo.get(&msg.sender) {
                    cached.clone()
                } else {
                    let (label, phone) = store.sender_display_name(
                        &msg.sender,
                        msg.sender_name.as_deref(),
                        false,
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                    );
                    let av = crate::hooks::resolve_avatar_image(
                        store.avatar_key_for_sender(&msg.sender).as_deref(),
                        cx,
                    );
                    let entry = (label, phone, av);
                    sender_memo.insert(msg.sender.clone(), entry.clone());
                    entry
                };

                let downloaded_bytes = tl.downloaded_media_for(&msg.id);
                if downloaded_bytes.is_none()
                    && !msg.revoked
                    && msg.view_once.is_none()
                    && let Some(thumbnail) =
                        msg.sticker_pack.as_ref().and_then(|p| p.thumbnail.as_ref())
                {
                    auto_downloads.push((msg.id.clone(), thumbnail.clone()));
                }
                let media_image: Option<ImageSource> = if msg.view_once.is_some()
                    || msg
                        .media
                        .as_ref()
                        .is_some_and(|m| m.media_type == MediaType::Document)
                {
                    None
                } else if video.is_some() {
                    video_image
                } else {
                    downloaded_bytes
                        .as_deref()
                        .and_then(|bytes| crate::utils::decode_photo_buffer(bytes))
                        .or_else(|| {
                            let media = msg.media.as_ref()?;
                            (!media.data.is_empty())
                                .then_some(media.data.as_slice())
                                .and_then(crate::utils::decode_photo_buffer)
                        })
                        .or_else(|| {
                            let media = msg.media.as_ref()?;
                            let cache = media_cache.as_ref()?;
                            media
                                .cache_key
                                .as_deref()
                                .and_then(|k| cache.image_source(k))
                        })
                        .or_else(|| {
                            let media = msg.media.as_ref()?;
                            let cache = media_cache.as_ref()?;
                            media
                                .preview_cache_key
                                .as_deref()
                                .and_then(|k| cache.image_source(k))
                        })
                };
                if recent
                    && let Some(media) = msg.media.as_ref()
                    && downloaded_bytes.is_none()
                {
                    let dl = match media.media_type {
                        MediaType::Image => (media_image.is_none() || media.data_is_preview)
                            .then(|| {
                                media
                                    .downloadable
                                    .clone()
                                    .or_else(|| media.preview_downloadable.clone())
                            })
                            .flatten(),
                        MediaType::Sticker => (media.data_is_preview
                            || (media.data.is_empty() && media_image.is_none()))
                        .then(|| {
                            media
                                .downloadable
                                .clone()
                                .or_else(|| media.preview_downloadable.clone())
                        })
                        .flatten(),
                        MediaType::Video if media_image.is_none() => {
                            media.preview_downloadable.clone()
                        }
                        _ => None,
                    };
                    if let Some(dl) = dl {
                        auto_downloads.push((msg.id.clone(), dl));
                    }
                }

                let mut album = album::preview(
                    msg,
                    album_children
                        .get(msg.id.as_str())
                        .map_or(&[], Vec::as_slice),
                    tl,
                    media_cache.as_deref(),
                    recent,
                    &mut auto_downloads,
                );

                if album
                    .as_mut()
                    .is_some_and(|album| album.watch_unread(&visible_tiles))
                {
                    unread_start.get_or_insert(index);
                    unread_album = true;
                }

                let poll_voter_avatars: Vec<Vec<ImageSource>> = msg
                    .poll
                    .as_ref()
                    .map(|poll| {
                        poll.options
                            .iter()
                            .enumerate()
                            .map(|(idx, _)| {
                                poll.option_votes
                                    .get(idx)
                                    .map(|ov| {
                                        ov.voters
                                            .iter()
                                            .filter_map(|voter| {
                                                crate::hooks::resolve_avatar_image(
                                                    store.avatar_key_for_sender(voter).as_deref(),
                                                    cx,
                                                )
                                            })
                                            .take(3)
                                            .collect()
                                    })
                                    .unwrap_or_default()
                            })
                            .collect()
                    })
                    .unwrap_or_default();

                let quote_speaker = msg.quoted.as_ref().map(|q| {
                    let (name, _) = store.sender_display_name(
                        &q.sender,
                        (!q.sender_name.trim().is_empty()).then_some(q.sender_name.as_str()),
                        false,
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                    );
                    name
                });

                let is_sel = self.selected_msg_ids.contains(&msg.id);
                let is_downloading_media = tl.is_downloading_media(&msg.id);
                let has_full_media = tl.downloaded_media_for(&msg.id).is_some()
                    || msg
                        .media
                        .as_ref()
                        .and_then(|m| m.cache_key.as_deref())
                        .is_some();
                let is_voice_msg = msg
                    .media
                    .as_ref()
                    .is_some_and(|m| m.media_type == MediaType::Audio);
                let voice_state = is_voice_msg.then(|| {
                    let is_active = self.voice_msg_id.as_deref() == Some(msg.id.as_str());
                    let is_downloading =
                        self.voice_downloading_id.as_deref() == Some(msg.id.as_str());
                    let is_playing = is_active && self.audio_player.is_playing();
                    VoicePlaybackState {
                        is_playing,
                        is_active,
                        is_downloading,
                        progress: if is_active {
                            self.audio_player.progress()
                        } else {
                            0.0
                        },
                        elapsed_secs: if is_active {
                            self.audio_player.elapsed_secs() as u32
                        } else {
                            0
                        },
                        speed: self.voice_speed,
                    }
                });
                let voice_avatar = is_voice_msg
                    .then(|| {
                        if msg.is_from_me {
                            self_avatar_src.clone()
                        } else {
                            sender_avatar.clone()
                        }
                    })
                    .flatten();

                items.push(render_message_bubble(
                    BubbleProps {
                        message: msg.clone(),
                        is_group: chat.is_group,
                        is_channel: chat.jid.ends_with("@newsletter"),
                        is_first_in_run,
                        sender_label,
                        sender_phone,
                        sender_avatar,
                        media_image,
                        is_downloading_media,
                        has_full_media,
                        sticker_sound: self.sticker_sound(msg, &this, cx),
                        voice_state,
                        voice_avatar,
                        quote_speaker,
                        select_mode: self.select_mode,
                        selected: is_sel,
                        bubble_max_w,
                        album,
                        poll_voter_avatars,
                    },
                    BubbleCallbacks {
                        on_quick_react: bubble_cb.on_quick_react.clone(),
                        on_open_menu: bubble_cb.on_open_menu.clone(),
                        on_reaction_details: bubble_cb.on_reaction_details.clone(),
                        on_toggle_select: bubble_cb.on_toggle_select.clone(),
                        on_document: bubble_cb.on_document.clone(),
                        on_download_media: bubble_cb.on_download_media.clone(),
                        on_open_media: bubble_cb.on_open_media.clone(),
                        on_voice_toggle: bubble_cb.on_voice_toggle.clone(),
                        on_voice_cycle_speed: bubble_cb.on_voice_cycle_speed.clone(),
                        on_voice_seek: bubble_cb.on_voice_seek.clone(),
                        on_open_channel: bubble_cb.on_open_channel.clone(),
                        on_open_contact: bubble_cb.on_open_contact.clone(),
                        on_open_contact_info: bubble_cb.on_open_contact_info.clone(),
                        on_copy_phone: bubble_cb.on_copy_phone.clone(),
                        on_save_contact: bubble_cb.on_save_contact.clone(),
                        on_vote_poll: bubble_cb.on_vote_poll.clone(),
                        on_event: bubble_cb.on_event.clone(),
                        on_business: bubble_cb.on_business.clone(),
                        on_view_poll_votes: bubble_cb.on_view_poll_votes.clone(),
                        on_view_sticker_pack: bubble_cb.on_view_sticker_pack.clone(),
                    },
                    cx,
                ));
            }
        }
        let t_overlays_start = wacore::time::Instant::now();
        let loop_ms = t_overlays_start
            .saturating_duration_since(t_loop_start)
            .as_secs_f64()
            * 1000.0;
        let older_unread = has_older
            && chat.unread_count as usize
                > messages.iter().filter(|m| m.is_unread_incoming()).count();
        if let Some(index) = jump_item {
            self.resume_reading = false;
            self.pinned_to_bottom = false;
            self.scroll.scroll_to_item(index);
        } else if self.resume_reading && !messages.is_empty() && !is_loading {
            let next = stores::timeline(cx).read(cx).older_cursor(&jid).cloned();
            if older_unread
                && stores::session(cx).read(cx).client_arc().is_some()
                && let Some(next) = next
                && self.resume_requested_from.as_ref() != Some(&next)
            {
                // The cursor can advance through a page consisting entirely
                // of album children. A refused page leaves it unchanged.
                self.resume_requested_from = Some(next);
                let jid = jid.clone();
                window.on_next_frame(move |_, cx| {
                    if stores::chats(cx).read(cx).selected_jid() == Some(&jid) {
                        crate::hooks::load_older_messages(jid, cx);
                    }
                });
            } else {
                self.resume_reading = false;
                if let Some(index) = unread_start {
                    self.pinned_to_bottom = false;
                    self.scroll.scroll_to_top_of_item(index);
                } else {
                    self.scroll.scroll_to_bottom();
                }
            }
        }
        if (!self.resume_reading || (!is_loading && messages.is_empty()))
            && (!unread_items.is_empty()
                || unread_album
                || chat.manually_unread
                || !self.gallery_reads.is_empty())
            && self.viewport_read_task.is_none()
            && crate::hooks::attention::timeline_visible(&jid, cx)
            && !(is_narrow && (self.contact_info_jid.is_some() || self.search_open))
        {
            let target = this.downgrade();
            let jid = jid.clone();
            window.on_next_frame(move |_, cx| {
                let _ = target.update(cx, |view, cx| {
                    if stores::session(cx).read(cx).active_account() == account {
                        view.read_viewport(jid, unread_items, visible_tiles, cx);
                    }
                });
            });
        }
        let msg_rendered_count = items.len();
        for (mid, dl) in auto_downloads {
            crate::hooks::ensure_message_media_downloaded(mid, dl, cx);
        }
        // Use the same priorities for admission and eviction. Only inspect
        // fallback images when a missing poster would exceed the budget.
        if poster_candidates.len() > stores::timeline::MAX_VIDEO_POSTERS
            && poster_candidates.iter().any(|(_, job)| job.is_some())
        {
            let tl = stores::timeline(cx);
            let tl = tl.read(cx);
            poster_candidates.sort_by_cached_key(|(row, _)| tl.poster_priority(row));
        }
        for (row, (key, bytes)) in poster_candidates
            .into_iter()
            .rev()
            .take(stores::timeline::MAX_VIDEO_POSTERS)
            .filter_map(|(row, job)| job.map(|job| (row, job)))
        {
            crate::hooks::ensure_video_poster(&jid, row.id.clone(), key.clone(), bytes, cx);
        }

        let theme = cx.theme();
        let slide_px = f32::from(metrics.motion_page_offset());

        let reaction_popup = self.reaction_overlay(&messages, &jid, window, cx);
        let react_overlay = self.react_menu.clone().map(|(mid, anchor, seq)| {
            let e_close = this.clone();
            let e_pick = this.clone();
            let jid_p = jid.clone();

            div()
                .child(
                    deferred(
                        anchored()
                            .position(point(Pixels::ZERO, Pixels::ZERO))
                            .child(
                                div()
                                    .id("react-menu-backdrop")
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        e_close.update(cx, |v, cx| {
                                            v.react_menu = None;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .with_priority(20),
                )
                .child(
                    deferred(
                        anchored()
                            .position(anchor)
                            .snap_to_window_with_margin(metrics.space_md())
                            .child(
                                div()
                                    .id("react-menu-panel")
                                    .px(metrics.space_xs())
                                    .py(metrics.space_xxs())
                                    .rounded_full()
                                    .bg(theme.elevated)
                                    .border_1()
                                    .border_color(theme.border)
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .flex()
                                    .items_center()
                                    .children(QUICK_REACTIONS.into_iter().map(|emoji| {
                                        let m = mid.clone();
                                        let j = jid_p.clone();
                                        let ep = e_pick.clone();
                                        div()
                                            .id(SharedString::from(format!("qr-{emoji}")))
                                            .size(metrics.avatar_inline())
                                            .rounded_full()
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(move |_, _, cx| {
                                                crate::hooks::send_reaction(
                                                    j.clone(),
                                                    m.clone(),
                                                    emoji.to_string(),
                                                    cx,
                                                );
                                                ep.update(cx, |v, cx| {
                                                    v.react_menu = None;
                                                    cx.notify();
                                                });
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(crate::emoji::render_inline_text(
                                                emoji.to_string(),
                                                metrics.text_body(),
                                            ))
                                    }))
                                    .child(reactions::picker_trigger(this.clone(), mid, anchor))
                                    .with_animation(
                                        SharedString::from(format!("qr-open-{seq}")),
                                        Animation::new(Duration::from_millis(FAST_MS))
                                            .with_easing(ease_out_cubic),
                                        move |el, delta| {
                                            let dy = (1.0 - delta) * -slide_px;
                                            el.relative().top(Pixels::from(dy)).opacity(delta)
                                        },
                                    ),
                            ),
                    )
                    .with_priority(22),
                )
        });

        let msg_overlay = self.msg_menu.clone().and_then(|(mid, anchor, seq)| {
            let msg = messages.iter().find(|m| m.id == mid)?.clone();
            let from_me = msg.is_from_me;
            // A pending scheduled message has not been sent: nothing that
            // acts on a sent message — reply, react, pin, star, forward,
            // select, delete — applies to it. Cancelling it, with the
            // envelope's reveal key, is the one action it has.
            let pending_scheduled = msg.scheduled.is_some();
            let reveal_key_id = msg.scheduled.as_ref().and_then(|s| s.reveal_key_id.clone());
            let is_group = chat.is_group;
            let is_pinned = chat.pinned_messages.iter().any(|p| p.message_id == mid);
            let is_starred = msg.starred;
            let (sender_label, _) = stores::chats(cx).read(cx).sender_display_name(
                &msg.sender,
                msg.sender_name.as_deref(),
                from_me,
                own_jid.as_deref(),
                own_lid.as_deref(),
            );

            let e_close = this.clone();
            let e_info = this.clone();
            let e_reply = this.clone();
            let e_priv = this.clone();
            let e_msg_sender = this.clone();
            let e_copy = this.clone();
            let e_pin = this.clone();
            let e_star = this.clone();
            let e_select = this.clone();
            let e_del = this.clone();
            let e_cancel_sched = this.clone();
            let e_react = this.clone();

            let jid_r = jid.clone();
            let jid_p = jid.clone();
            let jid_s = jid.clone();
            let jid_d = jid.clone();
            let jid_cancel_sched = jid.clone();
            let jid_rx = jid.clone();
            let jid_priv_origin = jid.clone();
            let sender_priv = msg.sender.clone();
            let sender_dm = msg.sender.clone();

            let copy_content = if msg.view_once.is_none() {
                msg.content.clone()
            } else {
                String::new()
            };
            let q_preview = msg.public_content();
            let q_kind = msg
                .media
                .as_ref()
                .filter(|_| msg.view_once.is_none())
                .and_then(|m| QuotedKind::of(&m.media_type));
            let q_sender = msg.sender.clone();
            let q_sender_name = sender_label.clone();
            let q_mid = msg.id.clone();

            let qp_preview = q_preview.clone();
            let qp_kind = q_kind;
            let qp_sender = msg.sender.clone();
            let qp_sender_name = sender_label.clone();
            let qp_mid = msg.id.clone();

            let mid_info = mid.clone();
            let mid_pin = mid.clone();
            let mid_star = mid.clone();
            let mid_sel = mid.clone();
            let mid_del = mid.clone();
            let mid_cancel_sched = mid.clone();

            let reaction_bar = (!pending_scheduled).then(|| {
                div()
                    .px(metrics.space_xs())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .items_center()
                    .children(QUICK_REACTIONS.into_iter().map(|emoji| {
                        let m = mid.clone();
                        let j = jid_rx.clone();
                        let ep = e_react.clone();
                        div()
                            .id(SharedString::from(format!("ctx-qr-{emoji}")))
                            .size(metrics.avatar_inline())
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_click(move |_, _, cx| {
                                crate::hooks::send_reaction(
                                    j.clone(),
                                    m.clone(),
                                    emoji.to_string(),
                                    cx,
                                );
                                ep.update(cx, |v, cx| {
                                    v.msg_menu = None;
                                    cx.notify();
                                });
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(crate::emoji::render_inline_text(
                                emoji.to_string(),
                                metrics.text_body(),
                            ))
                    }))
                    .child(reactions::picker_trigger(this.clone(), mid.clone(), anchor))
            });

            let menu_card = div()
                .id("msg-menu-panel")
                .min_w(metrics.gallery_col_date())
                .p(metrics.space_xs())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .when(from_me, |el| {
                    el.child(menu_row(
                        "mm-info",
                        IconName::Info,
                        crate::tr!(MessageInfo),
                        false,
                        cx,
                        move |_, cx| {
                            e_info.update(cx, |v, cx| {
                                v.msg_menu = None;
                                v.info_msg_id = Some(mid_info.clone());
                                cx.notify();
                            });
                        },
                    ))
                })
                .when(writable && !pending_scheduled, |el| {
                    el.child(menu_row(
                        "mm-reply",
                        IconName::Reply,
                        crate::tr!(Reply),
                        false,
                        cx,
                        move |window, cx| {
                            let quoted = QuotedMessage {
                                remote_jid: None,
                                message_id: q_mid.clone(),
                                sender: q_sender.clone(),
                                sender_name: q_sender_name.clone(),
                                preview: q_preview.clone(),
                                kind: q_kind,
                                thumbnail: None,
                                duration_secs: None,
                                is_animated: false,
                            };
                            stores::timeline(cx).update(cx, |t, cx| {
                                t.set_reply_target(&jid_r, quoted, cx);
                            });
                            e_reply.update(cx, |v, cx| {
                                v.msg_menu = None;
                                let fh =
                                    gpui::Focusable::focus_handle(v.composer_input.read(cx), cx);
                                fh.focus(window, cx);
                                cx.notify();
                            });
                        },
                    ))
                })
                .when(!from_me && is_group && !pending_scheduled, |el| {
                    let msg_target_label =
                        format!("{} {}", crate::tr!(MessageSenderPrefix), sender_label);
                    el.child(menu_row(
                        "mm-reply-priv",
                        IconName::User,
                        crate::tr!(ReplyPrivately),
                        false,
                        cx,
                        move |window, cx| {
                            let quoted = QuotedMessage {
                                remote_jid: Some(jid_priv_origin.clone()),
                                message_id: qp_mid.clone(),
                                sender: qp_sender.clone(),
                                sender_name: qp_sender_name.clone(),
                                preview: qp_preview.clone(),
                                kind: qp_kind,
                                thumbnail: None,
                                duration_secs: None,
                                is_animated: false,
                            };
                            crate::hooks::select_chat(Some(sender_priv.clone()), cx);
                            stores::timeline(cx).update(cx, |t, cx| {
                                t.set_reply_target(&sender_priv, quoted, cx);
                            });
                            e_priv.update(cx, |v, cx| {
                                v.msg_menu = None;
                                let fh =
                                    gpui::Focusable::focus_handle(v.composer_input.read(cx), cx);
                                fh.focus(window, cx);
                                cx.notify();
                            });
                        },
                    ))
                    .child(menu_row(
                        "mm-dm-sender",
                        IconName::MessageSquare,
                        msg_target_label,
                        false,
                        cx,
                        move |_, cx| {
                            crate::hooks::select_chat(Some(sender_dm.clone()), cx);
                            e_msg_sender.update(cx, |v, cx| {
                                v.msg_menu = None;
                                cx.notify();
                            });
                        },
                    ))
                })
                .when(!copy_content.is_empty(), |el| {
                    el.child(menu_row(
                        "mm-copy",
                        IconName::Copy,
                        crate::tr!(CopyText),
                        false,
                        cx,
                        move |_, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_content.clone()));
                            e_copy.update(cx, |v, cx| {
                                v.msg_menu = None;
                                cx.notify();
                            });
                        },
                    ))
                })
                .when(!pending_scheduled, |el| {
                    el.child(menu_row(
                        "mm-forward",
                        IconName::Forward,
                        crate::tr!(Forward),
                        false,
                        cx,
                        |_, _| {},
                    ))
                    .child(menu_row(
                        "mm-pin",
                        IconName::Pin,
                        if is_pinned {
                            crate::tr!(Unpin)
                        } else {
                            crate::tr!(PinMessage)
                        },
                        false,
                        cx,
                        move |_, cx| {
                            crate::hooks::pin_message(
                                jid_p.clone(),
                                mid_pin.clone(),
                                !is_pinned,
                                Some(604_800),
                                cx,
                            );
                            e_pin.update(cx, |v, cx| {
                                v.msg_menu = None;
                                cx.notify();
                            });
                        },
                    ))
                    .child(menu_row(
                        "mm-star",
                        IconName::Star,
                        if is_starred {
                            crate::tr!(UnstarMessage)
                        } else {
                            crate::tr!(StarMessage)
                        },
                        false,
                        cx,
                        move |_, cx| {
                            crate::hooks::star_message(
                                jid_s.clone(),
                                mid_star.clone(),
                                !is_starred,
                                cx,
                            );
                            e_star.update(cx, |v, cx| {
                                v.msg_menu = None;
                                cx.notify();
                            });
                        },
                    ))
                    .child(div().py(metrics.space_xxs()).child(Divider::new()))
                    .child(menu_row(
                        "mm-select",
                        IconName::CheckSquare,
                        crate::tr!(SelectMessages),
                        false,
                        cx,
                        move |_, cx| {
                            e_select.update(cx, |v, cx| {
                                v.msg_menu = None;
                                v.select_mode = true;
                                v.selected_msg_ids.insert(mid_sel.clone());
                                cx.notify();
                            });
                        },
                    ))
                })
                .child(div().py(metrics.space_xxs()).child(Divider::new()))
                .when_some(
                    pending_scheduled.then_some(reveal_key_id).flatten(),
                    |el, reveal_key_id| {
                        el.child(menu_row(
                            "mm-cancel-scheduled",
                            IconName::Clock,
                            crate::tr!(CancelScheduledMessage),
                            true,
                            cx,
                            move |_, cx| {
                                e_cancel_sched.update(cx, |v, cx| {
                                    v.msg_menu = None;
                                    v.cancel_scheduled(
                                        jid_cancel_sched.clone(),
                                        mid_cancel_sched.clone(),
                                        reveal_key_id.clone(),
                                        cx,
                                    );
                                    cx.notify();
                                });
                            },
                        ))
                    },
                )
                .when(!pending_scheduled, |el| {
                    el.child(menu_row(
                        "mm-delete",
                        IconName::Trash,
                        crate::tr!(DeleteMessage),
                        true,
                        cx,
                        move |_, cx| {
                            crate::hooks::revoke_message(
                                jid_d.clone(),
                                mid_del.clone(),
                                from_me,
                                cx,
                            );
                            e_del.update(cx, |v, cx| {
                                v.msg_menu = None;
                                cx.notify();
                            });
                        },
                    ))
                });

            Some(
                div()
                    .child(
                        deferred(
                            anchored()
                                .position(point(Pixels::ZERO, Pixels::ZERO))
                                .child(
                                    div()
                                        .id("msg-menu-backdrop")
                                        .w(viewport.width)
                                        .h(viewport.height)
                                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                            e_close.update(cx, |v, cx| {
                                                v.msg_menu = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                        .with_priority(20),
                    )
                    .child(
                        deferred(
                            anchored()
                                .position(anchor)
                                .snap_to_window_with_margin(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .flex_col()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .when_some(reaction_bar, |el, bar| el.child(bar))
                                        .child(menu_card)
                                        .with_animation(
                                            SharedString::from(format!("mm-open-{seq}")),
                                            Animation::new(Duration::from_millis(FAST_MS))
                                                .with_easing(ease_out_cubic),
                                            move |el, delta| {
                                                let dy = (1.0 - delta) * -slide_px;
                                                el.relative().top(Pixels::from(dy)).opacity(delta)
                                            },
                                        ),
                                ),
                        )
                        .with_priority(22),
                    ),
            )
        });

        let info_overlay = self.info_msg_id.clone().and_then(|mid| {
            let msg = messages.iter().find(|m| m.id == mid)?;
            let status_label = match msg.status {
                MessageStatus::Pending => "Pending",
                MessageStatus::Sent => "Sent",
                MessageStatus::Delivered => "Delivered",
                MessageStatus::Read => "Read",
                MessageStatus::Played => "Played",
                MessageStatus::Failed => "Failed",
            };
            let ts = format_msg_time(msg.timestamp);
            let e_close = this.clone();
            let e_btn = this.clone();

            Some(
                deferred(
                    div()
                        .id("msg-info-backdrop")
                        .absolute()
                        .inset_0()
                        .size_full()
                        .bg(theme.scrim)
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_close.update(cx, |v, cx| {
                                v.info_msg_id = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .id("msg-info-panel")
                                .w(metrics.call_card_width())
                                .p(metrics.space_xl())
                                .rounded(metrics.radius_xl())
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_md())
                                .child(Heading::subtitle(crate::tr!(MessageInfo)))
                                .child(
                                    div()
                                        .p(metrics.space_md())
                                        .rounded(theme.radius_md)
                                        .bg(theme.surface)
                                        .border_1()
                                        .border_color(theme.border_subtle)
                                        .flex()
                                        .items_center()
                                        .justify_between()
                                        .child(
                                            Text::new(status_label)
                                                .scale(TextScale::Body)
                                                .semibold()
                                                .relevancy(Relevancy::Primary),
                                        )
                                        .child(
                                            Text::new(ts)
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        ),
                                )
                                .child(
                                    Button::new("msg-info-ok", crate::tr!(Ok))
                                        .primary()
                                        .full_width()
                                        .on_click(move |_, cx| {
                                            e_btn.update(cx, |v, cx| {
                                                v.info_msg_id = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
                .with_priority(28),
            )
        });

        let has_text = !self.composer_input.read(cx).value().trim().is_empty();
        let composer_cb = ComposerCallbacks {
            on_send: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        let input = v.composer_input.clone();
                        let val = input.read(cx).value().to_string();
                        v.submit_text(val, input, cx);
                    });
                })
            },
            on_schedule: {
                let e = this.clone();
                Rc::new(move |window, cx| {
                    e.update(cx, |v, cx| v.open_schedule_picker(window, cx));
                })
            },
            on_clear_reply: {
                let jid_c = jid.clone();
                Rc::new(move |_, cx| {
                    stores::timeline(cx).update(cx, |t, cx| t.clear_reply_target(&jid_c, cx));
                })
            },
            on_toggle_attach: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.attach_menu_open = !v.attach_menu_open;
                        if v.attach_menu_open {
                            v.picker_open = false;
                        }
                        cx.notify();
                    });
                })
            },
            on_attach_action: {
                let e = this.clone();
                let j = jid.clone();
                Rc::new(move |action, _, cx| {
                    e.update(cx, |v, cx| v.handle_attach_action(action, j.clone(), cx));
                })
            },
            on_toggle_picker: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.picker_open = !v.picker_open;
                        if v.picker_open {
                            v.attach_menu_open = false;
                            if v.picker_tab == PickerTab::Stickers {
                                sticker_pack_modal::select_tab(v.sticker_tab, cx);
                            }
                        } else {
                            stores::stickers(cx).update(cx, |s, cx| s.close_pack(cx));
                        }
                        cx.notify();
                    });
                })
            },
            on_start_record: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.start_voice_recording(false, cx));
                })
            },
            on_pause_record: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.pause_voice_recording(cx));
                })
            },
            on_resume_record: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.start_voice_recording(true, cx));
                })
            },
            on_discard_record: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.discard_voice_recording(cx));
                })
            },
            on_toggle_preview_play: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.toggle_voice_preview_play(cx));
                })
            },
            on_toggle_view_once: {
                let e = this.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| {
                        v.rec_view_once = !v.rec_view_once;
                        cx.notify();
                    });
                })
            },
            on_send_voice: {
                let e = this.clone();
                let j = jid.clone();
                Rc::new(move |_, cx| {
                    e.update(cx, |v, cx| v.send_recorded_voice(j.clone(), cx));
                })
            },
        };

        let select_bar = self.select_mode.then(|| {
            let e_exit = this.clone();
            let e_del_sel = this.clone();
            let jid_del_sel = jid.clone();
            let count = self.selected_msg_ids.len();
            div()
                .w_full()
                .px(metrics.space_lg())
                .py(metrics.space_sm())
                .bg(theme.elevated)
                .border_b_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            IconButton::new("msg-sel-exit", IconName::X)
                                .circular()
                                .on_click(move |_, cx| {
                                    e_exit.update(cx, |v, cx| {
                                        v.select_mode = false;
                                        v.selected_msg_ids.clear();
                                        cx.notify();
                                    });
                                }),
                        )
                        .child(
                            Text::new(format!("{count} selected"))
                                .scale(TextScale::Body)
                                .semibold()
                                .relevancy(Relevancy::Primary),
                        ),
                )
                .when(count > 0, |el| {
                    el.child(
                        Button::new("msg-sel-delete", crate::tr!(DeleteMessage))
                            .danger()
                            .on_click(move |_, cx| {
                                let ids: Vec<String> = e_del_sel.update(cx, |v, cx| {
                                    let out: Vec<String> = v.selected_msg_ids.drain().collect();
                                    v.select_mode = false;
                                    cx.notify();
                                    out
                                });
                                for id in ids {
                                    crate::hooks::revoke_message(
                                        jid_del_sel.clone(),
                                        id,
                                        false,
                                        cx,
                                    );
                                }
                            }),
                    )
                })
        });

        let bg_overlay = self.bg_menu.map(|(anchor, seq)| {
            let e_close = this.clone();
            let e_select = this.clone();
            let e_close_chat = this.clone();
            div()
                .child(
                    deferred(
                        anchored()
                            .position(point(Pixels::ZERO, Pixels::ZERO))
                            .child(
                                div()
                                    .id("chat-bg-menu-backdrop")
                                    .w(viewport.width)
                                    .h(viewport.height)
                                    .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                        e_close.update(cx, |v, cx| {
                                            v.bg_menu = None;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                    .with_priority(20),
                )
                .child(
                    deferred(
                        anchored()
                            .position(anchor)
                            .snap_to_window_with_margin(metrics.space_md())
                            .child(
                                div()
                                    .id("chat-bg-menu-panel")
                                    .debug_selector(|| "chat-bg-menu-panel".into())
                                    .min_w(metrics.gallery_col_date())
                                    .p(metrics.space_xs())
                                    .rounded(theme.radius_lg)
                                    .bg(theme.elevated)
                                    .border_1()
                                    .border_color(theme.border)
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation()
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .child(menu_row(
                                        "bg-select",
                                        IconName::CheckSquare,
                                        "Select messages",
                                        false,
                                        cx,
                                        move |_, cx| {
                                            e_select.update(cx, |v, cx| {
                                                v.bg_menu = None;
                                                v.select_mode = true;
                                                cx.notify();
                                            });
                                        },
                                    ))
                                    .child(menu_row(
                                        "bg-close-chat",
                                        IconName::MinusCircle,
                                        crate::tr!(CloseChat),
                                        false,
                                        cx,
                                        move |_, cx| {
                                            e_close_chat.update(cx, |v, cx| {
                                                v.bg_menu = None;
                                                cx.notify();
                                            });
                                            crate::hooks::select_chat(None, cx);
                                        },
                                    ))
                                    .with_animation(
                                        SharedString::from(format!("bg-open-{seq}")),
                                        Animation::new(Duration::from_millis(FAST_MS))
                                            .with_easing(ease_out_cubic),
                                        move |el, delta| {
                                            let dy = (1.0 - delta) * -slide_px;
                                            el.relative().top(Pixels::from(dy)).opacity(delta)
                                        },
                                    ),
                            ),
                    )
                    .with_priority(22),
                )
        });

        let event_overlay = self.event_responses_id.as_deref().and_then(|id| {
            let event = messages
                .iter()
                .find(|m| m.id == id && !m.revoked)?
                .event
                .as_ref()?;
            Some(event_card::attendees(
                event,
                this.clone(),
                own_jid.as_deref(),
                own_lid.as_deref(),
                cx,
            ))
        });
        let document_overlay = self
            .document
            .as_ref()
            .and_then(|dialog| dialog.render(&messages, this.clone(), cx));
        if document_overlay.is_none() {
            self.document = None;
        }
        let business_overlay = self.business_dialog.as_ref().and_then(|dialog| {
            let content = messages
                .iter()
                .find(|m| m.id == dialog.mid && !m.revoked && m.view_once.is_none())?
                .business
                .as_ref()?;
            dialog.render(content, &jid, self.business_pending.is_some(), cx)
        });
        if business_overlay.is_none() {
            self.business_dialog = None;
        }
        let poll_votes_overlay = self.poll_votes_msg_id.clone().and_then(|mid| {
            let msg = messages.iter().find(|m| m.id == mid)?;
            let poll = msg.poll.as_ref()?;
            let e_close = this.clone();
            let e_ok = this.clone();
            let c_store = stores::chats(cx);
            let store = c_store.read(cx);

            let option_blocks: Vec<gpui::AnyElement> = poll
                .options
                .iter()
                .enumerate()
                .filter(|(_, name)| !name.trim().is_empty())
                .map(|(idx, name)| {
                    let voters = poll
                        .option_votes
                        .get(idx)
                        .map(|ov| ov.voters.as_slice())
                        .unwrap_or(&[]);
                    let count = poll
                        .option_votes
                        .get(idx)
                        .map(|ov| ov.count)
                        .unwrap_or_else(|| u32::from(poll.my_votes.contains(&(idx as u32))));

                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .justify_between()
                                .child(
                                    Text::new(name.clone())
                                        .scale(TextScale::Body)
                                        .semibold()
                                        .relevancy(Relevancy::Primary),
                                )
                                .child(
                                    Text::new(count.to_string())
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Muted),
                                ),
                        )
                        .children(voters.iter().map(|vj| {
                            let (vname, _) = store.sender_display_name(
                                vj,
                                None,
                                false,
                                own_jid.as_deref(),
                                own_lid.as_deref(),
                            );
                            let av = crate::hooks::resolve_avatar_image(
                                store.avatar_key_for_sender(vj).as_deref(),
                                cx,
                            );
                            let avatar = if av.is_some() {
                                Avatar::user_placeholder().small().photo(av)
                            } else {
                                Avatar::from_name(&vname).small()
                            };
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .child(avatar)
                                .child(
                                    Text::new(vname)
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Secondary),
                                )
                        }))
                        .into_any_element()
                })
                .collect();

            Some(
                deferred(
                    div()
                        .id("poll-votes-backdrop")
                        .absolute()
                        .inset_0()
                        .size_full()
                        .bg(theme.scrim)
                        .occlude()
                        .flex()
                        .items_center()
                        .justify_center()
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_close.update(cx, |v, cx| {
                                v.poll_votes_msg_id = None;
                                cx.notify();
                            });
                        })
                        .child(
                            div()
                                .id("poll-votes-panel")
                                .w(metrics.call_card_width())
                                .p(metrics.space_xl())
                                .rounded(metrics.radius_xl())
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .occlude()
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_md())
                                .child(Heading::subtitle(crate::tr!(PollVotesTitle)))
                                .child(
                                    Text::new(poll.question.clone())
                                        .scale(TextScale::Body)
                                        .relevancy(Relevancy::Muted),
                                )
                                .child(Divider::new())
                                .children(option_blocks)
                                .child(
                                    Button::new("poll-votes-ok", crate::tr!(Ok))
                                        .primary()
                                        .full_width()
                                        .on_click(move |_, cx| {
                                            e_ok.update(cx, |v, cx| {
                                                v.poll_votes_msg_id = None;
                                                cx.notify();
                                            });
                                        }),
                                ),
                        ),
                )
                .with_priority(28),
            )
        });

        let sticker_pack_overlay = self.sticker_pack_msg_id.as_ref().and_then(|mid| {
            let msg = messages
                .iter()
                .find(|m| m.id == *mid && !m.revoked && m.view_once.is_none())?;
            Some(sticker_pack_modal::modal(
                this.clone(),
                jid.clone(),
                msg.sticker_pack.as_ref()?,
                cx,
            ))
        });

        let scroll_bottom_btn = self.scroll.clone();
        let scroll_bottom_notify = this.clone();
        let e_bg_rclick = this.clone();
        let jid_older = jid.clone();
        let jid_scroll_prefetch = jid.clone();

        // Deferred changes paint order only. Anchor both layers to the window
        // so a viewport-sized hit target cannot consume the timeline's flex space.
        let header_backdrop = |id: &'static str| {
            let view = this.clone();
            deferred(
                anchored()
                    .position(point(Pixels::ZERO, Pixels::ZERO))
                    .child(
                        div()
                            .id(id)
                            .w(viewport.width)
                            .h(viewport.height)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                                cx.stop_propagation();
                                view.update(cx, |v, cx| v.dismiss_popovers(cx));
                            }),
                    ),
            )
        };

        let chat_more_overlay = self.chat_more_menu.map(|(anchor, _seq)| {
            let e_info = this.clone();
            let e_search = this.clone();
            let e_select = this.clone();
            let e_mute_toggle = this.clone();
            let e_mute_sub = this.clone();
            let e_list_sub = this.clone();
            let e_theme = this.clone();
            let e_fav = this.clone();
            let e_export = this.clone();
            let e_close_chat = this.clone();
            let e_clear = this.clone();
            let e_exit = this.clone();
            let jid_info = jid.clone();
            let jid_mute = jid.clone();
            let jid_fav = jid.clone();
            let jid_clear = jid.clone();
            let jid_exit = jid.clone();
            let is_group_chat = chat.is_group;
            let is_muted_now =
                crate::utils::mute_active(chat.muted_until, oxidezap_core::time::now_utc());
            let is_fav_now = chat.is_favorite;
            let submenu = self.chat_more_submenu;
            let menu_w = metrics.status_menu_width();
            let sub_offset_x = menu_w + metrics.space_xs();
            let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
            let hover_bg = theme.list_hover;

            let custom_lists = stores::chats(cx).read(cx).labels().to_vec();
            let chat_label_ids = chat.label_ids.clone();

            let export_name = display_name_for_search.clone();
            let export_msgs = messages.clone();
            let exp_own_jid = own_jid.clone();
            let exp_own_lid = own_lid.clone();

            let mut panel_div = div()
                .id("chat-hdr-more-panel")
                .debug_selector(|| "chat-hdr-more-panel".into())
                .relative()
                .w(menu_w)
                .p(metrics.space_xs())
                .rounded(theme.radius_lg)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border)
                .occlude()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .gap(metrics.space_xxs());

            if is_group_chat {
                let e_add = this.clone();
                let j_add = jid.clone();
                panel_div = panel_div.child(menu_row(
                    "chat-menu-add-member",
                    IconName::UserPlus,
                    "Add member",
                    false,
                    cx,
                    move |_, cx| {
                        e_add.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            v.open_contact_info(j_add.clone(), cx);
                        });
                    },
                ));
            }

            panel_div = panel_div
                .child(menu_row(
                    "chat-menu-info",
                    IconName::Info,
                    if is_group_chat {
                        "Group info"
                    } else {
                        crate::tr!(ContactInfo)
                    },
                    false,
                    cx,
                    move |_, cx| {
                        e_info.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            v.open_contact_info(jid_info.clone(), cx);
                        });
                    },
                ))
                .child(menu_row(
                    "chat-menu-search",
                    IconName::Search,
                    crate::tr!(Search),
                    false,
                    cx,
                    move |window, cx| {
                        e_search.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            v.search_open = true;
                            v.contact_info_jid = None;
                            let fh = gpui::Focusable::focus_handle(v.search_input.read(cx), cx);
                            fh.focus(window, cx);
                            cx.notify();
                        });
                    },
                ))
                .child(menu_row(
                    "chat-menu-select",
                    IconName::CheckSquare,
                    crate::tr!(SelectMessages),
                    false,
                    cx,
                    move |_, cx| {
                        e_select.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            v.select_mode = true;
                            cx.notify();
                        });
                    },
                ));

            if is_muted_now {
                panel_div = panel_div.child(
                    div()
                        .id("chat-menu-unmute")
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            crate::hooks::mute_chat(jid_mute.clone(), Some(0), cx);
                            e_mute_toggle.update(cx, |v, cx| {
                                v.chat_more_menu = None;
                                v.chat_more_submenu = None;
                                cx.notify();
                            });
                        })
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            svg()
                                .path(IconName::BellOff.path())
                                .size(icon_sm)
                                .text_color(theme.foreground),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .text_size(metrics.text_secondary())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(crate::tr!(UnmuteNotifications)),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_micro())
                                        .text_color(theme.muted_foreground)
                                        .child("Muted always"),
                                ),
                        ),
                );
            } else {
                panel_div = panel_div.child(
                    div()
                        .id("chat-menu-mute-sub")
                        .debug_selector(|| "chat-menu-mute-sub".into())
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            e_mute_sub.update(cx, |v, cx| {
                                v.chat_more_submenu =
                                    if v.chat_more_submenu == Some(ChatMoreSubmenu::Mute) {
                                        None
                                    } else {
                                        Some(ChatMoreSubmenu::Mute)
                                    };
                                cx.notify();
                            });
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    svg()
                                        .path(IconName::BellOff.path())
                                        .size(icon_sm)
                                        .text_color(theme.foreground),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_secondary())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child(crate::tr!(MuteNotifications)),
                                ),
                        )
                        .child(
                            svg()
                                .path(IconName::ChevronRight.path())
                                .size(icon_sm)
                                .text_color(theme.muted_foreground),
                        ),
                );
            }

            panel_div = panel_div
                .child(menu_row(
                    "chat-menu-theme",
                    IconName::Sun,
                    "Chat theme",
                    false,
                    cx,
                    move |_, cx| {
                        e_theme.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_row(
                    "chat-menu-fav",
                    IconName::Heart,
                    if is_fav_now {
                        crate::tr!(RemoveFromFavourites)
                    } else {
                        crate::tr!(AddToFavourites)
                    },
                    false,
                    cx,
                    move |_, cx| {
                        crate::hooks::toggle_favorite(jid_fav.clone(), !is_fav_now, cx);
                        e_fav.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                    },
                ))
                .child(
                    div()
                        .id("chat-menu-list-sub")
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_sm)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, _, cx| {
                            e_list_sub.update(cx, |v, cx| {
                                v.chat_more_submenu =
                                    if v.chat_more_submenu == Some(ChatMoreSubmenu::AddToList) {
                                        None
                                    } else {
                                        Some(ChatMoreSubmenu::AddToList)
                                    };
                                cx.notify();
                            });
                        })
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    svg()
                                        .path(IconName::ListPlus.path())
                                        .size(icon_sm)
                                        .text_color(theme.foreground),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_secondary())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(theme.foreground)
                                        .child("Add to list"),
                                ),
                        )
                        .child(
                            svg()
                                .path(IconName::ChevronRight.path())
                                .size(icon_sm)
                                .text_color(theme.muted_foreground),
                        ),
                )
                .child(menu_row(
                    "chat-menu-export",
                    IconName::Download,
                    "Export chat",
                    false,
                    cx,
                    move |_, cx| {
                        export_chat_transcript(
                            &export_name,
                            &export_msgs,
                            exp_own_jid.as_deref(),
                            exp_own_lid.as_deref(),
                            cx,
                        );
                        e_export.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_row(
                    "chat-menu-close",
                    IconName::X,
                    "Close chat",
                    false,
                    cx,
                    move |_, cx| {
                        e_close_chat.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                        crate::hooks::select_chat(None, cx);
                    },
                ))
                .child(Divider::new())
                .child(menu_row(
                    "chat-menu-clear",
                    IconName::MinusCircle,
                    crate::tr!(ClearChat),
                    true,
                    cx,
                    move |_, cx| {
                        crate::hooks::clear_chat(jid_clear.clone(), cx);
                        e_clear.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                    },
                ))
                .child(menu_row(
                    "chat-menu-delete-exit",
                    if is_group_chat {
                        IconName::LogOut
                    } else {
                        IconName::Trash
                    },
                    if is_group_chat {
                        "Exit group"
                    } else {
                        crate::tr!(DeleteChat)
                    },
                    true,
                    cx,
                    move |_, cx| {
                        if is_group_chat {
                            crate::hooks::leave_group(jid_exit.clone(), cx);
                        } else {
                            crate::hooks::delete_chat(jid_exit.clone(), cx);
                        }
                        e_exit.update(cx, |v, cx| {
                            v.chat_more_menu = None;
                            v.chat_more_submenu = None;
                            cx.notify();
                        });
                    },
                ));

            let submenu_el = submenu.map(|sub| match sub {
                ChatMoreSubmenu::Mute => {
                    let j8 = jid.clone();
                    let j7 = jid.clone();
                    let ja = jid.clone();
                    let e8 = this.clone();
                    let e7 = this.clone();
                    let ea = this.clone();
                    div()
                        .id("chat-menu-mute-panel")
                        .debug_selector(|| "chat-menu-mute-panel".into())
                        .absolute()
                        .top(metrics.space_xxl() + metrics.space_xxl())
                        .right(sub_offset_x)
                        .min_w(metrics.gallery_col_date())
                        .p(metrics.space_xs())
                        .rounded(theme.radius_lg)
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .child(menu_row(
                            "mute-8h",
                            IconName::Clock,
                            "8 hours",
                            false,
                            cx,
                            move |_, cx| {
                                crate::hooks::mute_chat(j8.clone(), Some(8 * 3600), cx);
                                e8.update(cx, |v, cx| {
                                    v.chat_more_menu = None;
                                    v.chat_more_submenu = None;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(menu_row(
                            "mute-1w",
                            IconName::Calendar,
                            "1 week",
                            false,
                            cx,
                            move |_, cx| {
                                crate::hooks::mute_chat(j7.clone(), Some(7 * 86_400), cx);
                                e7.update(cx, |v, cx| {
                                    v.chat_more_menu = None;
                                    v.chat_more_submenu = None;
                                    cx.notify();
                                });
                            },
                        ))
                        .child(menu_row(
                            "mute-always",
                            IconName::BellOff,
                            "Always",
                            false,
                            cx,
                            move |_, cx| {
                                crate::hooks::mute_chat(ja.clone(), None, cx);
                                ea.update(cx, |v, cx| {
                                    v.chat_more_menu = None;
                                    v.chat_more_submenu = None;
                                    cx.notify();
                                });
                            },
                        ))
                        .into_any_element()
                }
                ChatMoreSubmenu::AddToList => {
                    let e_new = this.clone();
                    let list_rows = custom_lists.into_iter().map(|lbl| {
                        let is_in = chat_label_ids.contains(&lbl.id);
                        let j_l = jid.clone();
                        let lid = lbl.id.clone();
                        let e_l = this.clone();
                        menu_row(
                            SharedString::from(format!("chat-list-tog-{}", lbl.id)),
                            if is_in {
                                IconName::Check
                            } else {
                                IconName::ListPlus
                            },
                            lbl.name,
                            false,
                            cx,
                            move |_, cx| {
                                crate::hooks::set_chat_list_member(
                                    j_l.clone(),
                                    lid.clone(),
                                    !is_in,
                                    cx,
                                );
                                e_l.update(cx, |v, cx| {
                                    v.chat_more_menu = None;
                                    v.chat_more_submenu = None;
                                    cx.notify();
                                });
                            },
                        )
                    });
                    div()
                        .id("chat-menu-lists-panel")
                        .absolute()
                        .top(metrics.space_xxl() * 3.0)
                        .right(sub_offset_x)
                        .min_w(metrics.gallery_col_date())
                        .p(metrics.space_xs())
                        .rounded(theme.radius_lg)
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .children(list_rows)
                        .child(Divider::new())
                        .child(menu_row(
                            "chat-list-new",
                            IconName::Plus,
                            "New list",
                            false,
                            cx,
                            move |_, cx| {
                                e_new.update(cx, |v, cx| {
                                    v.chat_more_menu = None;
                                    v.chat_more_submenu = None;
                                    cx.notify();
                                });
                                stores::nav(cx).update(cx, |n, cx| {
                                    n.open_page(stores::NavPage::Chats, cx);
                                });
                                stores::chats(cx).update(cx, |c, cx| {
                                    c.push_sub_page(stores::ChatListSubPage::NewList, cx);
                                });
                            },
                        ))
                        .into_any_element()
                }
            });

            let wrapped = div()
                .relative()
                .child(panel_div)
                .when_some(submenu_el, |el, s| el.child(s));

            let panel = deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(wrapped),
            )
            .with_priority(32);
            div()
                .child(header_backdrop("chat-hdr-more-backdrop").with_priority(31))
                .child(panel)
        });

        let community_switcher_overlay = self.community_switcher_menu.and_then(|(anchor, _seq)| {
            let Some(oxidezap_core::GroupHierarchy::Subgroup { parent_jid, .. }) =
                chat.group_hierarchy.clone()
            else {
                return None;
            };
            let (pname, subs) = {
                let c = stores::chats(cx);
                let store = c.read(cx);
                let grp = store
                    .communities()
                    .into_iter()
                    .find(|g| g.parent.jid == parent_jid)?;
                let pn =
                    store.display_name_for(&grp.parent, own_jid.as_deref(), own_lid.as_deref());
                let list = grp
                    .subgroups
                    .into_iter()
                    .map(|s| {
                        let sn = store.display_name_for(&s, own_jid.as_deref(), own_lid.as_deref());
                        (s, sn)
                    })
                    .collect::<Vec<_>>();
                (pn, list)
            };
            let e_x = this.clone();
            let e_add = this.clone();
            let e_view = this.clone();
            let hover_bg = theme.list_hover;
            let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());

            let panel = deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(
                        div()
                            .id("comm-switcher-panel")
                            .debug_selector(|| "comm-switcher-panel".into())
                            .w(metrics.sidebar_width_min())
                            .p(metrics.space_sm())
                            .rounded(theme.radius_lg)
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xs())
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_sm())
                                    .pb(metrics.space_xs())
                                    .child(
                                        IconButton::new("comm-sw-close", IconName::X)
                                            .circular()
                                            .on_click(move |_, cx| {
                                                e_x.update(cx, |v, cx| {
                                                    v.community_switcher_menu = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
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
                                            .child(pname),
                                    ),
                            )
                            .child(menu_row(
                                "comm-sw-add",
                                IconName::UserPlus,
                                "Add group",
                                false,
                                cx,
                                move |_, cx| {
                                    e_add.update(cx, |v, cx| {
                                        v.community_switcher_menu = None;
                                        cx.notify();
                                    });
                                    stores::nav(cx).update(cx, |n, cx| {
                                        n.open_page(stores::NavPage::Communities, cx);
                                    });
                                },
                            ))
                            .children(subs.into_iter().map(|(sub, sname)| {
                                let is_ann = matches!(
                                    sub.group_hierarchy,
                                    Some(oxidezap_core::GroupHierarchy::Subgroup {
                                        kind: oxidezap_core::SubgroupKind::Announcement,
                                        ..
                                    })
                                );
                                let label = if is_ann {
                                    crate::tr!(Announcements).to_string()
                                } else {
                                    sname
                                };
                                let sjid = sub.jid.clone();
                                let e_sub = this.clone();
                                div()
                                    .id(SharedString::from(format!("comm-sw-sub-{sjid}")))
                                    .w_full()
                                    .px(metrics.space_md())
                                    .py(metrics.space_sm())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(move |s| s.bg(hover_bg))
                                    .on_click(move |_, _, cx| {
                                        e_sub.update(cx, |v, cx| {
                                            v.community_switcher_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::select_chat(Some(sjid.clone()), cx);
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        svg()
                                            .path(if is_ann {
                                                IconName::Megaphone.path()
                                            } else {
                                                IconName::Users.path()
                                            })
                                            .size(icon_sm)
                                            .text_color(if is_ann {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            }),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w(Pixels::ZERO)
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .whitespace_nowrap()
                                            .text_size(metrics.text_secondary())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child(label),
                                    )
                            }))
                            .child(Divider::new())
                            .child(menu_row(
                                "comm-sw-view",
                                IconName::ChevronRight,
                                "View community",
                                false,
                                cx,
                                move |_, cx| {
                                    e_view.update(cx, |v, cx| {
                                        v.community_switcher_menu = None;
                                        cx.notify();
                                    });
                                    stores::nav(cx).update(cx, |n, cx| {
                                        n.open_page(stores::NavPage::Communities, cx);
                                    });
                                },
                            )),
                    ),
            )
            .with_priority(32);
            Some(
                div()
                    .child(header_backdrop("comm-switcher-backdrop").with_priority(31))
                    .child(panel),
            )
        });

        let channel_more_overlay = self.channel_more_menu.map(|(anchor, _seq)| {
            let e_info = this.clone();
            let e_search = this.clone();
            let e_settings = this.clone();
            let e_select = this.clone();
            let e_unfollow = this.clone();
            let jid_info = jid.clone();
            let jid_settings = jid.clone();
            let jid_unfollow = jid.clone();
            let menu_w = metrics.status_menu_width();
            let panel = deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(
                        div()
                            .id("ch-hdr-more-panel")
                            .w(menu_w)
                            .p(metrics.space_xs())
                            .rounded(theme.radius_lg)
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(menu_row(
                                "ch-menu-info",
                                IconName::Info,
                                crate::tr!(ChannelInfo),
                                false,
                                cx,
                                move |_, cx| {
                                    e_info.update(cx, |v, cx| {
                                        v.channel_more_menu = None;
                                        v.open_contact_info(jid_info.clone(), cx);
                                    });
                                },
                            ))
                            .child(menu_row(
                                "ch-menu-search",
                                IconName::Search,
                                crate::tr!(Search),
                                false,
                                cx,
                                move |window, cx| {
                                    e_search.update(cx, |v, cx| {
                                        v.channel_more_menu = None;
                                        v.search_open = true;
                                        let fh = gpui::Focusable::focus_handle(
                                            v.search_input.read(cx),
                                            cx,
                                        );
                                        fh.focus(window, cx);
                                        cx.notify();
                                    });
                                },
                            ))
                            .when(is_channel_admin, |el| {
                                el.child(menu_row(
                                    "ch-menu-settings",
                                    IconName::FilterLines,
                                    crate::tr!(ChannelSettings),
                                    false,
                                    cx,
                                    move |_, cx| {
                                        e_settings.update(cx, |v, cx| {
                                            v.channel_more_menu = None;
                                            v.open_contact_info(jid_settings.clone(), cx);
                                            v.channel_info_sub =
                                                channel_info::ChannelInfoSubPage::Settings;
                                            cx.notify();
                                        });
                                    },
                                ))
                            })
                            .child(menu_row(
                                "ch-menu-select",
                                IconName::CheckSquare,
                                crate::tr!(SelectUpdates),
                                false,
                                cx,
                                move |_, cx| {
                                    e_select.update(cx, |v, cx| {
                                        v.channel_more_menu = None;
                                        v.select_mode = true;
                                        cx.notify();
                                    });
                                },
                            ))
                            .child(menu_row(
                                "ch-menu-close",
                                IconName::X,
                                crate::tr!(CloseChannel),
                                false,
                                cx,
                                |_, cx| {
                                    crate::hooks::select_chat(None, cx);
                                },
                            ))
                            .child(Divider::new())
                            .child(menu_row(
                                "ch-menu-report",
                                IconName::Info,
                                crate::tr!(Report),
                                false,
                                cx,
                                |_, _| {},
                            ))
                            .when(!is_channel_admin && is_channel_following, |el| {
                                el.child(menu_row(
                                    "ch-menu-unfollow",
                                    IconName::Unfollow,
                                    crate::tr!(Unfollow),
                                    true,
                                    cx,
                                    move |_, cx| {
                                        e_unfollow.update(cx, |v, cx| {
                                            v.channel_more_menu = None;
                                            cx.notify();
                                        });
                                        crate::hooks::leave_channel(jid_unfollow.clone(), cx);
                                    },
                                ))
                            }),
                    ),
            )
            .with_priority(22);
            div()
                .child(header_backdrop("ch-hdr-more-backdrop").with_priority(20))
                .child(panel)
        });

        let channel_status_overlay = self.channel_status_menu.map(|(anchor, _seq)| {
            let e_media = this.clone();
            let e_text = this.clone();
            let ch_for_media = jid.clone();
            let ch_for_text = jid.clone();
            let menu_w = metrics.status_menu_width();
            let panel = deferred(
                anchored()
                    .position(anchor)
                    .snap_to_window_with_margin(metrics.space_md())
                    .child(
                        div()
                            .id("ch-hdr-status-panel")
                            .w(menu_w)
                            .p(metrics.space_xs())
                            .rounded(theme.radius_lg)
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(menu_row(
                                "ch-st-media",
                                IconName::Image,
                                crate::tr!(PhotosAndVideos),
                                false,
                                cx,
                                move |_, cx| {
                                    e_media.update(cx, |v, cx| {
                                        v.channel_status_menu = None;
                                        cx.notify();
                                    });
                                    crate::hooks::pick_status_media_and_open_composer(true, cx);
                                    let _ = &ch_for_media;
                                },
                            ))
                            .child(menu_row(
                                "ch-st-text",
                                IconName::Edit,
                                "Text",
                                false,
                                cx,
                                move |_, cx| {
                                    e_text.update(cx, |v, cx| {
                                        v.channel_status_menu = None;
                                        cx.notify();
                                    });
                                    let target = ch_for_text.clone();
                                    stores::status(cx).update(cx, |st, cx| {
                                        if !st.open_text_composer(true, cx) {
                                            return;
                                        }
                                        st.update_composer(
                                            |c| {
                                                if let stores::StatusComposerState::Text {
                                                    selected_channel_jid,
                                                    ..
                                                } = c
                                                {
                                                    *selected_channel_jid = Some(target.clone());
                                                }
                                            },
                                            cx,
                                        );
                                    });
                                },
                            )),
                    ),
            )
            .with_priority(22);
            div()
                .child(header_backdrop("ch-hdr-status-backdrop").with_priority(20))
                .child(panel)
        });

        let contact_info_panel = self.contact_info_jid.clone().map(|info_jid| {
            if info_jid.ends_with("@newsletter") {
                let target_chat = stores::chats(cx)
                    .read(cx)
                    .chat_by_jid(&info_jid)
                    .map(|c| (*c).clone())
                    .unwrap_or_else(|| oxidezap_core::Chat::new(info_jid.clone()));
                let ch_name = target_chat.name.clone();
                let ch_avatar_key = target_chat
                    .avatar_cache_key
                    .clone()
                    .or_else(|| stores::chats(cx).read(cx).avatar_key_for_sender(&info_jid));
                let ch_avatar = crate::hooks::resolve_avatar_image(ch_avatar_key.as_deref(), cx);
                let ch_props = channel_info::ChannelInfoProps {
                    chat: target_chat.clone(),
                    display_name: ch_name,
                    avatar: ch_avatar,
                    sub_page: self.channel_info_sub,
                    modal: self.channel_modal.clone(),
                    admin_info: self.channel_admin_info.clone(),
                    reaction_mode: self.channel_reaction_mode.clone(),
                    follower_alerts_muted: self.channel_follower_alerts_muted,
                    admin_alerts_muted: self.channel_admin_alerts_muted,
                    description_expanded: self.channel_desc_expanded,
                    editing_name: self.channel_editing_name,
                    editing_desc: self.channel_editing_desc,
                    name_input: self.channel_name_input.clone(),
                    desc_input: self.channel_desc_input.clone(),
                    transfer_search_input: self.channel_transfer_search_input.clone(),
                    invite_search_input: self.channel_invite_search_input.clone(),
                    invite_caption_input: self.channel_invite_caption_input.clone(),
                    invite_selected: self.channel_invite_selected.clone(),
                    created_at: target_chat.last_message_time,
                    scroll: self.contact_info_scroll.clone(),
                };
                let ch_jid = info_jid.clone();
                let ch_following = target_chat
                    .channel_info
                    .as_ref()
                    .is_some_and(|c| c.following);
                let ch_name_seed = target_chat.name.clone();
                let ch_desc_seed = target_chat
                    .channel_info
                    .as_ref()
                    .and_then(|c| c.description.clone())
                    .unwrap_or_default();
                let ch_cb = channel_info::ChannelInfoCallbacks {
                    on_close: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                v.channel_modal = None;
                                cx.notify();
                            });
                        })
                    },
                    on_set_sub_page: {
                        let e = this.clone();
                        Rc::new(move |sub, _, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_info_sub = sub;
                                cx.notify();
                            });
                        })
                    },
                    on_set_modal: {
                        let e = this.clone();
                        let ch_name_c = ch_name_seed.clone();
                        Rc::new(move |modal, _, cx| {
                            e.update(cx, |v, cx| {
                                if matches!(modal, Some(channel_info::ChannelModal::InviteConfirm))
                                {
                                    let default_msg = format!(
                                        "Accept this invitation to be an admin for my WhatsApp channel, {ch_name_c}"
                                    );
                                    v.channel_invite_caption_input.update(cx, |i, cx| {
                                        if i.value().trim().is_empty() {
                                            i.set_value(default_msg, cx);
                                        }
                                    });
                                }
                                v.channel_modal = modal;
                                cx.notify();
                            });
                        })
                    },
                    on_toggle_follow: {
                        let j = ch_jid.clone();
                        Rc::new(move |_, cx| {
                            if ch_following {
                                crate::hooks::leave_channel(j.clone(), cx);
                            } else {
                                crate::hooks::join_channel(j.clone(), cx);
                            }
                        })
                    },
                    on_toggle_mute: {
                        let j = ch_jid.clone();
                        Rc::new(move |muted, _, cx| {
                            crate::hooks::set_channel_mute(j.clone(), muted, cx);
                        })
                    },
                    on_toggle_follower_alerts: {
                        let e = this.clone();
                        Rc::new(move |muted, _, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_follower_alerts_muted = muted;
                                cx.notify();
                            });
                        })
                    },
                    on_toggle_admin_alerts: {
                        let e = this.clone();
                        Rc::new(move |muted, _, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_admin_alerts_muted = muted;
                                cx.notify();
                            });
                        })
                    },
                    on_set_reaction_mode: {
                        let e = this.clone();
                        let j = ch_jid.clone();
                        Rc::new(move |mode, _, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_reaction_mode = mode.to_string();
                                cx.notify();
                            });
                            crate::hooks::update_channel(
                                j.clone(),
                                None,
                                None,
                                Some(mode.to_string()),
                                cx,
                            );
                        })
                    },
                    on_copy_link: {
                        let e = this.clone();
                        Rc::new(move |link, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(link));
                            e.update(cx, |v, cx| {
                                v.show_copied_toast(crate::tr!(LinkCopied).to_string(), cx);
                            });
                        })
                    },
                    on_open_search: {
                        let e = this.clone();
                        Rc::new(move |window, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                v.search_open = true;
                                let fh = gpui::Focusable::focus_handle(v.search_input.read(cx), cx);
                                fh.focus(window, cx);
                                cx.notify();
                            });
                        })
                    },
                    on_toggle_desc_expand: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_desc_expanded = !v.channel_desc_expanded;
                                cx.notify();
                            });
                        })
                    },
                    on_start_edit_name: {
                        let e = this.clone();
                        let seed = ch_name_seed.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_name_input
                                    .update(cx, |i, cx| i.set_value(seed.clone(), cx));
                                v.channel_editing_name = true;
                                cx.notify();
                            });
                        })
                    },
                    on_save_name: {
                        let e = this.clone();
                        let j = ch_jid.clone();
                        Rc::new(move |_, cx| {
                            let val = e
                                .read(cx)
                                .channel_name_input
                                .read(cx)
                                .value()
                                .trim()
                                .to_string();
                            e.update(cx, |v, cx| {
                                v.channel_editing_name = false;
                                cx.notify();
                            });
                            if !val.is_empty() {
                                crate::hooks::update_channel(j.clone(), Some(val), None, None, cx);
                            }
                        })
                    },
                    on_start_edit_desc: {
                        let e = this.clone();
                        let seed = ch_desc_seed.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_desc_input
                                    .update(cx, |i, cx| i.set_value(seed.clone(), cx));
                                v.channel_editing_desc = true;
                                cx.notify();
                            });
                        })
                    },
                    on_save_desc: {
                        let e = this.clone();
                        let j = ch_jid.clone();
                        Rc::new(move |_, cx| {
                            let val = e
                                .read(cx)
                                .channel_desc_input
                                .read(cx)
                                .value()
                                .trim()
                                .to_string();
                            e.update(cx, |v, cx| {
                                v.channel_editing_desc = false;
                                cx.notify();
                            });
                            crate::hooks::update_channel(j.clone(), None, Some(val), None, cx);
                        })
                    },
                    on_toggle_invite_jid: {
                        let e = this.clone();
                        Rc::new(move |target_jid, _, cx| {
                            e.update(cx, |v, cx| {
                                if !v.channel_invite_selected.remove(&target_jid)
                                    && v.channel_invite_selected.len() < 16
                                {
                                    v.channel_invite_selected.insert(target_jid);
                                }
                                cx.notify();
                            });
                        })
                    },
                    on_send_invites: {
                        let e = this.clone();
                        let j = ch_jid.clone();
                        Rc::new(move |_, cx| {
                            let (targets, caption) = {
                                let r = e.read(cx);
                                (
                                    r.channel_invite_selected.iter().cloned().collect::<Vec<_>>(),
                                    r.channel_invite_caption_input
                                        .read(cx)
                                        .value()
                                        .trim()
                                        .to_string(),
                                )
                            };
                            let cap = (!caption.is_empty()).then_some(caption);
                            for target in targets {
                                crate::hooks::invite_channel_admin(
                                    j.clone(),
                                    target,
                                    cap.clone(),
                                    cx,
                                );
                            }
                            e.update(cx, |v, cx| {
                                v.channel_invite_selected.clear();
                                v.channel_modal = None;
                                v.show_copied_toast(crate::tr!(InviteSent).to_string(), cx);
                            });
                        })
                    },
                    on_revoke_invite: {
                        let j = ch_jid.clone();
                        Rc::new(move |target_jid, _, cx| {
                            crate::hooks::revoke_channel_admin_invite(j.clone(), target_jid, cx);
                        })
                    },
                    on_delete_channel: {
                        let e = this.clone();
                        let j = ch_jid.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.channel_modal = None;
                                v.contact_info_jid = None;
                                cx.notify();
                            });
                            crate::hooks::delete_channel(j.clone(), cx);
                        })
                    },
                };
                channel_info::render_channel_info_panel(ch_props, ch_cb, window, cx)
            } else if let Some(gchat) = stores::chats(cx)
                .read(cx)
                .chat_by_jid(&info_jid)
                .filter(|c| c.is_group && !c.jid.ends_with("@newsletter"))
                .map(|c| (*c).clone())
            {
                let gjid = gchat.jid.clone();
                let (g_display, g_avatar, parent_comm, g_members) = {
                    let c = stores::chats(cx);
                    let store = c.read(cx);
                    let name = store.display_name_for(
                        &gchat,
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                    );
                    let av = crate::hooks::resolve_avatar_image(
                        gchat.avatar_cache_key.as_deref(),
                        cx,
                    );
                    let parent = match &gchat.group_hierarchy {
                        Some(oxidezap_core::GroupHierarchy::Subgroup { parent_jid, .. }) => store
                            .communities()
                            .into_iter()
                            .find(|g| g.parent.jid == *parent_jid)
                            .map(|g| {
                                let pn = store.display_name_for(
                                    &g.parent,
                                    own_jid.as_deref(),
                                    own_lid.as_deref(),
                                );
                                (g.parent.jid.clone(), pn, g.subgroups.len())
                            }),
                        _ => None,
                    };
                    let members = group_info::members(store, &gjid, own_jid.as_deref(), own_lid.as_deref(), cx);
                    let name = store.chat_info_for(&gjid).and_then(|info|info.group.as_deref()).and_then(|g|g.subject.clone()).unwrap_or(name);
                    (name, av, parent, members)
                };
                let g_msgs = stores::timeline(cx).read(cx).messages_for(&gjid);
                let media_previews: Vec<Option<ImageSource>> = g_msgs
                    .iter()
                    .filter(|m| m.view_once.is_none())
                    .rev()
                    .filter(|m| {
                        m.media
                            .as_ref()
                            .is_some_and(|md| matches!(md.media_type, MediaType::Image | MediaType::Video))
                    })
                    .take(4)
                    .map(|m| {
                        m.media.as_ref().and_then(|md| {
                            (!md.data.is_empty())
                                .then_some(md.data.as_slice())
                                .and_then(crate::utils::decode_photo_buffer)
                        })
                    })
                    .collect();
                let total_media_count = g_msgs
                    .iter()
                    .filter(|m| m.view_once.is_none())
                    .filter(|m| {
                        m.media.as_ref().is_some_and(|md| {
                            matches!(
                                md.media_type,
                                MediaType::Image | MediaType::Video | MediaType::Document
                            )
                        }) || m.content.contains("https://")
                            || m.content.contains("http://")
                    })
                    .count();
                let starred_count = g_msgs.iter().filter(|m| m.starred).count();
                let is_muted_g = crate::utils::mute_active(
                    gchat.muted_until,
                    oxidezap_core::time::now_utc(),
                );
                let is_fav_g = gchat.is_favorite;
                let info = stores::chats(cx).read(cx).chat_info_for(&gjid).cloned();
                let eph_secs = info.as_ref().and_then(|i|i.ephemeral_expiration).or(gchat.ephemeral_expiration).unwrap_or(0);
                let g_export_name = g_display.clone();
                let g_export_msgs = g_msgs.clone();
                let g_exp_own_jid = own_jid.clone();
                let g_exp_own_lid = own_lid.clone();

                let gi_props = group_info::GroupInfoProps {
                    info,
                    chat: gchat,
                    display_name: g_display,
                    avatar: g_avatar,
                    parent_community: parent_comm,
                    members: g_members,
                    messages: g_msgs,
                    media_previews,
                    total_media_count,
                    starred_count,
                    is_muted: is_muted_g,
                    is_favorite: is_fav_g,
                    ephemeral_seconds: eph_secs,
                    sub_page: self.group_info_sub,
                    modal: self.group_info_modal,
                    starred_menu_open: self.group_starred_menu_open,
                    member_search: self.group_member_search.clone(),
                    starred_search: self.group_starred_search.clone(),
                    admin_search: self.group_admin_search.clone(),
                    scroll: self.contact_info_scroll.clone(),
                };
                let gi_cb = group_info::GroupInfoCallbacks {
                    on_close: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                v.group_info_sub = group_info::GroupInfoSubPage::Main;
                                v.group_info_modal = None;
                                cx.notify();
                            });
                        })
                    },
                    on_set_sub_page: {
                        let e = this.clone();
                        Rc::new(move |sub, _, cx| {
                            e.update(cx, |v, cx| {
                                v.group_info_sub = sub;
                                v.group_starred_menu_open = false;
                                cx.notify();
                            });
                        })
                    },
                    on_set_modal: {
                        let e = this.clone();
                        Rc::new(move |m, _, cx| {
                            e.update(cx, |v, cx| {
                                v.group_info_modal = m;
                                cx.notify();
                            });
                        })
                    },
                    on_open_search: {
                        let e = this.clone();
                        Rc::new(move |window, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                v.search_open = true;
                                let fh = gpui::Focusable::focus_handle(v.search_input.read(cx), cx);
                                fh.focus(window, cx);
                                cx.notify();
                            });
                        })
                    },
                    on_open_media_hub: Rc::new(move |_tab, _, cx| {
                        stores::nav(cx).update(cx, |n, cx| n.open_media_modal(cx));
                    }),
                    on_open_community: Rc::new(|_, _, cx| {
                        stores::nav(cx).update(cx, |n, cx| {
                            n.open_page(stores::NavPage::Communities, cx);
                        });
                    }),
                    on_toggle_favorite: {
                        let j = gjid.clone();
                        Rc::new(move |_, cx| {
                            crate::hooks::toggle_favorite(j.clone(), !is_fav_g, cx);
                        })
                    },
                    on_export_chat: Rc::new(move |_, cx| {
                        export_chat_transcript(
                            &g_export_name,
                            &g_export_msgs,
                            g_exp_own_jid.as_deref(),
                            g_exp_own_lid.as_deref(),
                            cx,
                        );
                    }),
                    on_clear_chat: {
                        let j = gjid.clone();
                        Rc::new(move |_, cx| {
                            crate::hooks::clear_chat(j.clone(), cx);
                        })
                    },
                    on_exit_group: {
                        let e = this.clone();
                        let j = gjid.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                cx.notify();
                            });
                            crate::hooks::leave_group(j.clone(), cx);
                        })
                    },
                    on_set_ephemeral: Rc::new(|_, _, _| {}),
                    on_toggle_starred_menu: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.group_starred_menu_open = !v.group_starred_menu_open;
                                cx.notify();
                            });
                        })
                    },
                    on_unstar_all: {
                        let e = this.clone();
                        Rc::new(move |_, cx| {
                            e.update(cx, |v, cx| {
                                v.group_starred_menu_open = false;
                                cx.notify();
                            });
                        })
                    },
                    on_jump_to_msg: {
                        let e = this.clone();
                        Rc::new(move |_, _, cx| {
                            e.update(cx, |v, cx| {
                                v.contact_info_jid = None;
                                cx.notify();
                            });
                        })
                    },
                };
                group_info::render_group_info_panel(gi_props, gi_cb, window, cx).into_any_element()
            } else {
            let (
                ci_display_name,
                ci_phone,
                ci_avatar,
                ci_is_self,
                ci_is_saved,
                ci_is_business,
                ci_is_fav,
                ci_has_list,
                ci_ephemeral,
                ci_info,
                ci_shared_media,
                ci_shared_images,
            ) = {
                let c_store = stores::chats(cx);
                let store = c_store.read(cx);
                let target_chat = store.chat_by_jid(&info_jid);
                let is_self_target = own_jid.as_deref().is_some_and(|j| {
                    stores::chats::bare_jid(j) == stores::chats::bare_jid(&info_jid)
                }) || own_lid.as_deref().is_some_and(|l| {
                    stores::chats::bare_jid(l) == stores::chats::bare_jid(&info_jid)
                });
                let (name, extra_phone) = store.sender_display_name(
                    &info_jid,
                    target_chat.as_ref().map(|c| c.name.as_str()),
                    false,
                    own_jid.as_deref(),
                    own_lid.as_deref(),
                );
                let display = if is_self_target {
                    stores::session(cx)
                        .read(cx)
                        .account()
                        .and_then(|a| a.name.clone())
                        .filter(|n| !n.trim().is_empty())
                        .unwrap_or_else(|| name.clone())
                } else {
                    name.strip_prefix("~ ").unwrap_or(&name).to_string()
                };
                let phone = if is_self_target {
                    own_jid
                        .as_deref()
                        .and_then(|j| j.split('@').next())
                        .and_then(|u| {
                            crate::data::countries::format_phone_number(
                                &format!("+{}", u.split(':').next().unwrap_or(u)),
                                "+1",
                            )
                            .map(|(_, f)| f)
                        })
                } else {
                    store
                        .chat_info_for(&info_jid)
                        .and_then(|i| i.phone.clone())
                        .or(extra_phone)
                        .or_else(|| {
                            info_jid.ends_with("@s.whatsapp.net").then(|| {
                                let u = info_jid.split('@').next().unwrap_or(&info_jid);
                                crate::data::countries::format_phone_number(&format!("+{u}"), "+1")
                                    .map(|(_, f)| f)
                                    .unwrap_or_else(|| format!("+{u}"))
                            })
                        })
                };
                let av_key = target_chat
                    .as_ref()
                    .and_then(|c| c.avatar_cache_key.clone())
                    .or_else(|| store.avatar_key_for_sender(&info_jid));
                let av = crate::hooks::resolve_avatar_image(av_key.as_deref(), cx);
                let is_saved = target_chat.as_ref().is_some_and(|c| c.is_saved_contact);
                let is_biz = store.is_business_chat(&info_jid);
                let is_fav = target_chat.as_ref().is_some_and(|c| c.is_favorite);
                let has_list = target_chat
                    .as_ref()
                    .is_some_and(|c| !c.label_ids.is_empty());
                let eph_secs = target_chat
                    .as_ref()
                    .and_then(|c| c.ephemeral_expiration)
                    .or_else(|| {
                        store
                            .chat_info_for(&info_jid)
                            .and_then(|i| i.ephemeral_expiration)
                    });
                let eph_label = match eph_secs {
                    Some(86_400) => crate::tr!(Disappearing24h).to_string(),
                    Some(604_800) => crate::tr!(Disappearing7d).to_string(),
                    Some(7_776_000) => crate::tr!(Disappearing90d).to_string(),
                    _ => crate::tr!(DisappearingOff).to_string(),
                };
                let info = store.chat_info_for(&info_jid).cloned();
                let sm: Vec<oxidezap_core::SharedMediaItem> =
                    store.shared_media_for(&info_jid).to_vec();
                let tl_store = stores::timeline(cx);
                let tl = tl_store.read(cx);
                let imgs: Vec<Option<ImageSource>> = sm
                    .iter()
                    .take(3)
                    .map(|item| {
                        tl.downloaded_media_for(&item.message_id)
                            .as_deref()
                            .and_then(|bytes| crate::utils::decode_photo_buffer(bytes))
                            .or_else(|| {
                                let media = item.media.as_ref()?;
                                let cache = media_cache.as_ref()?;
                                media
                                    .cache_key
                                    .as_deref()
                                    .or(media.preview_cache_key.as_deref())
                                    .and_then(|k| cache.image_source(k))
                            })
                    })
                    .collect();
                (
                    display,
                    phone,
                    av,
                    is_self_target,
                    is_saved,
                    is_biz,
                    is_fav,
                    has_list,
                    eph_label,
                    info,
                    sm,
                    imgs,
                )
            };

            let ci_props = contact_info::ContactInfoProps {
                jid: info_jid.clone(),
                display_name: ci_display_name.clone(),
                phone_display: ci_phone.clone(),
                avatar: ci_avatar,
                is_self: ci_is_self,
                is_bot: stores::chats::is_bot_jid(&info_jid),
                is_saved_contact: ci_is_saved,
                is_business: ci_is_business,
                is_favorite: ci_is_fav,
                has_list: ci_has_list,
                ephemeral_label: ci_ephemeral,
                info: ci_info,
                shared_media: ci_shared_media,
                shared_media_images: ci_shared_images,
                edit_mode: self.contact_edit_mode,
                edit_first_name: self.edit_first_name.clone(),
                edit_last_name: self.edit_last_name.clone(),
                edit_phone: self.edit_phone.clone(),
                edit_sync_to_phone: self.edit_sync_to_phone,
                scroll: self.contact_info_scroll.clone(),
            };
            let ci_cb = contact_info::ContactInfoCallbacks {
                on_close: {
                    let e = this.clone();
                    Rc::new(move |_, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                    })
                },
                on_enter_edit: {
                    let e = this.clone();
                    let name_seed = ci_display_name.clone();
                    let phone_seed = ci_phone.clone().unwrap_or_default();
                    Rc::new(move |_, cx| {
                        let (first, last) = name_seed
                            .split_once(' ')
                            .map(|(f, l)| (f.to_string(), l.to_string()))
                            .unwrap_or_else(|| (name_seed.clone(), String::new()));
                        e.update(cx, |v, cx| {
                            v.edit_first_name.update(cx, |i, cx| i.set_value(first, cx));
                            v.edit_last_name.update(cx, |i, cx| i.set_value(last, cx));
                            v.edit_phone
                                .update(cx, |i, cx| i.set_value(phone_seed.clone(), cx));
                            v.contact_edit_mode = true;
                            cx.notify();
                        });
                    })
                },
                on_exit_edit: {
                    let e = this.clone();
                    Rc::new(move |_, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                    })
                },
                on_save_edit: {
                    let e = this.clone();
                    Rc::new(move |_, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                    })
                },
                on_toggle_sync_phone: {
                    let e = this.clone();
                    Rc::new(move |next, _, cx| {
                        e.update(cx, |v, cx| {
                            v.edit_sync_to_phone = next;
                            cx.notify();
                        });
                    })
                },
                on_copy_phone: {
                    let e = this.clone();
                    Rc::new(move |phone, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(phone));
                        e.update(cx, |v, cx| {
                            v.show_copied_toast(crate::tr!(PhoneCopied).to_string(), cx);
                        });
                    })
                },
                on_open_message: {
                    let e = this.clone();
                    Rc::new(move |target_jid, _, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                        crate::hooks::select_chat(Some(target_jid), cx);
                    })
                },
                on_open_search: {
                    let e = this.clone();
                    Rc::new(move |window, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            v.search_open = true;
                            v.search_drawer_seq = v.search_drawer_seq.wrapping_add(1);
                            let fh = gpui::Focusable::focus_handle(v.search_input.read(cx), cx);
                            fh.focus(window, cx);
                            cx.notify();
                        });
                    })
                },
                on_open_starred: {
                    let e = this.clone();
                    Rc::new(move |_, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            cx.notify();
                        });
                        stores::chats(cx).update(cx, |c, cx| {
                            c.push_sub_page(ChatListSubPage::StarredMessages, cx);
                        });
                        crate::hooks::load_starred_messages(cx);
                    })
                },
                on_open_media_modal: Rc::new(|_, cx| {
                    stores::nav(cx).update(cx, |n, cx| n.toggle_media_modal(cx));
                }),
                on_toggle_favorite: {
                    let j_fav = info_jid.clone();
                    Rc::new(move |_, cx| {
                        crate::hooks::toggle_favorite(j_fav.clone(), ci_is_fav, cx);
                    })
                },
                on_open_group: {
                    let e = this.clone();
                    Rc::new(move |g_jid, _, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                        crate::hooks::select_chat(Some(g_jid), cx);
                    })
                },
                on_clear_chat: {
                    let j_clr = info_jid.clone();
                    Rc::new(move |_, cx| {
                        crate::hooks::clear_chat(j_clr.clone(), cx);
                    })
                },
                on_delete_chat: {
                    let e = this.clone();
                    let j_del = info_jid.clone();
                    Rc::new(move |_, cx| {
                        e.update(cx, |v, cx| {
                            v.contact_info_jid = None;
                            v.contact_edit_mode = false;
                            cx.notify();
                        });
                        crate::hooks::delete_chat(j_del.clone(), cx);
                    })
                },
            };

            contact_info::render_contact_info_panel(ci_props, ci_cb, cx).into_any_element()
            }
        });

        let toast_overlay = self.copied_toast.clone().map(|text| {
            deferred(
                div()
                    .absolute()
                    .bottom(metrics.space_xxl() + metrics.space_xl())
                    .left_0()
                    .right_0()
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .px(metrics.space_lg())
                            .py(metrics.space_sm())
                            .rounded_full()
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(text),
                    ),
            )
            .with_priority(35)
        });

        let wallpaper_el =
            wallpaper::render_chat_wallpaper(stores::ui(cx).read(cx).chat_wallpaper_photo(), cx);

        let mut displayed_album_child = None;
        let media_viewer_overlay = self.media_viewer_msg_id.clone().and_then(|active_id| {
            if let Some(modal) = self.render_reveal_modal(window, cx) {
                return Some(modal);
            }
            let active_msg = messages
                .iter()
                .find(|m| m.id == active_id && !m.revoked && m.media.is_some())?
                .clone();
            let active_media = active_msg.media.as_ref()?;
            let is_video = active_media.media_type == MediaType::Video;
            let is_sticker =
                active_msg.view_once.is_none() && active_media.media_type == MediaType::Sticker;
            let sticker_pack_label = is_sticker.then(|| {
                active_msg
                    .sticker_pack
                    .as_ref()
                    .map(|p| {
                        if p.publisher.trim().is_empty() {
                            p.name.clone()
                        } else {
                            format!("{} · {}", p.name, p.publisher)
                        }
                    })
                    .unwrap_or_else(|| crate::tr!(StickerText).to_string())
            });
            let gallery = album::gallery(&messages, &active_msg);
            let pos = gallery.iter().position(|m| m.id == active_id);

            let (sender_name, sender_phone, sender_avatar) = {
                let c_store = stores::chats(cx);
                let store = c_store.read(cx);
                let (name, phone) = store.sender_display_name(
                    &active_msg.sender,
                    active_msg.sender_name.as_deref(),
                    active_msg.is_from_me,
                    own_jid.as_deref(),
                    own_lid.as_deref(),
                );
                let av_key = store.avatar_key_for_sender(&active_msg.sender);
                let av = crate::hooks::resolve_avatar_image(av_key.as_deref(), cx);
                (name, phone, av)
            };

            let resolve_thumb = |m: &oxidezap_core::ChatMessage| {
                album::thumbnail(m, stores::timeline(cx).read(cx), media_cache.as_deref())
            };

            let poster = match &self.reveal {
                Some(view_once::Reveal::Photo(image)) => Some(ImageSource::Render(image.clone())),
                Some(_) => None,
                None => resolve_thumb(&active_msg),
            };
            let display_media = if is_video {
                self.video_player
                    .current_frame()
                    .map(crate::video::video_image)
                    .or(poster)
            } else {
                poster
            };
            displayed_album_child = (display_media.is_some()
                && album::is_grouped(&active_msg)
                && active_msg.is_unread_incoming())
            .then(|| VisibleMessage {
                id: active_msg.id.clone(),
                sender: active_msg.sender.clone(),
            })
            .filter(|key| !self.gallery_reads.contains(key));

            let caption = active_media
                .caption
                .clone()
                .filter(|c| !c.trim().is_empty())
                .or_else(|| {
                    (!active_msg.content.trim().is_empty()).then(|| active_msg.content.clone())
                });

            let today = oxidezap_core::time::now_utc()
                .with_timezone(&Local)
                .date_naive();
            let local_ts = active_msg.timestamp.with_timezone(&Local);
            let timestamp_label = if local_ts.date_naive() == today {
                format!("Today at {}", local_ts.format("%H:%M"))
            } else if local_ts.date_naive().succ_opt() == Some(today) {
                format!("Yesterday at {}", local_ts.format("%H:%M"))
            } else {
                local_ts.format("%d/%m/%Y at %H:%M").to_string()
            };

            let neighbor = |step: media_viewer::GalleryStep| {
                pos.and_then(|p| step.neighbor(&gallery, p))
                    .map(|m| m.id.clone())
            };
            let prev_id = neighbor(media_viewer::GalleryStep::Previous);
            let next_id = neighbor(media_viewer::GalleryStep::Next);
            let album_index = album::parent(&active_msg).and(pos);
            let strip = if let Some(index) = album_index {
                let available = viewport.width - metrics.space_lg() * 2. + metrics.space_sm();
                let visible = available / (metrics.thumb_preview() + metrics.space_sm());
                &gallery[album::filmstrip_range(gallery.len(), index, visible as usize)]
            } else {
                &gallery[..]
            };
            let filmstrip: Vec<media_viewer::MediaFilmstripItem> = strip
                .iter()
                .map(|m| media_viewer::MediaFilmstripItem {
                    message_id: m.id.clone(),
                    thumb: resolve_thumb(m),
                    is_video: m
                        .media
                        .as_ref()
                        .is_some_and(|md| md.media_type == MediaType::Video),
                    duration_secs: m.media.as_ref().and_then(|md| md.duration_secs),
                    active: m.id == active_id,
                })
                .collect();

            let sticker_favorite = if is_sticker
                && stores::chats::is_standard_chat(&chat)
                && !chat.jid.ends_with("@bot")
            {
                stores::stickers(cx).read(cx).favorite_state(active_media)
            } else {
                None
            };
            let view_once = active_msg.view_once.is_some();
            let mv_props = media_viewer::MediaViewerProps {
                view_once,
                open_seq: self.media_viewer_seq,
                message_id: active_msg.id.clone(),
                sender_name,
                sender_phone,
                sender_avatar,
                timestamp_label,
                caption,
                is_video,
                is_sticker,
                sticker_sound: self.sticker_sound(&active_msg, &this, cx),
                sticker_favorite,
                sticker_pack_label,
                caption_expanded: self.caption_expanded,
                caption_scroll: self.caption_scroll.clone(),
                is_starred: active_msg.starred,
                is_channel: chat.jid.ends_with("@newsletter"),
                media_image: display_media,
                video_state: self.video_player.state(),
                video_progress: self.video_player.progress(),
                video_elapsed: self.video_player.current_time(),
                video_duration: self.video_player.duration(),
                video_error: self.video_player.error().map(str::to_string),
                video_muted: self.video_muted,
                video_speed: self.video_player.speed(),
                video_fullscreen: self.video_fullscreen,
                video_pip: self.video_pip,
                album_position: album_index.map(|index| (index + 1, gallery.len())),
                can_prev: prev_id.is_some(),
                can_next: next_id.is_some(),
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
            let e_reply = this.clone();
            let e_react = this.clone();
            let e_del = this.clone();
            let e_cap_toggle = this.clone();
            let e_cap_col = this.clone();
            let jid_star = jid.clone();
            let jid_pin = jid.clone();
            let jid_del = jid.clone();
            let jid_reply = jid.clone();
            let active_id_star = active_msg.id.clone();
            let active_id_pin = active_msg.id.clone();
            let active_id_del = active_msg.id.clone();
            let active_id_react = active_msg.id.clone();
            let active_id_dl = active_msg.id.clone();
            let was_from_me = active_msg.is_from_me;
            let dl_opt = active_media.downloadable.clone();
            let was_starred = active_msg.starred;
            let reply_preview = active_msg.public_content();
            let reply_sender = active_msg.sender.clone();
            let reply_sender_name = active_msg.sender_name.clone().unwrap_or_default();
            let reply_kind = if is_video {
                QuotedKind::Video
            } else {
                QuotedKind::Image
            };

            let active_media_for_fav = active_media.clone();
            let jid_sfav = jid.clone();
            let active_id_sfav = active_msg.id.clone();
            let mv_cb = media_viewer::MediaViewerCallbacks {
                on_close: Rc::new(move |_, cx| {
                    e_close.update(cx, |v, cx| v.close_media_viewer(cx));
                }),
                on_prev: Rc::new(move |_, cx| {
                    if let Some(id) = prev_id.clone() {
                        e_prev.update(cx, |v, cx| v.open_media_viewer(id, cx));
                    }
                }),
                on_next: Rc::new(move |_, cx| {
                    if let Some(id) = next_id.clone() {
                        e_next.update(cx, |v, cx| v.open_media_viewer(id, cx));
                    }
                }),
                on_select: Rc::new(move |id, _, cx| {
                    e_sel.update(cx, |v, cx| v.open_media_viewer(id, cx));
                }),
                on_toggle_play: Rc::new(move |_, cx| {
                    e_play.update(cx, |v, cx| v.toggle_video_playback(cx));
                }),
                on_toggle_mute: Rc::new(move |_, cx| {
                    e_mute.update(cx, |v, cx| v.toggle_video_mute(cx));
                }),
                on_cycle_speed: Rc::new(move |_, cx| {
                    e_speed.update(cx, |v, cx| v.cycle_video_speed(cx));
                }),
                on_toggle_fullscreen: Rc::new(move |_, cx| {
                    e_fs.update(cx, |v, cx| {
                        v.video_fullscreen = !v.video_fullscreen;
                        if v.video_fullscreen {
                            v.video_pip = false;
                        }
                        cx.notify();
                    });
                }),
                on_toggle_pip: Rc::new(move |_, cx| {
                    e_pip.update(cx, |v, cx| {
                        v.video_pip = !v.video_pip;
                        if v.video_pip {
                            v.video_fullscreen = false;
                        }
                        cx.notify();
                    });
                }),
                on_seek: Rc::new(move |frac, _, cx| {
                    e_seek.update(cx, |v, cx| v.seek_video(frac, cx));
                }),
                on_go_to_message: None,
                on_reply: Rc::new(move |_, cx| {
                    if !stores::chats(cx).read(cx).can_post(&jid_reply) {
                        return;
                    }
                    let quoted = QuotedMessage {
                        remote_jid: None,
                        message_id: active_msg.id.clone(),
                        sender: reply_sender.clone(),
                        sender_name: reply_sender_name.clone(),
                        preview: reply_preview.clone(),
                        kind: Some(reply_kind),
                        thumbnail: None,
                        duration_secs: None,
                        is_animated: false,
                    };
                    stores::timeline(cx).update(cx, |tl, cx| {
                        tl.set_reply_target(&jid_reply, quoted, cx);
                    });
                    e_reply.update(cx, |v, cx| v.close_media_viewer(cx));
                }),
                on_toggle_star: Rc::new(move |_, cx| {
                    crate::hooks::star_message(
                        jid_star.clone(),
                        active_id_star.clone(),
                        !was_starred,
                        cx,
                    );
                }),
                on_toggle_sticker_favorite: Rc::new(move |_, cx| {
                    stores::stickers(cx).update(cx, |s, cx| {
                        s.toggle_local_favorite(
                            &active_media_for_fav,
                            jid_sfav.clone(),
                            active_id_sfav.clone(),
                            cx,
                        )
                    });
                }),
                on_pin: Rc::new(move |_, cx| {
                    crate::hooks::pin_message(
                        jid_pin.clone(),
                        active_id_pin.clone(),
                        true,
                        Some(604_800),
                        cx,
                    );
                }),
                on_react: Rc::new(move |_, cx| {
                    let id = active_id_react.clone();
                    e_react.update(cx, |v, cx| {
                        v.close_media_viewer(cx);
                        let seq = v.next_seq();
                        v.react_menu =
                            Some((id, point(Pixels::from(240.0), Pixels::from(120.0)), seq));
                        cx.notify();
                    });
                }),
                on_delete: Rc::new(move |_, cx| {
                    crate::hooks::revoke_message(
                        jid_del.clone(),
                        active_id_del.clone(),
                        was_from_me,
                        cx,
                    );
                    e_del.update(cx, |v, cx| v.close_media_viewer(cx));
                }),
                on_download: Rc::new(move |_, cx| {
                    if view_once {
                        return;
                    }
                    let bytes_opt = stores::timeline(cx)
                        .read(cx)
                        .downloaded_media_for(&active_id_dl);
                    if let Some(bytes) = bytes_opt {
                        let ext = if is_video {
                            "mp4"
                        } else if let Some(mime) =
                            crate::platform::picker::image_mime_from_bytes(&bytes)
                        {
                            match mime {
                                "image/png" => "png",
                                "image/webp" => "webp",
                                "image/gif" => "gif",
                                _ => "jpg",
                            }
                        } else {
                            "jpg"
                        };
                        let name = format!("oxidezap-{}.{ext}", active_id_dl);
                        let fut = crate::platform::download::save_with_dialog(cx, &name, bytes);
                        cx.spawn(async move |_cx| match fut.await {
                            Ok(Some(_)) => {
                                log::info!("[media] saved {name}");
                            }
                            Ok(None) => {}
                            Err(err) => {
                                log::warn!("[media] save failed: {err}");
                            }
                        })
                        .detach();
                    } else if let Some(dl) = dl_opt.clone() {
                        crate::hooks::enqueue_media_priority(active_id_dl.clone(), dl, cx);
                    }
                }),
                on_toggle_caption: Rc::new(move |_, cx| {
                    e_cap_toggle.update(cx, |v, cx| {
                        v.caption_expanded = !v.caption_expanded;
                        cx.notify();
                    });
                }),
                on_collapse_caption: Rc::new(move |_, cx| {
                    e_cap_col.update(cx, |v, cx| {
                        if v.caption_expanded {
                            v.caption_expanded = false;
                            cx.notify();
                        }
                    });
                }),
            };

            Some(media_viewer::render_media_viewer(mv_props, mv_cb, window, cx).into_any_element())
        });

        let drop_jid = jid.clone();
        let main_pane = div()
            .id("chat-view-main")
            .flex_1()
            .h_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .bg(theme.canvas)
            .flex()
            .flex_col()
            .when(writable, |pane| pane.drag_over::<gpui::ExternalPaths>(|s, _, _, cx| {
                s.border_2().border_color(cx.theme().primary)
            })
            .on_drop::<gpui::ExternalPaths>(move |paths, _, cx| {
                let list = paths.paths().to_vec();
                let jid_send = drop_jid.clone();
                cx.spawn(async move |cx| {
                    let chosen = cx
                        .background_spawn(async move { crate::platform::drop::read_paths(list) })
                        .await;
                    if let Ok(chosen) = chosen
                        && !chosen.files.is_empty()
                    {
                        cx.update(|cx| {
                            crate::hooks::send_picked_files(jid_send, chosen.files, None, cx);
                        });
                    }
                })
                .detach();
            }))
            .child(header)
            .when_some(select_bar, |el, bar| el.child(bar))
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .w_full()
                    .child(wallpaper_el)
                    // Painted under the scroll content so a bubble's own
                    // secondary press claims first; this only sees presses
                    // on the timeline background around them.
                    .child(secondary_press(move |position, _, cx| {
                        e_bg_rclick.update(cx, |v, cx| {
                            v.pin_menu_anchor = None;
                            v.react_menu = None;
                            v.msg_menu = None;
                            let seq = v.next_seq();
                            v.bg_menu = Some((position, seq));
                            cx.notify();
                        });
                    }))
                    .child(
                        div()
                            .id("chat-timeline-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .on_scroll(cx.listener(move |this, _, _, cx| {
                                this.timeline_scrolled(&jid_scroll_prefetch, cx);
                            }))
                            .py(metrics.space_md())
                            .flex()
                            .flex_col()
                            .when(has_older, |el| {
                                el.child(
                                    div()
                                        .w_full()
                                        .py(metrics.space_sm())
                                        .flex()
                                        .justify_center()
                                        .child(
                                            Button::new(
                                                "chat-load-older",
                                                crate::tr!(LoadOlderMessages),
                                            )
                                            .secondary()
                                            .disabled(is_loading)
                                            .on_click(
                                                move |_, cx| {
                                                    crate::hooks::load_older_messages(
                                                        jid_older.clone(),
                                                        cx,
                                                    );
                                                },
                                            ),
                                        ),
                                )
                            })
                            .when(items.is_empty(), |el| {
                                let has_loaded =
                                    stores::timeline(cx).read(cx).has_loaded_chat(&jid);
                                if is_loading || !has_loaded {
                                    el.child(bubble::render_messages_ghost_loader(
                                        chat.is_group,
                                        cx,
                                    ))
                                } else if is_channel && is_channel_admin {
                                    let ch_name = display_name_for_search.clone();
                                    let e_share = this.clone();
                                    let jid_share = jid.clone();
                                    el.child(
                                        div()
                                            .w_full()
                                            .py(metrics.space_xl())
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap(metrics.space_md())
                                            .child(
                                                div()
                                                    .px(metrics.space_md())
                                                    .py(metrics.space_xxs())
                                                    .rounded_full()
                                                    .bg(theme.elevated)
                                                    .text_size(metrics.text_micro())
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.muted_foreground)
                                                    .child(crate::tr!(Today)),
                                            )
                                            .child(
                                                div()
                                                    .max_w(metrics.notice_width())
                                                    .px(metrics.space_lg())
                                                    .py(metrics.space_sm())
                                                    .rounded(theme.radius_lg)
                                                    .bg(theme.elevated)
                                                    .text_center()
                                                    .text_size(metrics.text_small())
                                                    .text_color(theme.muted_foreground)
                                                    .child(
                                                        "This channel is public and visible to anyone, including WhatsApp. There is added privacy for your profile and phone number.",
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .px(metrics.space_md())
                                                    .py(metrics.space_xs())
                                                    .rounded(theme.radius_md)
                                                    .bg(theme.elevated)
                                                    .text_size(metrics.text_small())
                                                    .text_color(theme.muted_foreground)
                                                    .child(format!(
                                                        "You created this channel, \"{ch_name}\"."
                                                    )),
                                            )
                                            .child(
                                                div()
                                                    .w_full()
                                                    .max_w(metrics.notice_width())
                                                    .p(metrics.space_xl())
                                                    .rounded(theme.radius_lg)
                                                    .bg(theme.surface)
                                                    .flex()
                                                    .flex_col()
                                                    .items_center()
                                                    .gap(metrics.space_md())
                                                    .child(
                                                        div()
                                                            .size(
                                                                metrics.avatar_call()
                                                                    + metrics.space_lg(),
                                                            )
                                                            .rounded_full()
                                                            .bg(theme.primary_soft)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .path(IconName::Camera.path())
                                                                    .size(metrics.avatar_header())
                                                                    .text_color(theme.primary),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_strong())
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .text_center()
                                                            .child(format!(
                                                                "Start growing \"{ch_name}\""
                                                            )),
                                                    )
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_small())
                                                            .text_color(theme.muted_foreground)
                                                            .text_center()
                                                            .child(
                                                                "Get started by adding an icon, description and your first update. Invite people by sharing your link.",
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .id("ch-onboard-share-link")
                                                            .px(metrics.space_xl())
                                                            .py(metrics.space_sm())
                                                            .rounded_full()
                                                            .border_1()
                                                            .border_color(theme.border)
                                                            .cursor_pointer()
                                                            .hover(|s| s.bg(theme.list_hover))
                                                            .on_click(move |_, _, cx| {
                                                                e_share.update(cx, |v, cx| {
                                                                    v.open_contact_info(
                                                                        jid_share.clone(),
                                                                        cx,
                                                                    );
                                                                    v.channel_info_sub =
                                                                        channel_info::ChannelInfoSubPage::Link;
                                                                    cx.notify();
                                                                });
                                                            })
                                                            .text_size(metrics.text_body())
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(theme.foreground)
                                                            .child("Share channel link"),
                                                    ),
                                            ),
                                    )
                                } else {
                                    el.child(
                                        div()
                                            .py(metrics.space_xxxl())
                                            .flex()
                                            .justify_center()
                                            .child(
                                                Text::new(crate::tr!(NoMessages))
                                                    .scale(TextScale::Body)
                                                    .relevancy(Relevancy::Muted),
                                            ),
                                    )
                                }
                            })
                            .children(items),
                    )
                    .child({
                        let view = this.clone();
                        let jid = jid.clone();
                        CustomScrollbar::vertical("chat-timeline-scrollbar",self.scroll.clone())
                            .on_scroll(move |cx|view.update(cx, |v,cx|v.timeline_scrolled(&jid,cx)))
                    })
                    .when(show_scroll_bottom, |el| {
                        el.child(
                            div()
                                .id("chat-scroll-bottom")
                                .absolute()
                                .bottom(metrics.space_md())
                                .right(metrics.space_xl())
                                .size(metrics.avatar_header())
                                .rounded_full()
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border_subtle)
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .on_click(move |_, _, cx| {
                                    scroll_bottom_btn.scroll_to_bottom();
                                    scroll_bottom_notify.update(cx, |v, cx| {
                                        v.resume_reading = false;
                                        v.pinned_to_bottom = true;
                                        cx.notify();
                                    });
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::ChevronDown.path())
                                        .size(metrics.icon_media())
                                        .text_color(theme.muted_foreground),
                                ),
                        )
                    }),
            )
            .when(writable, |el| {
                el.child(
                    div()
                        .debug_selector(|| "chat-composer".into())
                        .relative()
                        .flex_shrink_0()
                        .w_full()
                        .when(self.attach_menu_open, |wrap| {
                            let e_att = this.clone();
                            let j_att = jid.clone();
                            wrap.child(
                                deferred(
                                    div()
                                        .absolute()
                                        .bottom(gpui::relative(1.))
                                        .left(metrics.space_lg())
                                        .child(render_attach_menu(
                                            Rc::new(move |action, _, cx| {
                                                e_att.update(cx, |v, cx| {
                                                    v.handle_attach_action(
                                                        action,
                                                        j_att.clone(),
                                                        cx,
                                                    );
                                                });
                                            }),
                                            cx,
                                        )),
                                )
                                .with_priority(32),
                            )
                        })
                        .when(self.picker_open, |wrap| {
                            let e_tab = this.clone();
                            let e_cat = this.clone();
                            let e_em = this.clone();
                            let e_stab = this.clone();
                            let e_send = this.clone();
                            let e_new = this.clone();
                            let j_send = jid.clone();
                            let j_new = jid.clone();
                            let pack_view = this.clone();
                            let pack_chat = jid.clone();
                            let pk_cb = PickerCallbacks {
                                reacting: false,
                                on_send_pack_sticker: Rc::new(move |bytes, _, cx| {
                                    pack_view.update(cx, |v, cx| v.send_pack_sticker(pack_chat.clone(), bytes, cx));
                                }),
                                on_select_tab: Rc::new(move |tab, _, cx| {
                                    e_tab.update(cx, |v, cx| {
                                        v.picker_tab = tab;
                                        if tab == PickerTab::Stickers {
                                            sticker_pack_modal::select_tab(v.sticker_tab, cx);
                                        }
                                        cx.notify();
                                    });
                                }),
                                on_select_emoji_cat: Rc::new(move |cat, _, cx| {
                                    e_cat.update(cx, |v, cx| {
                                        v.emoji_category = cat;
                                        cx.notify();
                                    });
                                }),
                                on_insert_emoji: Rc::new(move |em, _, cx| {
                                    e_em.update(cx, |v, cx| {
                                        v.composer_input.update(cx, |i, cx| {
                                            let next = format!("{}{em}", i.value());
                                            i.set_value(next, cx);
                                        });
                                        cx.notify();
                                    });
                                }),
                                on_select_sticker_tab: Rc::new(move |st, _, cx| {
                                    e_stab.update(cx, |v, cx| {
                                        v.sticker_tab = st;
                                        sticker_pack_modal::select_tab(st, cx);
                                        cx.notify();
                                    });
                                }),
                                on_send_sticker: Rc::new(move |sticker, _, cx| {
                                    crate::hooks::send_picker_sticker(
                                        j_send.clone(),
                                        sticker,
                                        cx,
                                    );
                                    e_send.update(cx, |v, cx| {
                                        v.picker_open = false;
                                        cx.notify();
                                    });
                                }),
                                on_new_sticker: Rc::new(move |_, cx| {
                                    e_new.update(cx, |v, cx| {
                                        v.picker_open = false;
                                        v.handle_attach_action(
                                            AttachAction::NewSticker,
                                            j_new.clone(),
                                            cx,
                                        );
                                    });
                                }),
                            };
                            wrap.child(
                                deferred(
                                    div()
                                        .absolute()
                                        .bottom(gpui::relative(1.))
                                        .left(metrics.space_lg())
                                        .child(render_picker_popover(
                                            self.picker_tab,
                                            self.emoji_category,
                                            self.sticker_tab,
                                            self.picker_search_input.clone(),
                                            &self.picker_scroll,
                                            pk_cb,
                                            // Size against the visible area,
                                            // not the layout viewport: with
                                            // the keyboard open the panel
                                            // must fit above the composer
                                            // inside what is actually seen.
                                            gpui::Size {
                                                width: window.fully_visible_bounds().size.width,
                                                height: window.fully_visible_bounds().size.height
                                                    - metrics.composer_height_mobile(),
                                            },
                                            cx,
                                        )),
                                )
                                .with_priority(32),
                            )
                        })
                        .child(render_composer(
                            self.composer_input.clone(),
                            has_text,
                            self.can_schedule(&jid, cx),
                            reply_target.as_ref(),
                            self.attach_menu_open,
                            self.picker_open,
                            VoiceBarProps {
                                mode: self.rec_mode,
                                elapsed_secs: self.rec_elapsed_secs,
                                bars: &self.rec_bars,
                                view_once: self.rec_view_once,
                                preview_playing: self.rec_preview_playing,
                            },
                            composer_cb,
                            cx,
                        )),
                )
            })
            .when(!writable && chat.is_group && !is_channel, |el| {
                let pending = stores::chats(cx).read(cx).chat_info_for(&jid).is_none();
                el.child(div().w_full().flex_shrink_0().text_center()
                    .text_color(theme.muted_foreground).text_size(metrics.text_secondary()).py(metrics.space_md())
                    .child(if pending { crate::tr!(Loading) } else { crate::tr!(AdminsOnlyPosting) }))
            })
            .when_some(self.voice_error.clone(), |el, error| {
                let dismiss = this.clone();
                el.child(div()
                    .w_full().flex_shrink_0().flex().items_center()
                    .bg(theme.elevated).p(metrics.space_sm()).gap(metrics.space_sm())
                    .child(div().flex_1().min_w(Pixels::ZERO)
                        .text_size(metrics.text_small()).text_color(theme.foreground)
                        .child(error.clone()))
                    .child(Button::new("copy-voice-error", crate::tr!(CopyText))
                        .secondary()
                        .on_click(move |_, cx| cx.write_to_clipboard(ClipboardItem::new_string(error.clone()))))
                    .child(IconButton::new("close-voice-error", IconName::X)
                        .circular()
                        .on_click(move |_, cx| dismiss.update(cx, |view, cx| {
                            view.voice_error = None;
                            cx.notify();
                        }))))
            })
            .when(
                is_channel && !is_channel_following && !self.channel_privacy_banner_dismissed,
                |el| {
                    let e_learn = this.clone();
                    let e_dismiss = this.clone();
                    let jid_learn = jid.clone();
                    el.child(
                        div()
                            .id("ch-privacy-banner")
                            .w_full()
                            .px(metrics.space_lg())
                            .py(metrics.space_md())
                            .bg(theme.surface)
                            .border_t_1()
                            .border_color(theme.border_subtle)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(metrics.space_md())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(metrics.space_xs())
                                    .text_size(metrics.text_secondary())
                                    .text_color(theme.muted_foreground)
                                    .child(crate::tr!(ChannelPrivacyBanner))
                                    .child(
                                        div()
                                            .id("ch-privacy-banner-learn")
                                            .cursor_pointer()
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .hover(|s| s.text_color(theme.primary))
                                            .on_click(move |_, _, cx| {
                                                e_learn.update(cx, |v, cx| {
                                                    v.open_contact_info(jid_learn.clone(), cx);
                                                    v.channel_info_sub =
                                                        channel_info::ChannelInfoSubPage::Main;
                                                    v.channel_modal =
                                                        Some(channel_info::ChannelModal::Privacy);
                                                    cx.notify();
                                                });
                                            })
                                            .child(crate::tr!(LearnMore)),
                                    ),
                            )
                            .child(
                                IconButton::new("ch-privacy-banner-close", IconName::X)
                                    .circular()
                                    .on_click(move |_, cx| {
                                        e_dismiss.update(cx, |v, cx| {
                                            v.channel_privacy_banner_dismissed = true;
                                            cx.notify();
                                        });
                                    }),
                            ),
                    )
                },
            )
            .when_some(chat_more_overlay, |el, ov| el.child(ov))
            .when_some(community_switcher_overlay, |el, ov| el.child(ov))
            .when_some(channel_more_overlay, |el, ov| el.child(ov))
            .when_some(channel_status_overlay, |el, ov| el.child(ov))
            .when_some(reaction_popup, |el, ov| el.child(ov))
            .when_some(react_overlay, |el, ov| el.child(ov))
            .when_some(msg_overlay, |el, ov| el.child(ov))
            .when_some(bg_overlay, |el, ov| el.child(ov))
            .when_some(info_overlay, |el, ov| el.child(ov))
            .when_some(event_overlay,|el,ov|el.child(ov))
            .when_some(document_overlay, |el, ov| el.child(ov))
            .when_some(business_overlay, |el, ov| el.child(ov))
            .when_some(poll_votes_overlay, |el, ov| el.child(ov))
            .when_some(sticker_pack_overlay, |el, ov| el.child(ov))
            .when_some(self.render_schedule_modal(cx), |el, ov| el.child(ov))
            .with_animation(
                SharedString::from(format!("chat-enter-{}", self.chat_enter_seq)),
                Animation::new(Duration::from_millis(NORMAL_MS)).with_easing(ease_out_cubic),
                move |el, delta| {
                    let dx = (1.0 - delta) * slide_px;
                    el.relative().left(Pixels::from(dx)).opacity(delta)
                },
            );

        let search_drawer_panel = self.search_open.then(|| {
            let today_d = oxidezap_core::time::now_utc()
                .with_timezone(&Local)
                .date_naive();
            let q_lower = q.clone();
            let f_date = self.search_filter_date;
            let mut results: Vec<search_messages::SearchMessageResult> = Vec::new();
            if !q_lower.is_empty() || f_date.is_some() {
                let c_store = stores::chats(cx);
                let store = c_store.read(cx);
                for m in messages.iter().rev() {
                    if m.revoked
                        || m.view_once.is_some()
                        || m.system.is_some()
                        || m.scheduled.is_some()
                    {
                        continue;
                    }
                    let msg_date = m.timestamp.with_timezone(&Local).date_naive();
                    if let Some(target_d) = f_date
                        && msg_date != target_d
                    {
                        continue;
                    }
                    let body_text = if !m.content.trim().is_empty() {
                        m.content.clone()
                    } else if let Some(cap) = m
                        .media
                        .as_ref()
                        .and_then(|md| md.caption.as_deref())
                        .filter(|c| !c.trim().is_empty())
                    {
                        cap.to_string()
                    } else if f_date.is_some() {
                        match m.media.as_ref().map(|md| md.media_type.clone()) {
                            Some(MediaType::Image) => "Photo".to_string(),
                            Some(MediaType::Video) => "Video".to_string(),
                            Some(MediaType::Audio) => "Voice message".to_string(),
                            Some(MediaType::Sticker) => "Sticker".to_string(),
                            Some(MediaType::Document) => "Document".to_string(),
                            None => continue,
                        }
                    } else {
                        continue;
                    };
                    if !q_lower.is_empty() && !body_text.to_lowercase().contains(&q_lower) {
                        continue;
                    }
                    let diff_days = today_d.signed_duration_since(msg_date).num_days();
                    let date_label = if diff_days == 0 {
                        "Today".to_string()
                    } else if diff_days == 1 {
                        "Yesterday".to_string()
                    } else if (2..=6).contains(&diff_days) {
                        msg_date.format("%A").to_string()
                    } else {
                        msg_date.format("%d/%m/%Y").to_string()
                    };
                    let sender_prefix = (!m.is_from_me && chat.is_group).then(|| {
                        let (name, _) = store.sender_display_name(
                            &m.sender,
                            m.sender_name.as_deref(),
                            false,
                            own_jid.as_deref(),
                            own_lid.as_deref(),
                        );
                        name
                    });
                    results.push(search_messages::SearchMessageResult {
                        message_id: m.id.clone(),
                        sender_prefix,
                        is_from_me: m.is_from_me,
                        status: m.status,
                        date_label,
                        text: body_text,
                    });
                }
            }

            let e_close = this.clone();
            let e_clear_q = this.clone();
            let e_cal_tog = this.clone();
            let e_cal_close = this.clone();
            let e_prev_m = this.clone();
            let e_next_m = this.clone();
            let e_sel_d = this.clone();
            let e_clr_d = this.clone();
            let e_sel_msg = this.clone();
            let msgs_for_jump = messages.clone();
            let narrow_jump = is_narrow;

            let sm_props = search_messages::SearchMessagesProps {
                chat_name: display_name_for_search,
                query: self.search_query.clone(),
                search_input: self.search_input.clone(),
                filter_date: self.search_filter_date,
                calendar_open: self.search_calendar_open,
                calendar_year: self.search_calendar_year,
                calendar_month: self.search_calendar_month,
                results,
                scroll: self.search_scroll.clone(),
            };
            let sm_cb = search_messages::SearchMessagesCallbacks {
                on_close: Rc::new(move |_, cx| {
                    e_close.update(cx, |v, cx| {
                        v.search_open = false;
                        v.search_calendar_open = false;
                        v.search_filter_date = None;
                        v.search_query.clear();
                        v.search_input.update(cx, |i, cx| i.clear(cx));
                        cx.notify();
                    });
                }),
                on_clear_query: Rc::new(move |_, cx| {
                    e_clear_q.update(cx, |v, cx| {
                        v.search_query.clear();
                        v.search_input.update(cx, |i, cx| i.clear(cx));
                        cx.notify();
                    });
                }),
                on_toggle_calendar: Rc::new(move |_, cx| {
                    e_cal_tog.update(cx, |v, cx| {
                        v.search_calendar_open = !v.search_calendar_open;
                        cx.notify();
                    });
                }),
                on_close_calendar: Rc::new(move |_, cx| {
                    e_cal_close.update(cx, |v, cx| {
                        v.search_calendar_open = false;
                        cx.notify();
                    });
                }),
                on_prev_month: Rc::new(move |_, cx| {
                    e_prev_m.update(cx, |v, cx| {
                        if v.search_calendar_month == 1 {
                            v.search_calendar_month = 12;
                            v.search_calendar_year -= 1;
                        } else {
                            v.search_calendar_month -= 1;
                        }
                        cx.notify();
                    });
                }),
                on_next_month: Rc::new(move |_, cx| {
                    e_next_m.update(cx, |v, cx| {
                        if v.search_calendar_month == 12 {
                            v.search_calendar_month = 1;
                            v.search_calendar_year += 1;
                        } else {
                            v.search_calendar_month += 1;
                        }
                        cx.notify();
                    });
                }),
                on_select_date: Rc::new(move |date, _, cx| {
                    e_sel_d.update(cx, |v, cx| {
                        v.search_filter_date = Some(date);
                        v.search_calendar_open = false;
                        cx.notify();
                    });
                }),
                on_clear_date: Rc::new(move |_, cx| {
                    e_clr_d.update(cx, |v, cx| {
                        v.search_filter_date = None;
                        cx.notify();
                    });
                }),
                on_select_message: Rc::new(move |target_id, _, cx| {
                    e_sel_msg.update(cx, |v, cx| {
                        if let Some(idx) = msgs_for_jump.iter().position(|m| m.id == target_id) {
                            let max_y = f32::from(v.scroll.max_offset().y).max(0.0);
                            let ratio = if msgs_for_jump.len() > 1 {
                                (idx as f32) / ((msgs_for_jump.len() - 1) as f32)
                            } else {
                                0.0
                            };
                            v.scroll.set_offset(point(
                                v.scroll.offset().x,
                                Pixels::from(-ratio * max_y),
                            ));
                        }
                        if narrow_jump {
                            v.search_open = false;
                        }
                        cx.notify();
                    });
                }),
            };

            search_messages::render_search_messages_panel(sm_props, sm_cb, cx)
        });

        let drawer_seq = if contact_info_panel.is_some() {
            self.contact_info_seq
        } else {
            self.search_drawer_seq
        };
        let right_drawer: Option<gpui::AnyElement> = contact_info_panel
            .map(|p| p.into_any_element())
            .or_else(|| search_drawer_panel.map(|p| p.into_any_element()));
        let has_right_drawer = right_drawer.is_some();
        let contact_info_w = metrics
            .modal_max_width()
            .min(metrics.sidebar_width() + metrics.space_xxl());
        let sidebar_w = if is_narrow {
            Pixels::ZERO
        } else {
            stores::ui(cx)
                .read(cx)
                .effective_sidebar_width(viewport.width, metrics)
        };
        let chat_col_w =
            f32::from(viewport.width) - f32::from(metrics.nav_rail_width()) - f32::from(sidebar_w);
        let drawer_takes_over = has_right_drawer
            && (is_narrow
                || chat_col_w
                    < f32::from(stores::UiStore::chat_pane_min_width(metrics) + contact_info_w));

        let out = div()
            .id("chat-view")
            .relative()
            .flex_1()
            .h_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .flex()
            .flex_row()
            .child(if drawer_takes_over {
                div()
                    .flex_1()
                    .h_full()
                    .min_w(Pixels::ZERO)
                    .children(right_drawer)
                    .with_animation(
                        SharedString::from(format!("ci-enter-{drawer_seq}")),
                        Animation::new(Duration::from_millis(NORMAL_MS))
                            .with_easing(ease_out_cubic),
                        move |el, delta| {
                            let dx = (1.0 - delta) * slide_px;
                            el.relative().left(Pixels::from(dx)).opacity(delta)
                        },
                    )
                    .into_any_element()
            } else {
                div()
                    .flex_1()
                    .h_full()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .flex_row()
                    .child(main_pane)
                    .when_some(right_drawer, |row, p| {
                        row.child(
                            div()
                                .w(contact_info_w)
                                .flex_shrink_0()
                                .h_full()
                                .child(p)
                                .with_animation(
                                    SharedString::from(format!("ci-enter-{drawer_seq}")),
                                    Animation::new(Duration::from_millis(NORMAL_MS))
                                        .with_easing(ease_out_cubic),
                                    move |el, delta| {
                                        let dx = (1.0 - delta) * slide_px;
                                        el.relative().left(Pixels::from(dx)).opacity(delta)
                                    },
                                ),
                        )
                    })
                    .into_any_element()
            })
            .when_some(toast_overlay, |el, ov| el.child(ov))
            .when_some(media_viewer_overlay, |el, ov| el.child(ov))
            .into_any_element();
        if (displayed_album_child.is_some()
            || (self.media_viewer_msg_id.is_some()
                && self.viewport_read_task.is_none()
                && !self.gallery_reads.is_empty()))
            && crate::hooks::attention::chat_visible(&jid, cx)
        {
            let target = this.downgrade();
            cx.defer(move |cx| {
                let _ = target.update(cx, |view, cx| {
                    if stores::session(cx).read(cx).active_account() != account
                        || !crate::hooks::attention::chat_visible(&jid, cx)
                    {
                        return;
                    }
                    if let Some(key) = displayed_album_child
                        && !view.gallery_reads.contains(&key)
                    {
                        view.gallery_reads.push(key);
                    }
                    view.submit_visible_reads(jid, Vec::new(), false, cx);
                });
            });
        }
        let t_end = wacore::time::Instant::now();
        let total_ms = t_end
            .saturating_duration_since(t_render_start)
            .as_secs_f64()
            * 1000.0;
        if total_ms > 16.0 {
            let overlays_ms = t_end
                .saturating_duration_since(t_overlays_start)
                .as_secs_f64()
                * 1000.0;
            log::warn!(
                "[perf:chatview] total={total_ms:.1}ms hdr={hdr_ms:.1}ms loop={loop_ms:.1}ms(n={msg_rendered_count}) overlays={overlays_ms:.1}ms"
            );
        }
        out
    }
}

#[cfg(test)]
mod composer_tests {
    use super::*;
    use oxidezap_core::fixtures;

    #[cfg(unix)]
    #[gpui::test]
    fn album_gallery_reads_only_the_displayed_child(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        use oxidezap_ipc::{ClientRequest, Request};
        use std::io::{BufRead as _, BufReader};

        let path = std::env::temp_dir().join(format!("oxi-album-read-{}.sock", std::process::id()));
        let listener = std::os::unix::net::UnixListener::bind(&path).unwrap();
        let endpoint = oxidezap_ipc::Endpoint::connect_at(&path).unwrap();
        let (peer, _) = listener.accept().unwrap();
        std::fs::remove_file(path).unwrap();
        peer.set_nonblocking(true).unwrap();
        let (_, writer) = endpoint.split().unwrap();
        let jid = fixtures::PEER;
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::session(cx).update(cx, |s, cx| {
                s.set_client(Some(
                    crate::session::Session::with_test_writer(writer).into(),
                ));
                s.set_app_state(oxidezap_core::AppState::Connected, cx);
            });
            stores::chats(cx).update(cx, |s, cx| {
                s.set_test_chats(vec![fixtures::chat(jid, 6)], cx);
                s.select_chat(Some(jid.into()), cx);
            });
            let mut header = fixtures::message("album", jid, "");
            header.is_read = true;
            header.album = Some(oxidezap_core::AlbumContent {
                parent_album_id: None,
                expected_image_count: 6,
                expected_video_count: 0,
            });
            let rows = ["one", "two", "three", "four", "five", "six"]
                .into_iter()
                .enumerate()
                .map(|(index, id)| {
                    let mut row = fixtures::message(id, jid, "");
                    row.timestamp = fixtures::at(index as i64 + 1);
                    let bytes = stores::generate_qr_png(id).unwrap();
                    crate::utils::predecode_photo_buffer_sync(&bytes);
                    row.media = Some(fixtures::image(bytes));
                    row.album = Some(oxidezap_core::AlbumContent {
                        parent_album_id: Some("album".into()),
                        expected_image_count: 0,
                        expected_video_count: 0,
                    });
                    row
                })
                .collect::<Vec<_>>();
            let rows = std::iter::once(header).chain(rows).collect();
            stores::timeline(cx).update(cx, |s, cx| s.set_test_messages(jid, rows, cx));
        });
        let window = cx.open_window(size(px(717.), px(786.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        window
            .update(cx, |v, _, cx| {
                cx.global_mut::<crate::hooks::HooksRuntime>().focused = true;
                v.open_media_viewer("five".into(), cx);
            })
            .unwrap();
        cx.run_until_parked();

        let mut reader = BufReader::new(peer);
        let mut line = String::new();
        reader.read_line(&mut line).expect("displayed album read");
        let request: Request = serde_json::from_str(&line).unwrap();
        assert_eq!(
            request.request,
            ClientRequest::MarkVisibleRead {
                jid: jid.into(),
                messages: vec![oxidezap_core::VisibleMessage {
                    id: "five".into(),
                    sender: jid.into(),
                }],
            }
        );
        window
            .update(cx, |v, _, cx| {
                assert!(v.step_gallery(media_viewer::GalleryStep::Next, cx));
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |v, _, _| {
                assert!(v.viewport_read_task.is_some());
                assert_eq!(
                    v.gallery_reads
                        .iter()
                        .map(|key| key.id.as_str())
                        .collect::<Vec<_>>(),
                    ["five", "six"]
                );
            })
            .unwrap();
        line.clear();
        assert_eq!(
            reader.read_line(&mut line).unwrap_err().kind(),
            std::io::ErrorKind::WouldBlock
        );
    }

    #[gpui::test]
    fn chat_gallery_arrows_skip_revoked_rows_and_stop_at_album_edges(
        cx: &mut gpui::TestAppContext,
    ) {
        use media_viewer::GalleryStep::{Next, Previous};
        let view = cx.update(|cx| {
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            let jid = fixtures::PEER;
            stores::chats(cx).update(cx, |chats, cx| {
                chats.set_test_chats(vec![fixtures::chat(jid, 0)], cx);
                chats.select_chat(Some(jid.into()), cx);
            });
            let mut rows = Vec::new();
            for id in ["one", "gone", "two", "outside"] {
                let mut item = fixtures::message(id, jid, "");
                item.media = Some(fixtures::image(stores::generate_qr_png(id).unwrap()));
                if id != "outside" {
                    item.album = Some(oxidezap_core::AlbumContent {
                        parent_album_id: Some("album".into()),
                        expected_image_count: 0,
                        expected_video_count: 0,
                    });
                }
                if id == "gone" {
                    item.mark_revoked();
                }
                rows.push(item);
            }
            stores::timeline(cx).update(cx, |s, cx| s.set_test_messages(jid, rows, cx));
            cx.new(ChatView::new)
        });
        view.update(cx, |v, cx| {
            v.sync_composer(cx);
            assert!(!v.step_gallery(Next, cx));
            v.open_media_viewer("one".into(), cx);
            assert!(v.step_gallery(Next, cx));
            assert_eq!(v.media_viewer_msg_id.as_deref(), Some("two"));
            let seq = v.media_viewer_seq;
            assert!(v.step_gallery(Next, cx));
            assert_eq!(v.media_viewer_seq, seq);
            assert!(v.step_gallery(Previous, cx));
            assert_eq!(v.media_viewer_msg_id.as_deref(), Some("one"));
            v.close_media_viewer(cx);
            assert!(!v.step_gallery(Previous, cx));
        });
    }

    #[test]
    #[ignore = "requires a headless WGPU adapter"]
    fn quick_reactions_paint_each_bundled_emoji_in_deferred_menu() {
        use gpui::{px, size};
        use std::sync::Arc;
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
                "Geist",
            )),
            Arc::new(crate::assets::Assets),
            || Ok(Some(Box::new(gpui_wgpu::WgpuHeadlessRenderer::new()?))),
        );
        cx.update(|cx| {
            cx.text_system()
                .add_fonts(vec![std::borrow::Cow::Borrowed(
                    include_bytes!("../../../assets/fonts/geist/Geist-Regular.ttf").as_slice(),
                )])
                .unwrap();
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(
                    fixtures::PEER,
                    vec![fixtures::message(
                        "sample",
                        fixtures::PEER,
                        "*hello 👍* friend",
                    )],
                    cx,
                );
            });
        });
        let window = cx
            .open_window(size(px(800.), px(650.)), |_, cx| cx.new(ChatView::new))
            .unwrap();
        cx.run_until_parked();
        for context in [true, false] {
            cx.update(|cx| {
                window
                    .update(cx, |v, _, cx| {
                        let menu = ("sample".into(), point(px(200.), px(135.)), 1);
                        v.msg_menu = context.then_some(menu.clone());
                        v.react_menu = (!context).then_some(menu);
                        cx.notify();
                    })
                    .unwrap()
            });
            cx.run_until_parked();
            cx.advance_clock(Duration::from_millis(350));
            cx.update_window(*window, |_, w, _| w.refresh()).unwrap();
            cx.run_until_parked();
            let pixels = cx.capture_screenshot(*window).unwrap();
            let metrics = cx.update(|cx| cx.product().metrics);
            let scale = pixels.width() as f32 / 800.;
            let mixed = pixels
                .enumerate_pixels()
                .filter(|(x, y, p)| {
                    (*x as f32) < 180. * scale
                        && (100. * scale..250. * scale).contains(&(*y as f32))
                        && p[0].abs_diff(p[2]) > 70
                })
                .count();
            assert!(mixed > 10, "emoji inside formatted message was blank");
            let side = f32::from(metrics.avatar_inline());
            for (idx, emoji) in QUICK_REACTIONS.into_iter().enumerate() {
                let x = 200. + f32::from(metrics.space_xs()) + idx as f32 * side;
                let y = 135. + f32::from(metrics.space_xxs());
                let colored = image::imageops::crop_imm(
                    &pixels,
                    (x * scale) as u32,
                    (y * scale) as u32,
                    (side * scale) as u32,
                    (side * scale) as u32,
                )
                .to_image()
                .pixels()
                .filter(|p| p[0].abs_diff(p[2]) > 40)
                .count();
                assert!(colored > 10, "{emoji} was blank in context={context}");
            }
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn conversation_menus_preserve_timeline_bounds(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        let jid = fixtures::GROUP;
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                let mut subgroup = fixtures::chat(jid, 0);
                subgroup.group_hierarchy = Some(oxidezap_core::GroupHierarchy::Subgroup {
                    parent_jid: "100@g.us".into(),
                    kind: oxidezap_core::SubgroupKind::Regular,
                });
                let mut parent = fixtures::chat("100@g.us", 0);
                parent.group_hierarchy = Some(oxidezap_core::GroupHierarchy::Community);
                c.set_test_chats(vec![parent, subgroup], cx);
                c.select_chat(Some(jid.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(jid.into(), cx);
                tl.set_test_messages(jid, vec![fixtures::message("a", jid, "hi")], cx);
            });
        });
        let handle = cx.open_window(size(px(717.), px(786.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let scroll = handle
            .update(&mut visual, |v, _, _| v.scroll.clone())
            .unwrap();
        let before = scroll.bounds().size;
        assert!(before.height > px(400.));
        let trigger = visual.debug_bounds("chat-hdr-more").unwrap();
        visual.simulate_click(trigger.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-hdr-more-panel").is_some());
        assert_eq!(scroll.bounds().size, before);
        let mute = visual.debug_bounds("chat-menu-mute-sub").unwrap();
        visual.simulate_click(mute.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-menu-mute-panel").is_some());
        assert_eq!(scroll.bounds().size, before);
        visual.simulate_click(point(px(30.), px(300.)), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-hdr-more-panel").is_none());
        assert_eq!(scroll.bounds().size, before);
        let switcher = visual.debug_bounds("chat-hdr-comm-switcher").unwrap();
        visual.simulate_click(switcher.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("comm-switcher-panel").is_some());
        assert_eq!(scroll.bounds().size, before);
        visual.simulate_click(point(px(30.), px(300.)), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("comm-switcher-panel").is_none());
        let point = scroll.bounds().center();
        visual.simulate_mouse_down(point, MouseButton::Right, gpui::Modifiers::default());
        visual.simulate_mouse_up(point, MouseButton::Right, gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-bg-menu-panel").is_some());
        assert_eq!(scroll.bounds().size, before);
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn both_sticker_tabs_draw_only_visible_rows(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            let items: Vec<_> = (1..=120)
                .map(|i| stores::stickers::tests::sample_sticker(&i.to_string(), i))
                .collect();
            stores::stickers(cx).update(cx, |st, cx| {
                st.apply_stickers(true, items.clone(), cx);
                st.apply_stickers(false, items, cx);
            });
        });
        let handle = cx.open_window(size(px(1050.), px(750.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        for tab in [StickerTab::Favorites, StickerTab::Recent] {
            handle
                .update(&mut visual, |v, _, cx| {
                    v.sync_composer(cx);
                    v.picker_open = true;
                    v.picker_tab = PickerTab::Stickers;
                    v.sticker_tab = tab;
                    cx.notify();
                })
                .unwrap();
            visual.run_until_parked();
            assert!(visual.debug_bounds("sticker-cell-0").is_some());
            assert!(visual.debug_bounds("sticker-cell-119").is_none());
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn seek_error_stops_the_soundtrack_but_not_a_voice_preview(cx: &mut gpui::TestAppContext) {
        use tokio::sync::oneshot::error::TryRecvError;
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.video_player.play();
            v.sync_video_tick(cx);
            // A pending completion lets the test observe stop() without a sound card.
            let mut soundtrack = v.audio_player.on_complete();
            v.video_player.set_error("seek rejected".into());
            v.sync_video_tick(cx);
            v.sync_video_audio();
            assert!(v.video_tick_task.is_none());
            assert_eq!(soundtrack.try_recv(), Err(TryRecvError::Closed));

            v.rec_preview_playing = true;
            let mut preview = v.audio_player.on_complete();
            v.sync_video_tick(cx);
            v.sync_video_audio();
            assert_eq!(preview.try_recv(), Err(TryRecvError::Empty));
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn repaint_keeps_the_newest_posters_when_the_window_exceeds_capacity(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        let count = stores::timeline::MAX_VIDEO_POSTERS;
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            let rows = (0..=count)
                .map(|i| {
                    let mut msg = fixtures::message(&i.to_string(), fixtures::PEER, "");
                    let mut media = fixtures::media(MediaType::Video);
                    media.cache_key = Some(i.to_string());
                    msg.media = Some(media);
                    msg
                })
                .collect();
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, rows, cx);
                tl.apply_video_downloaded(
                    "0".into(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
                for i in (1..=count).rev() {
                    tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("cached"), cx);
                }
            });
        });
        let _window = cx.open_window(size(px(800.), px(600.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let tl = stores::timeline(cx);
            assert!(tl.read(cx).video_poster_for(&count.to_string()).is_some());
            assert!(tl.read(cx).needs_video_poster("0"));
            tl.update(cx, |tl, cx| {
                tl.apply_message_revoked(fixtures::PEER, "1", None, cx);
                let mut msg = fixtures::message("next", fixtures::PEER, "");
                let mut media = fixtures::media(MediaType::Video);
                media.cache_key = Some("next".into());
                msg.media = Some(media);
                tl.apply_message_received(fixtures::PEER.into(), msg, cx);
                let token = tl.mark_video_poster_requested("next");
                tl.finish_video_poster("next".into(), token, None, cx);
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("0")
                    .is_some()
            )
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn gallery_outside_the_window_reserves_a_slot_before_extraction(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        use stores::timeline::{AUTO_DOWNLOAD_WINDOW, MAX_VIDEO_POSTERS};
        let first = AUTO_DOWNLOAD_WINDOW + 1 - MAX_VIDEO_POSTERS;
        let missing = first.to_string();
        let before = cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                let rows = (0..=AUTO_DOWNLOAD_WINDOW)
                    .map(|i| {
                        let mut msg = fixtures::message(&i.to_string(), fixtures::PEER, "");
                        if i == 0 || i >= first {
                            msg.media = Some(fixtures::media(MediaType::Video));
                        }
                        msg
                    })
                    .collect();
                tl.set_test_messages(fixtures::PEER, rows, cx);
                tl.note_video_opened("0");
                tl.apply_video_poster("0".into(), gpui::ImageSource::from("gallery"), cx);
                for i in first + 1..=AUTO_DOWNLOAD_WINDOW {
                    tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("ready"), cx);
                }
                tl.apply_video_downloaded(
                    missing.clone(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
                tl.retry_video_posters(cx);
                tl.request_sequence()
            })
        });
        let _window = cx.open_window(size(px(800.), px(600.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let store = stores::timeline(cx);
            assert_eq!(store.read(cx).request_sequence(), before);
            assert!(
                store.read(cx).needs_video_poster(&missing),
                "decoded and immediately evicted"
            );
            store.update(cx, |tl, cx| {
                tl.apply_message_revoked(fixtures::PEER, "0", None, cx)
            });
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for(&missing)
                    .is_some()
            )
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn older_gallery_video_recovers_after_losing_its_downloaded_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        verify_gallery_refill(cx, false);
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn gallery_album_video_recovers_after_losing_its_preview(cx: &mut gpui::TestAppContext) {
        verify_gallery_refill(cx, true);
    }

    #[cfg(not(target_family = "wasm"))]
    fn verify_gallery_refill(cx: &mut gpui::TestAppContext, album_child: bool) {
        use gpui::{px, size};
        let preview =
            std::sync::Arc::new(stores::generate_qr_png("older downloaded preview").unwrap());
        crate::utils::predecode_photo_buffer_sync(&preview);
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                let mut rows: Vec<_> = (0..=stores::timeline::AUTO_DOWNLOAD_WINDOW)
                    .map(|i| fixtures::message(&i.to_string(), fixtures::PEER, ""))
                    .collect();
                rows[0].media = Some(fixtures::media(MediaType::Video));
                if album_child {
                    rows[0].album = Some(oxidezap_core::AlbumContent {
                        expected_image_count: 0,
                        expected_video_count: 0,
                        parent_album_id: Some("1".into()),
                    });
                }
                tl.set_test_messages(fixtures::PEER, rows, cx);
                tl.note_video_opened("0");
                tl.apply_video_downloaded(
                    "0".into(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
                tl.apply_media_downloaded("0".into(), preview, cx);
            });
        });
        let _window = cx.open_window(size(px(800.), px(600.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                assert!(tl.video_poster_for("0").is_none());
                for i in 0..40 {
                    tl.apply_media_downloaded(
                        format!("photo-{i}"),
                        std::sync::Arc::new(vec![1]),
                        cx,
                    );
                }
                assert!(tl.downloaded_media_for("0").is_none());
            })
        });
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("0")
                    .is_some()
            )
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn redundant_cached_posters_leave_room_for_a_video_without_a_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        let count = stores::timeline::MAX_VIDEO_POSTERS;
        let preview = std::sync::Arc::new(stores::generate_qr_png("actual-preview").unwrap());
        crate::utils::predecode_photo_buffer_sync(&preview);
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            let rows = (0..=count)
                .map(|i| {
                    let mut msg = fixtures::message(&i.to_string(), fixtures::PEER, "");
                    let mut media = fixtures::media(MediaType::Video);
                    if i > 0 {
                        media.data = preview.clone();
                        media.data_is_preview = true;
                    }
                    msg.media = Some(media);
                    msg
                })
                .collect();
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, rows, cx);
                tl.apply_video_downloaded(
                    "0".into(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
                for i in (1..=count).rev() {
                    tl.apply_video_poster(i.to_string(), gpui::ImageSource::from("cached"), cx);
                }
            });
        });
        let _window = cx.open_window(size(px(800.), px(600.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            let tl = stores::timeline(cx);
            assert!(tl.read(cx).video_poster_for("0").is_some());
            assert_eq!(tl.read(cx).memory_stats().video_posters, count);
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn album_children_and_existing_previews_do_not_consume_poster_slots(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            let preview = std::sync::Arc::new(stores::generate_qr_png("preview").unwrap());
            let rows = (0..16)
                .map(|i| {
                    let mut msg = fixtures::message(&i.to_string(), fixtures::PEER, "");
                    let mut media = fixtures::media(MediaType::Video);
                    if i > 7 {
                        msg.album = Some(oxidezap_core::AlbumContent {
                            expected_image_count: 0,
                            expected_video_count: 0,
                            parent_album_id: Some("album".into()),
                        });
                    } else if i > 0 {
                        media.data = preview.clone();
                        media.data_is_preview = true;
                    }
                    msg.media = Some(media);
                    msg
                })
                .collect();
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, rows, cx);
                tl.apply_video_downloaded(
                    "0".into(),
                    std::sync::Arc::new(crate::video::synthetic_video()),
                    cx,
                );
            });
        });
        let _window = cx.open_window(size(px(800.), px(600.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("0")
                    .is_some()
            )
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    async fn unsupported_codec_does_not_reject_a_good_cache_entry(cx: &mut gpui::TestAppContext) {
        let mut bytes = crate::video::synthetic_video();
        let pos = bytes.windows(4).rposition(|b| b == b"avc1").unwrap();
        bytes[pos..pos + 4].copy_from_slice(b"zzzz");
        let bytes = std::sync::Arc::new(bytes);
        let mut downloads = 0;
        let result = crate::hooks::media_queue::decode_video_sources(
            &mut cx.to_async(),
            |_, _| true,
            None,
            async |_| Some(("cached".into(), bytes.clone())),
            async || None,
            async |_, _| {
                downloads += 1;
                Ok(bytes.clone())
            },
        )
        .await;
        assert!(result.is_err());
        assert_eq!(downloads, 0);
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    async fn damaged_local_video_retries_the_download_once(cx: &mut gpui::TestAppContext) {
        let valid = std::sync::Arc::new(crate::video::synthetic_video());
        let broken = std::sync::Arc::new(valid[..20].to_vec());
        assert_eq!(&broken[4..8], b"ftyp");
        for eager in [false, true] {
            let mut downloads = 0;
            let mut stages = Vec::new();
            let (decoder, bytes) = crate::hooks::media_queue::decode_video_sources(
                &mut cx.to_async(),
                |_, stage| {
                    stages.push(stage);
                    true
                },
                eager.then(|| broken.clone()),
                async |_| Some(("damaged".into(), broken.clone())),
                async || None,
                async |_, rejected| {
                    assert_eq!(rejected.as_deref(), Some("damaged"));
                    downloads += 1;
                    Ok(valid.clone())
                },
            )
            .await
            .unwrap();
            assert_eq!(downloads, 1);
            use crate::video::LoadStage::{Decoding, Fetching};
            let expected = [Decoding, Fetching, Decoding, Fetching, Fetching, Decoding];
            assert_eq!(stages, expected[usize::from(!eager)..]);
            assert!(std::sync::Arc::ptr_eq(&bytes, &valid));
            assert_eq!(decoder.current_frame().unwrap().index, 0);
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    async fn valid_local_sources_never_download_and_a_miss_rejects_no_key(
        cx: &mut gpui::TestAppContext,
    ) {
        let valid = std::sync::Arc::new(crate::video::synthetic_video());
        for eager in [false, true] {
            let (_, bytes) = crate::hooks::media_queue::decode_video_sources(
                &mut cx.to_async(),
                |_, _| true,
                eager.then(|| valid.clone()),
                async |_| {
                    assert!(!eager);
                    Some(("valid".into(), valid.clone()))
                },
                async || None,
                async |_, _| panic!("downloaded a playable local video"),
            )
            .await
            .unwrap();
            assert!(std::sync::Arc::ptr_eq(&valid, &bytes));
        }
        let broken = std::sync::Arc::new(valid[..20].to_vec());
        let (_, bytes) = crate::hooks::media_queue::decode_video_sources(
            &mut cx.to_async(),
            |_, _| true,
            [broken, valid.clone()],
            async |_| panic!("refilled before checking the inline copy"),
            async || None,
            async |_, _| panic!("downloaded despite a playable inline copy"),
        )
        .await
        .unwrap();
        assert!(std::sync::Arc::ptr_eq(&bytes, &valid));
        let failure = crate::hooks::media_queue::decode_video_sources(
            &mut cx.to_async(),
            |_, _| true,
            None,
            async |_| None,
            async || None,
            async |_, rejected| {
                assert!(rejected.is_none());
                Ok(std::sync::Arc::new(vec![0; 20]))
            },
        )
        .await;
        assert!(failure.is_err());
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn opening_an_album_video_reuses_the_downloaded_file(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            let mut video = fixtures::message("clip", fixtures::PEER, "");
            video.album = Some(oxidezap_core::AlbumContent {
                expected_image_count: 0,
                expected_video_count: 0,
                parent_album_id: Some("album".into()),
            });
            video.media = Some(fixtures::media(MediaType::Video));
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, vec![video], cx);
                let mut clip = crate::video::synthetic_video();
                clip[8..12].copy_from_slice(b"iso8");
                tl.apply_media_downloaded("clip".into(), std::sync::Arc::new(clip), cx);
                let row = tl.media_message(fixtures::PEER, "clip").unwrap();
                assert!(
                    tl.video_sources("clip", row.media.as_ref().unwrap())
                        .next()
                        .is_some()
                );
            });
        });
        view.update(cx, |v, cx| {
            v.open_media_viewer("clip".into(), cx);
            v.rec_preview_playing = true;
        });
        cx.run_until_parked();
        cx.update(|cx| {
            let v = view.read(cx);
            assert_eq!(v.media_viewer_msg_id.as_deref(), Some("clip"));
            assert!(
                v.video_player.has_frame(),
                "{:?} {:?}",
                v.video_player.state(),
                v.video_player.error()
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn closing_during_decode_keeps_only_the_poster(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        let bytes = std::sync::Arc::new(crate::video::synthetic_video());
        let weak = std::sync::Arc::downgrade(&bytes);
        let closed = std::rc::Rc::new(std::cell::Cell::new(false));
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            stores::timeline(cx).update(cx, |t, cx| {
                t.open_chat(fixtures::PEER.into(), cx);
                let mut rows = Vec::new();
                for i in 0..=stores::timeline::MAX_VIDEO_POSTERS {
                    let id = if i == 0 { "clip".into() } else { i.to_string() };
                    let mut video = fixtures::message(&id, fixtures::PEER, "");
                    video.media = Some(fixtures::media(MediaType::Video));
                    rows.push(video);
                    if i > 0 {
                        t.apply_video_poster(id, gpui::ImageSource::from("cached"), cx);
                    }
                }
                t.set_test_messages(fixtures::PEER, rows, cx);
                t.apply_video_downloaded("clip".into(), bytes, cx);
            });
            let observed = closed.clone();
            cx.observe(&view, move |view, cx| {
                if view.read(cx).video_player.state() == crate::video::VideoPlayerState::Decoding {
                    observed.set(true);
                    view.update(cx, |v, cx| v.close_media_viewer(cx));
                }
            })
            .detach();
        });
        view.update(cx, |v, cx| v.open_media_viewer("clip".into(), cx));
        cx.run_until_parked();
        assert!(closed.get());
        cx.update(|cx| {
            assert!(view.read(cx).media_viewer_msg_id.is_none());
            assert!(weak.upgrade().is_none());
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("clip")
                    .is_some()
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    async fn gallery_gets_the_poster_before_playback_can_advance(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        let bytes = std::sync::Arc::new(crate::video::synthetic_video());
        let decoder = crate::video::build_decoder(&mut cx.to_async(), bytes)
            .await
            .unwrap();
        assert_eq!(decoder.current_frame().map(|f| f.index), Some(0));
        view.update(cx, |v, cx| {
            v.media_viewer_msg_id = Some("clip".into());
            v.video_player.load(decoder);
            v.video_loaded(cx);
            assert!(v.video_player.state().is_playing());
            v.seek_video(0.75, cx);
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("clip")
                    .is_some()
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn a_later_picture_cannot_replace_the_gallery_poster(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            v.media_viewer_msg_id = Some("clip".into());
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.cache_video_poster(cx);
            let timeline = stores::timeline(cx);
            let Some(gpui::ImageSource::Custom(opening)) =
                timeline.read(cx).video_poster_for("clip")
            else {
                panic!("missing opening poster");
            };
            v.video_player.seek_fraction(0.5);
            v.cache_video_poster(cx);
            let Some(gpui::ImageSource::Custom(after_seek)) =
                timeline.read(cx).video_poster_for("clip")
            else {
                panic!("poster was removed");
            };
            assert!(std::sync::Arc::ptr_eq(&opening, &after_seek));
            v.media_viewer_msg_id = Some("empty".into());
            v.cache_video_poster(cx);
            assert!(timeline.read(cx).video_poster_for("empty").is_none());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn paused_pip_collects_the_poster_without_interrupting_the_preview(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            v.media_viewer_msg_id = Some("pip".into());
            v.video_pip = true;
            v.rec_preview_playing = true;
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.video_player.withhold_first_frame();
            v.video_loaded(cx);
            assert!(v.video_player.state().is_paused());
            assert!(v.video_tick_task.is_some());
            assert!(!v.tick_video(cx));
            assert!(v.video_tick_task.is_none());
            assert!(v.video_player.has_frame());
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .video_poster_for("pip")
                    .is_some()
            );
            assert!(v.video_player.state().is_paused());
            assert!(v.rec_preview_playing);
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn changing_video_speed_retires_the_old_soundtrack(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.video_player.play();
            let mut old = v.audio_player.on_complete();
            v.cycle_video_speed(cx);
            assert_eq!(v.video_player.speed(), 1.5);
            assert_eq!(
                old.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            );
            v.video_player.pause();
            let mut paused = v.audio_player.on_complete();
            v.cycle_video_speed(cx);
            assert!(v.video_player.state().is_paused());
            assert_eq!(
                paused.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Closed)
            );
            v.rec_preview_playing = true;
            let mut voice = v.audio_player.on_complete();
            v.cycle_video_speed(cx);
            assert_eq!(
                voice.try_recv(),
                Err(tokio::sync::oneshot::error::TryRecvError::Empty)
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn video_controls_retire_a_composer_preview_before_reusing_audio(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.video_player.play();
            v.rec_preview_playing = true;
            v.cycle_video_speed(cx);
            assert!(!v.rec_preview_playing);
            v.rec_preview_playing = true;
            v.seek_video(0.25, cx);
            assert!(!v.rec_preview_playing);
            v.rec_preview_playing = true;
            v.video_muted = true;
            v.toggle_video_mute(cx);
            assert!(!v.rec_preview_playing);
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn resuming_a_muted_video_retires_the_preview_but_keeps_the_draft(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            let clip = crate::video::synthetic_video();
            v.video_player
                .load(crate::video::StreamingVideoDecoder::new(&clip).unwrap());
            v.video_muted = true;
            v.rec_mode = VoiceRecordMode::Paused;
            v.rec_preview_playing = true;
            v.toggle_video_playback(cx);
            assert!(v.video_player.state().is_playing());
            assert!(!v.rec_preview_playing);
            assert!(v.rec_mode == VoiceRecordMode::Paused);
        });
    }

    #[gpui::test]
    fn moving_to_a_photo_releases_the_previous_video(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            let mut photo = fixtures::message("photo", fixtures::PEER, "");
            photo.media = Some(fixtures::media(MediaType::Image));
            let mut video = fixtures::message("video", fixtures::PEER, "");
            video.media = Some(fixtures::media(MediaType::Video));
            stores::timeline(cx).update(cx, |t, cx| {
                t.set_test_messages(fixtures::PEER, vec![video, photo], cx)
            });
        });
        view.update(cx, |v, cx| {
            let timeline = stores::timeline(cx);
            v.open_media_viewer("video".into(), cx);
            v.video_player.set_speed(1.5);
            timeline.update(cx, |t, cx| {
                t.apply_video_downloaded("video".into(), std::sync::Arc::new(vec![1]), cx)
            });
            v.open_media_viewer("photo".into(), cx);
            v.close_media_viewer(cx);
            assert!(timeline.read(cx).downloaded_video_for("video").is_none());
            assert_eq!(v.video_player.speed(), 1.5);
        });
    }

    #[gpui::test]
    fn conversation_opens_at_the_unread_boundary(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        let jid = fixtures::PEER;
        let rows = (0..32)
            .map(|index| {
                let mut row = fixtures::message(
                    &format!("row-{index}"),
                    jid,
                    "A visible row in the timeline",
                );
                row.timestamp = fixtures::at(index);
                row.is_read = index < 8;
                row
            })
            .collect();
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(jid, 24)], cx);
                c.select_chat(Some(jid.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| tl.set_test_messages(jid, rows, cx));
        });
        let window = cx.open_window(size(px(717.), px(786.)), |_, cx| ChatView::new(cx));
        cx.run_until_parked();
        window
            .update(cx, |v, _, _| {
                let shown = history_scroll::visible_items(&v.scroll, 1..=32);
                assert_eq!(shown.first().copied(), Some(9));
                assert!(!shown.contains(&32));
                assert!(!v.pinned_to_bottom);
            })
            .unwrap();
    }

    #[gpui::test]
    fn page_keys_follow_the_visible_timeline_and_respect_dialogs(cx: &mut gpui::TestAppContext) {
        let jid = "123@newsletter";
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
            cx.global_mut::<crate::hooks::HooksRuntime>().focused = true;
            stores::chats(cx).update(cx, |s, cx| {
                s.set_test_chats(vec![fixtures::chat(jid, 0)], cx);
                s.select_chat(Some(jid.into()), cx);
            });
            stores::nav(cx).update(cx, |n, cx| n.open_page(stores::NavPage::Channels, cx));
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            v.last_chat_jid = Some(jid.into());
            assert!(!crate::hooks::attention::visible(jid, cx));
            assert!(v.page_history(false, cx));
            stores::nav(cx).update(cx, |n, cx| n.open_page(stores::NavPage::Chats, cx));
            v.info_msg_id = Some("one".into());
            assert!(!v.page_history(true, cx));
            v.info_msg_id = None;
            v.poll_votes_msg_id = Some("two".into());
            assert!(!v.page_history(false, cx));
            v.poll_votes_msg_id = None;
            v.sticker_pack_msg_id = Some("three".into());
            assert!(!v.page_history(false, cx));
        });
    }

    #[gpui::test]
    fn reply_dialog_never_submits_a_focused_chat_draft(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            v.sync_composer(cx);
            v.composer_input
                .update(cx, |i, cx| i.set_value("draft", cx));
            v.interact(
                fixtures::PEER.into(),
                "question".into(),
                interactive_modals::Interaction::Show(interactive_modals::Panel::Question),
                cx,
            );
            assert!(v.business_dialog.is_some());
            v.submit_text("draft".into(), v.composer_input.clone(), cx);
            assert_eq!(v.composer_input.read(cx).value(), "draft");
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .messages_for(fixtures::PEER)
                    .is_empty()
            );
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn composer_follows_selection_and_group_permissions_without_stealing_focus(
        cx: &mut gpui::TestAppContext,
    ) {
        use gpui::{px, size};
        use oxidezap_core::{ChatInfo, GroupSettings};
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            let mut group = fixtures::chat(fixtures::GROUP, 0);
            group.is_group = true;
            stores::chats(cx).update(cx, |chats, cx| {
                chats.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0), group], cx);
                chats.select_chat(Some(fixtures::PEER.into()), cx);
            });
        });
        let window = cx.open_window(size(px(1050.), px(750.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        window
            .update(&mut visual, |v, w, cx| {
                assert!(v.composer_input.read(cx).is_focused(w));
                w.blur(cx);
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
        window
            .update(&mut visual, |v, w, cx| {
                assert!(!v.composer_input.read(cx).is_focused(w));
                stores::chats(cx).update(cx, |s, cx| {
                    s.apply_chat_info(
                        ChatInfo {
                            jid: fixtures::GROUP.into(),
                            group: Some(Box::new(GroupSettings {
                                announcement: true,
                                ..Default::default()
                            })),
                            ..Default::default()
                        },
                        cx,
                    );
                    s.select_chat(Some(fixtures::GROUP.into()), cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-composer").is_none());
        window
            .update(&mut visual, |v, w, cx| {
                assert!(!v.composer_input.read(cx).is_focused(w));
                v.composer_input
                    .update(cx, |i, cx| i.set_value("draft", cx));
                v.submit_text("draft".into(), v.composer_input.clone(), cx);
                assert_eq!(v.composer_input.read(cx).value(), "draft");
                assert!(
                    stores::timeline(cx)
                        .read(cx)
                        .messages_for(fixtures::GROUP)
                        .is_empty()
                );
                stores::chats(cx).update(cx, |s, cx| {
                    s.apply_chat_info(
                        ChatInfo {
                            jid: fixtures::GROUP.into(),
                            group: Some(Box::new(GroupSettings {
                                announcement: true,
                                own_admin: true,
                                ..Default::default()
                            })),
                            ..Default::default()
                        },
                        cx,
                    )
                });
            })
            .unwrap();
        visual.run_until_parked();
        assert!(visual.debug_bounds("chat-composer").is_some());
        window
            .update(&mut visual, |v, w, cx| {
                assert!(v.composer_input.read(cx).is_focused(w))
            })
            .unwrap();
    }

    #[gpui::test]
    fn group_info_uses_the_roster_and_metadata_not_recent_sender_labels(
        cx: &mut gpui::TestAppContext,
    ) {
        use oxidezap_core::{ChatInfo, GroupMember, GroupRoster, GroupSettings};
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
            let chats = stores::chats(cx);
            chats.update(cx, |s, cx| {
                let mut chat = fixtures::chat(fixtures::GROUP, 0);
                chat.is_group = true;
                chat.participants.insert("444@lid".into(), "admin".into());
                s.set_test_chats(vec![chat], cx);
                let members = [("123@lid", true), ("222@lid", false)]
                    .into_iter()
                    .map(|(jid, is_self)| GroupMember {
                        jid: jid.into(),
                        name: Some("Taylor".into()),
                        is_self,
                    })
                    .collect();
                s.apply_group_roster(
                    GroupRoster {
                        jid: fixtures::GROUP.into(),
                        members,
                    },
                    cx,
                );
                s.apply_chat_info(
                    ChatInfo {
                        jid: fixtures::GROUP.into(),
                        participant_count: Some(30),
                        description: Some("Group description".into()),
                        group: Some(Box::new(GroupSettings {
                            admins: ["222@lid".to_string()].into(),
                            ..Default::default()
                        })),
                        ..Default::default()
                    },
                    cx,
                );
            });
            let members = group_info::members(chats.read(cx), fixtures::GROUP, None, None, cx);
            assert_eq!(members.len(), 2);
            assert!(members[0].is_self && !members[0].is_admin);
            assert!(members[1].is_admin && !members[1].is_self);
            assert_eq!(members[1].display_name, "~ Taylor");
        });
    }

    #[gpui::test]
    fn ringing_never_submits_a_focused_draft(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            stores::calls(cx).update(cx, |s, _| {
                s.calls.set_incoming(oxidezap_core::IncomingCall {
                    call_id: "incoming".into(),
                    caller_name: "Caller".into(),
                    caller_jid: fixtures::PEER.into(),
                    is_video: false,
                    is_offline: false,
                    received_at: fixtures::at(0),
                });
            });
        });
        view.update(cx, |v, cx| {
            v.composer_input
                .update(cx, |i, cx| i.set_value("draft", cx));
            v.submit_text("draft".into(), v.composer_input.clone(), cx);
            assert_eq!(v.composer_input.read(cx).value(), "draft");
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .messages_for(fixtures::PEER)
                    .is_empty()
            );
        });
    }

    #[gpui::test]
    fn removal_dismisses_open_media(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            let mut photo = fixtures::message("photo", fixtures::PEER, "");
            photo.media = Some(fixtures::media(MediaType::Image));
            stores::timeline(cx).update(cx, |s, cx| {
                s.set_test_messages(fixtures::PEER, vec![photo], cx)
            });
        });
        view.update(cx, |v, cx| v.open_media_viewer("photo".into(), cx));
        cx.update(|cx| {
            assert!(stores::nav(cx).read(cx).viewer_open());
            stores::timeline(cx)
                .update(cx, |s, cx| s.set_test_messages(fixtures::PEER, vec![], cx));
        });
        view.read_with(cx, |v, cx| {
            assert!(v.media_viewer_msg_id.is_none());
            assert!(!stores::nav(cx).read(cx).viewer_open());
        });
        view.update(cx, |v, cx| {
            v.open_media_viewer("photo".into(), cx);
            assert!(v.media_viewer_msg_id.is_none());
            assert!(!stores::nav(cx).read(cx).viewer_open());
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn a_failed_voice_decode_clears_loading_and_reports_the_error(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
            stores::timeline(cx).update(cx, |timeline, cx| {
                timeline.apply_audio_downloaded(
                    "bad".into(),
                    std::sync::Arc::new(vec![1, 2, 3]),
                    cx,
                );
            });
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| v.toggle_voice_message("bad".into(), cx));
        cx.run_until_parked();
        view.update(cx, |v, _| {
            assert!(v.voice_error.is_some());
            assert!(v.voice_msg_id.is_none() && v.voice_downloading_id.is_none());
        });
    }

    #[tokio::test]
    async fn voice_download_reports_daemon_and_transport_details() {
        let declined = crate::session::Failure::permanent("attachment expired");
        assert!(
            voice_download::<()>(Ok(Err(declined)))
                .unwrap_err()
                .contains("attachment expired")
        );
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        drop(tx);
        let error = rx.await.unwrap_err();
        let detail = error.to_string();
        assert!(
            voice_download::<()>(Err(error))
                .unwrap_err()
                .contains(&detail)
        );
    }

    #[gpui::test]
    fn failed_voice_playback_retains_the_complete_error_until_dismissed(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        view.update(cx, |v, cx| {
            let detail = oxidezap_audio::PlayerError::StreamError(
                "Failed to build audio client (test endpoint)".into(),
            )
            .to_string();
            v.voice_msg_id = Some("voice".into());
            v.voice_downloading_id = v.voice_msg_id.clone();
            v.voice_failed(detail.clone(), cx);
            assert_eq!(v.voice_error.as_deref(), Some(detail.as_str()));
            assert!(v.voice_msg_id.is_none() && v.voice_downloading_id.is_none());
            v.stop_voice_playback();
            assert!(v.voice_error.is_none());
        });
    }

    #[gpui::test]
    fn chat_switch_isolates_drafts_and_discards_paused_audio(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        let select = |jid: &str, cx: &mut gpui::TestAppContext| {
            cx.update(|cx| {
                stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(jid.into()), cx))
            });
        };
        select(fixtures::PEER, cx);
        view.update(cx, |v, cx| {
            v.composer_input
                .update(cx, |input, cx| input.set_value("first", cx));
            v.rec_mode = VoiceRecordMode::Paused;
            v.rec_prior_samples.resize(4, Default::default());
        });
        select(fixtures::GROUP, cx);
        view.read_with(cx, |v, cx| {
            assert!(v.composer_input.read(cx).value().is_empty());
            assert!(v.rec_prior_samples.is_empty());
            assert!(v.rec_mode == VoiceRecordMode::Idle);
        });
        select(fixtures::PEER, cx);
        view.read_with(cx, |v, cx| {
            assert_eq!(v.composer_input.read(cx).value(), "first")
        });
    }
}
