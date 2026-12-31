//! Rich, responsive message bubbles, date dividers, system notices, quoted replies,
//! borderless stickers, sticker reactions (`webp:` thumbnails), channel forwarded cards,
//! grouped album grids, sticker pack cards, contact cards, interactive live poll cards,
//! hover actions, right-click triggers, and overlapping reaction pills.

use std::rc::Rc;
use std::time::Duration;

use chrono::{DateTime, Local, NaiveDate, Utc};
use gpui::{
    Animation, AnimationExt as _, App, FontWeight, ImageSource, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, Pixels, Point, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, div, img,
    prelude::FluentBuilder as _, relative, svg,
};
use oxidezap_core::{ChatMessage, DownloadableMedia, MediaType, MessageStatus, SystemNotice};

use super::rich_text::render_rich_message_body;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Avatar, Divider, IconName, Spinner, secondary_press};

pub struct VoicePlaybackState {
    pub is_playing: bool,
    pub is_active: bool,
    pub is_downloading: bool,
    pub progress: f32,
    pub elapsed_secs: u32,
    pub speed: f32,
}

pub struct BubbleProps {
    pub message: std::sync::Arc<ChatMessage>,
    pub is_group: bool,
    pub is_channel: bool,
    pub is_first_in_run: bool,
    pub sender_label: String,
    pub sender_phone: Option<String>,
    pub sender_avatar: Option<ImageSource>,
    pub media_image: Option<ImageSource>,
    pub is_downloading_media: bool,
    pub has_full_media: bool,
    pub sticker_sound: Option<gpui::AnyElement>,
    pub voice_state: Option<VoicePlaybackState>,
    pub voice_avatar: Option<ImageSource>,
    pub quote_speaker: Option<String>,
    pub select_mode: bool,
    pub selected: bool,
    pub bubble_max_w: Pixels,
    pub(super) album: Option<super::album::Preview>,
    pub poll_voter_avatars: Vec<Vec<ImageSource>>,
}

pub struct BubbleCallbacks {
    pub on_quick_react: Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App)>,
    pub on_open_menu: Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App)>,
    pub on_reaction_details: Rc<dyn Fn(String, Point<Pixels>, &mut Window, &mut App)>,
    pub on_toggle_select: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_document: super::document::Callback,
    pub on_download_media: Rc<dyn Fn(String, DownloadableMedia, &mut Window, &mut App)>,
    pub on_open_media: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_voice_toggle: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_voice_cycle_speed: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_voice_seek: Rc<dyn Fn(String, f32, &mut Window, &mut App)>,
    pub on_open_channel: Rc<dyn Fn(&oxidezap_core::ForwardedChannel, &mut Window, &mut App)>,
    pub on_open_contact: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_open_contact_info: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_copy_phone: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_save_contact: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_vote_poll: Rc<dyn Fn(String, Vec<u32>, &mut Window, &mut App)>,
    pub on_event: super::event_card::EventAction,
    pub on_business: super::interactive_modals::Callback,
    pub on_view_poll_votes: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_view_sticker_pack: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

pub fn format_msg_time(ts: DateTime<Utc>) -> String {
    ts.with_timezone(&Local).format("%H:%M").to_string()
}

pub fn format_media_duration(secs: u32) -> String {
    if secs >= 3600 {
        format!("{}:{:02}:{:02}", secs / 3600, (secs % 3600) / 60, secs % 60)
    } else {
        format!("{}:{:02}", secs / 60, secs % 60)
    }
}

const VOICE_BAR_COUNT: usize = 32;

fn sample_voice_bars(waveform: Option<&[u8]>) -> [f32; VOICE_BAR_COUNT] {
    let mut out = [0.35_f32; VOICE_BAR_COUNT];
    if let Some(raw) = waveform
        && !raw.is_empty()
    {
        for (i, slot) in out.iter_mut().enumerate() {
            let start = i * raw.len() / VOICE_BAR_COUNT;
            let end = (((i + 1) * raw.len()) / VOICE_BAR_COUNT).max(start + 1);
            let slice = &raw[start..end.min(raw.len())];
            let avg = slice.iter().map(|&b| f32::from(b)).sum::<f32>() / slice.len() as f32;
            *slot = (avg / 100.0).clamp(0.14, 1.0);
        }
    } else {
        // Gentle deterministic wave fallback when WhatsApp omits the envelope.
        for (i, slot) in out.iter_mut().enumerate() {
            let x = i as f32 * 0.65;
            *slot = (0.38 + 0.34 * x.sin().abs() + 0.16 * (x * 2.1).cos()).clamp(0.16, 0.96);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn render_voice_bubble_body(
    msg_id: &str,
    sender_label: &str,
    avatar_src: Option<ImageSource>,
    waveform: Option<&[u8]>,
    duration_secs: Option<u32>,
    voice_state: Option<&VoicePlaybackState>,
    bubble_bg: gpui::Hsla,
    bubble_fg: gpui::Hsla,
    meta_fg: gpui::Hsla,
    time_str: String,
    starred: bool,
    tick_el: Option<gpui::AnyElement>,
    on_toggle: Rc<dyn Fn(String, &mut Window, &mut App)>,
    on_cycle_speed: Rc<dyn Fn(String, &mut Window, &mut App)>,
    on_seek: Rc<dyn Fn(String, f32, &mut Window, &mut App)>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let is_playing = voice_state.is_some_and(|v| v.is_playing);
    let is_active = voice_state.is_some_and(|v| v.is_active);
    let is_downloading = voice_state.is_some_and(|v| v.is_downloading);
    let progress = voice_state
        .map(|v| v.progress.clamp(0.0, 1.0))
        .unwrap_or(0.0);
    let speed = voice_state.map(|v| v.speed).unwrap_or(1.0);
    let shown_secs = if is_active {
        voice_state.map(|v| v.elapsed_secs).unwrap_or(0)
    } else {
        duration_secs.unwrap_or(0)
    };

    let speed_label = if (speed - speed.round()).abs() < 0.05 {
        format!("{:.0}×", speed.round())
    } else {
        format!("{:.1}×", speed)
    };

    let av_slot_w = metrics.avatar_row();
    let mic_badge_sz = metrics.space_xl();
    let mic_icon_sz = Pixels::from(f32::from(metrics.icon_micro()).round());
    let play_sz = metrics.icon_button();
    let play_icon_sz = Pixels::from(f32::from(metrics.icon_small()).round());
    let wave_h = metrics.space_xxl();
    let bar_w = metrics.bar_thin();
    let dot_sz = metrics.space_md();
    let mid_speed = msg_id.to_string();
    let mid_play = msg_id.to_string();

    let left_slot = if is_playing {
        div()
            .w(av_slot_w)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id(SharedString::from(format!("voice-speed-{mid_speed}")))
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(theme.scrim)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.88))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| on_cycle_speed(mid_speed.clone(), w, cx))
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_micro())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary_foreground)
                    .child(speed_label),
            )
            .into_any_element()
    } else {
        let mut av = Avatar::from_name(sender_label);
        if avatar_src.is_some() {
            av = av.photo(avatar_src);
        }
        div()
            .relative()
            .w(av_slot_w)
            .h(av_slot_w)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .child(av)
            .child(
                div()
                    .absolute()
                    .bottom(Pixels::ZERO)
                    .right(Pixels::ZERO)
                    .size(mic_badge_sz)
                    .rounded_full()
                    .bg(bubble_bg)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Mic.path())
                            .size(mic_icon_sz)
                            .text_color(theme.primary),
                    ),
            )
            .into_any_element()
    };

    let play_btn = div()
        .id(SharedString::from(format!("voice-play-{mid_play}")))
        .size(play_sz)
        .flex_shrink_0()
        .rounded_full()
        .when(!is_playing, |el| {
            el.border_1().border_color(bubble_fg.opacity(0.45))
        })
        .cursor_pointer()
        .hover(|s| s.bg(bubble_fg.opacity(0.1)))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, w, cx| on_toggle(mid_play.clone(), w, cx))
        .flex()
        .items_center()
        .justify_center()
        .child(if is_downloading {
            div()
                .text_size(metrics.text_micro())
                .font_weight(FontWeight::MEDIUM)
                .text_color(bubble_fg)
                .child("…")
                .into_any_element()
        } else {
            svg()
                .path(if is_playing {
                    IconName::Pause.path()
                } else {
                    IconName::Play.path()
                })
                .size(play_icon_sz)
                .text_color(bubble_fg)
                .into_any_element()
        });

    let bars = sample_voice_bars(waveform);
    let playhead_idx = ((progress * (VOICE_BAR_COUNT.saturating_sub(1)) as f32).round() as usize)
        .min(VOICE_BAR_COUNT.saturating_sub(1));

    let waveform_strip = div()
        .w_full()
        .h(wave_h)
        .flex()
        .flex_row()
        .items_center()
        .justify_between()
        .children(bars.into_iter().enumerate().map(|(idx, amp)| {
            let frac = (idx as f32) / (VOICE_BAR_COUNT.saturating_sub(1) as f32);
            let played = is_active && frac <= progress;
            let is_head = idx == playhead_idx;
            let bh = (amp * f32::from(wave_h)).max(3.0);
            let mid_seek = msg_id.to_string();
            let on_s = on_seek.clone();

            div()
                .id(SharedString::from(format!("voice-bar-{mid_seek}-{idx}")))
                .relative()
                .h_full()
                .flex_1()
                .cursor_pointer()
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| on_s(mid_seek.clone(), frac, w, cx))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .w(bar_w)
                        .h(Pixels::from(bh))
                        .rounded_full()
                        .bg(if played {
                            bubble_fg
                        } else {
                            bubble_fg.opacity(0.32)
                        }),
                )
                .when(is_head, |el| {
                    el.child(div().absolute().size(dot_sz).rounded_full().bg(bubble_fg))
                })
        }));

    div()
        .w(metrics.sidebar_width_min() + metrics.space_xxl())
        .max_w_full()
        .pt(metrics.space_xxs())
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .child(left_slot)
        .child(play_btn)
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(waveform_strip)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .font_family(theme.mono_font_family.clone())
                                .text_size(metrics.text_micro())
                                .text_color(meta_fg)
                                .child(format_media_duration(shown_secs)),
                        )
                        .child(render_meta_row(time_str, starred, tick_el, meta_fg, cx)),
                ),
        )
        .into_any_element()
}

pub fn render_messages_ghost_loader(is_group: bool, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let bar_bg = theme.border_subtle.opacity(0.65);
    let bubble_bg = theme.elevated.opacity(0.85);
    let row_specs: [(bool, f32, bool); 6] = [
        (false, 220.0, true),
        (true, 150.0, false),
        (false, 270.0, true),
        (true, 210.0, true),
        (false, 180.0, false),
        (true, 240.0, true),
    ];

    div()
        .id("chat-ghost-loader")
        .w_full()
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .px(metrics.space_xl())
        .py(metrics.space_lg())
        .child(
            div().w_full().flex().justify_center().child(
                div()
                    .w(metrics.space_xxl() + metrics.space_xxl())
                    .h(metrics.space_xl())
                    .rounded_full()
                    .bg(bubble_bg),
            ),
        )
        .children(row_specs.into_iter().map(|(from_me, width_px, two_lines)| {
            div()
                .w_full()
                .flex()
                .items_start()
                .when(from_me, |el| el.justify_end())
                .when(!from_me, |el| el.justify_start())
                .gap(metrics.space_md())
                .when(is_group && !from_me, |el| {
                    el.child(
                        div()
                            .size(metrics.avatar_header())
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(bubble_bg),
                    )
                })
                .child(
                    div()
                        .w(Pixels::from(width_px))
                        .p(metrics.space_md())
                        .rounded(theme.radius_lg)
                        .bg(bubble_bg)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .w_full()
                                .h(metrics.space_md())
                                .rounded_full()
                                .bg(bar_bg),
                        )
                        .when(two_lines, |el| {
                            el.child(
                                div()
                                    .w(Pixels::from(width_px * 0.62))
                                    .h(metrics.space_md())
                                    .rounded_full()
                                    .bg(bar_bg),
                            )
                        }),
                )
        }))
        .with_animation(
            "chat-ghost-pulse",
            Animation::new(Duration::from_millis(900)).repeat(),
            |el, delta| {
                // Smooth breathing pulse between 0.45 and 0.95 opacity.
                let wave = if delta < 0.5 {
                    delta * 2.0
                } else {
                    (1.0 - delta) * 2.0
                };
                el.opacity(0.45 + wave * 0.50)
            },
        )
        .into_any_element()
}

pub fn render_date_divider(date: NaiveDate, today: NaiveDate, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let label = if date == today {
        "Today".to_string()
    } else if date.succ_opt() == Some(today) {
        "Yesterday".to_string()
    } else {
        date.format("%d %B %Y").to_string()
    };

    div()
        .w_full()
        .flex_shrink_0()
        .py(metrics.space_sm())
        .flex()
        .justify_center()
        .child(
            div()
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .text_size(metrics.text_micro())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.muted_foreground)
                .child(label),
        )
        .into_any_element()
}

pub fn render_system_notice(notice: &SystemNotice, cx: &App) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let text = match notice {
        SystemNotice::Call(call) => call.summary(),
        SystemNotice::GroupChanged(desc) => desc.clone(),
        SystemNotice::GroupMembership(_) => "Group membership updated".to_string(),
    };

    div()
        .w_full()
        .flex_shrink_0()
        .py(metrics.space_xs())
        .flex()
        .justify_center()
        .child(
            div()
                .max_w(metrics.bubble_max_width_compact())
                .px(metrics.space_md())
                .py(metrics.space_xs())
                .rounded(theme.radius_sm)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .text_center()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .child(text),
        )
        .into_any_element()
}

pub(super) fn render_reaction_glyph(
    key: &str,
    message: &std::sync::Arc<ChatMessage>,
    id: String,
    size: Pixels,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    if message.reaction_stickers.contains_key(key) {
        return super::reactions::history_glyph(key, message.clone(), id, cx);
    }
    if let Some(b64) = key.strip_prefix("webp:")
        && let Some((key, src)) = crate::utils::reaction_image(b64)
    {
        return img(src)
            .id(SharedString::from(format!("{id}-{key}")))
            .size(metrics.avatar_header())
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }
    if key == "[sticker]" || key.starts_with("webp:") {
        return svg()
            .path(IconName::Sticker.path())
            .size(Pixels::from(f32::from(size).round()))
            .flex_shrink_0()
            .text_color(cx.theme().foreground)
            .into_any_element();
    }
    crate::emoji::render_inline_text(key.to_string(), size).into_any_element()
}

fn render_meta_row(
    time_str: String,
    starred: bool,
    tick_el: Option<gpui::AnyElement>,
    meta_fg: gpui::Hsla,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let micro_sz = Pixels::from(f32::from(metrics.icon_micro()).round());

    div()
        .flex()
        .items_center()
        .justify_end()
        .gap(metrics.space_xs())
        .when(starred, |el| {
            el.child(
                svg()
                    .path(IconName::Star.path())
                    .size(micro_sz)
                    .text_color(meta_fg),
            )
        })
        .child(
            div()
                .font_family(theme.mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(meta_fg)
                .child(time_str),
        )
        .when_some(tick_el, |el, t| el.child(t))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_sticker_bubble_body(
    msg_id: &str,
    media_image: Option<ImageSource>,
    downloadable: Option<DownloadableMedia>,
    time_str: String,
    starred: bool,
    tick_el: Option<gpui::AnyElement>,
    on_download: Rc<dyn Fn(String, DownloadableMedia, &mut Window, &mut App)>,
    on_open_media: Rc<dyn Fn(String, &mut Window, &mut App)>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let sticker_sz = metrics.sticker_size();
    let mid_dl = msg_id.to_string();
    let mid_open = msg_id.to_string();

    let graphic = if let Some(src) = media_image {
        div()
            .id(SharedString::from(format!("sticker-open-{mid_open}")))
            .cursor_pointer()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |_, w, cx| on_open_media(mid_open.clone(), w, cx))
            .child(
                img(src)
                    .id(SharedString::from(format!("sticker-image-{msg_id}")))
                    .size(sticker_sz)
                    .object_fit(ObjectFit::Contain),
            )
            .into_any_element()
    } else {
        div()
            .id(SharedString::from(format!("sticker-dl-{mid_dl}")))
            .size(sticker_sz)
            .rounded(theme.radius_lg)
            .bg(theme.elevated.opacity(0.6))
            .border_1()
            .border_color(theme.border_subtle)
            .when(downloadable.is_some(), |el| {
                el.cursor_pointer()
                    .hover(|s| s.border_color(theme.border_hover))
                    .on_click(move |_, w, cx| {
                        if let Some(dl) = downloadable.clone() {
                            on_download(mid_dl.clone(), dl, w, cx);
                        }
                    })
            })
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(metrics.space_xs())
            .child(
                svg()
                    .path(IconName::Sticker.path())
                    .size(metrics.avatar_header())
                    .text_color(theme.muted_foreground),
            )
            .child(
                div()
                    .text_size(metrics.text_micro())
                    .text_color(theme.muted_foreground)
                    .child(crate::tr!(StickerText)),
            )
            .into_any_element()
    };

    div()
        .flex()
        .flex_col()
        .items_end()
        .gap(metrics.space_xxs())
        .child(graphic)
        .child(
            div()
                .px(metrics.space_sm())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(theme.elevated.opacity(0.85))
                .child(render_meta_row(
                    time_str,
                    starred,
                    tick_el,
                    theme.muted_foreground,
                    cx,
                )),
        )
        .into_any_element()
}

pub fn render_message_bubble(
    props: BubbleProps,
    cb: BubbleCallbacks,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let product = cx.product();
    let metrics = product.metrics;
    let msg = props.message;
    let from_me = msg.is_from_me;
    let msg_id = msg.id.clone();

    let bubble_bg = if from_me {
        product.message_sent()
    } else {
        product.message_received()
    };
    let bubble_fg = if from_me {
        product.on_message_sent()
    } else {
        product.on_message_received()
    };
    let meta_fg = if from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };
    let tick_read_color = product.bubble_read_tick(from_me);
    let sender_color = product.speaker(&msg.sender);
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let micro_sz = Pixels::from(f32::from(metrics.icon_micro()).round());

    // A pending scheduled message has not been sent, so it carries no
    // ticks, no star, and no reactions: the clock and its reveal time in
    // the header are the whole of its status. Only our own pending rows
    // reach a bubble — a peer's are filtered out of the timeline — and
    // the projected text is the body.
    let pending_scheduled = msg.scheduled.is_some() && !msg.revoked;
    let starred_shown = msg.starred && !pending_scheduled;
    let scheduled_header = pending_scheduled.then(|| {
        let label = msg
            .scheduled
            .as_ref()
            .and_then(|s| s.scheduled_at_ms)
            .and_then(chrono::DateTime::from_timestamp_millis)
            .map(|at| {
                crate::tr!(
                    scheduled_for,
                    at.with_timezone(&Local)
                        .format("%d/%m/%Y %H:%M")
                        .to_string()
                )
            })
            .unwrap_or_else(|| crate::tr!(ScheduledMessage).to_string());
        div()
            .flex()
            .items_center()
            .gap(metrics.space_xs())
            .text_size(metrics.text_micro())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(meta_fg)
            .child(
                svg()
                    .path(IconName::Clock.path())
                    .size(micro_sz)
                    .flex_shrink_0()
                    .text_color(meta_fg),
            )
            .child(label)
    });

    let time_str = format_msg_time(msg.timestamp);
    let make_tick = || {
        (from_me && !msg.revoked && !pending_scheduled).then(|| match msg.status {
            MessageStatus::Read | MessageStatus::Played => svg()
                .path(IconName::CheckCheck.path())
                .size(micro_sz)
                .text_color(tick_read_color)
                .into_any_element(),
            MessageStatus::Delivered => svg()
                .path(IconName::CheckCheck.path())
                .size(micro_sz)
                .text_color(meta_fg)
                .into_any_element(),
            MessageStatus::Pending => svg()
                .path(IconName::Clock.path())
                .size(micro_sz)
                .text_color(meta_fg)
                .into_any_element(),
            MessageStatus::Sent => svg()
                .path(IconName::Check.path())
                .size(micro_sz)
                .text_color(meta_fg)
                .into_any_element(),
            MessageStatus::Failed => svg()
                .path(IconName::MinusCircle.path())
                .size(micro_sz)
                .text_color(theme.danger)
                .into_any_element(),
        })
    };

    let is_borderless_sticker = !msg.revoked
        && msg
            .media
            .as_ref()
            .is_some_and(|m| m.media_type == MediaType::Sticker);

    let emoji_only = (msg.view_once.is_none()
        && !pending_scheduled
        && !msg.revoked
        && msg.quoted.is_none()
        && msg.media.is_none()
        && msg.business.is_none()
        && msg.poll.is_none()
        && msg.contacts.is_empty()
        && msg.sticker_pack.is_none()
        && msg.forwarded_channel.is_none()
        && !msg.is_forwarded
        && props.album.is_none())
    .then(|| crate::emoji::emoji_only_clusters(&super::rich_text::normalize_mentions(&msg.content)))
    .flatten();

    let mut reaction_entries: Vec<(&str, usize)> = msg
        .reactions
        .iter()
        .filter(|(_, senders)| !senders.is_empty())
        .map(|(emoji, senders)| (emoji.as_str(), senders.len()))
        .collect();
    reaction_entries.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let total_reactions: usize = reaction_entries.iter().map(|(_, c)| *c).sum();

    let has_sticker_reaction = reaction_entries
        .iter()
        .take(3)
        .any(|(k, _)| k.starts_with("webp:") || msg.reaction_stickers.contains_key(*k));

    let reaction_pill = (total_reactions > 0 && !msg.revoked && !pending_scheduled).then(|| {
        let on_details = cb.on_reaction_details.clone();
        let on_details_press = cb.on_reaction_details.clone();
        let mid_press = msg_id.clone();
        let mid = msg_id.clone();
        let glyph_nodes: Vec<gpui::AnyElement> = reaction_entries
            .iter()
            .take(3)
            .map(|(k, _)| {
                render_reaction_glyph(k, &msg, format!("pill-{mid}"), metrics.text_small(), cx)
            })
            .collect();

        let animation_id = SharedString::from(format!("pill-enter-{mid}-{total_reactions}"));
        let distance = metrics.space_xs();
        div()
            .id(SharedString::from(format!("react-pill-{mid}")))
            .mt(-metrics.reaction_overlap())
            .ml(metrics.space_sm())
            .when(has_sticker_reaction, |el| el.p(metrics.space_xxs()))
            .when(!has_sticker_reaction, |el| {
                el.px(metrics.space_sm())
                    .min_h(metrics.reaction_height())
                    .py(metrics.space_xxs())
            })
            .rounded_full()
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.border_subtle)
            .cursor_pointer()
            .hover(|s| s.border_color(theme.border_hover))
            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                cx.stop_propagation();
                on_details(mid.clone(), ev.position, w, cx);
            })
            .relative()
            .child(secondary_press(move |position, w, cx| {
                on_details_press(mid_press.clone(), position, w, cx);
            }))
            .flex()
            .items_center()
            .gap(metrics.space_xxs())
            .children(glyph_nodes)
            .when(total_reactions > 1, |el| {
                el.child(
                    div()
                        .pr(metrics.space_xxs())
                        .text_size(metrics.text_micro())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted_foreground)
                        .child(total_reactions.to_string()),
                )
            })
            .with_animation(
                animation_id,
                Animation::new(Duration::from_millis(crate::widgets::FAST_MS))
                    .with_easing(crate::widgets::ease_out_cubic),
                move |el, progress| {
                    el.relative()
                        .top(distance * (1. - progress))
                        .opacity(progress)
                },
            )
    });

    let group_id = SharedString::from(format!("msg-row-{}", msg.id));
    let on_react = cb.on_quick_react.clone();
    let on_menu_btn = cb.on_open_menu.clone();
    let on_menu_rclick = cb.on_open_menu.clone();
    let mid_r = msg_id.clone();
    let mid_m = msg_id.clone();
    let mid_rc = msg_id.clone();
    let mid_sel = msg_id.clone();

    let hover_actions =
        (!props.select_mode && !pending_scheduled && msg.view_once.is_none_or(|m| m.available))
            .then(|| {
                div()
                    .opacity(0.0)
                    .group_hover(group_id.clone(), |s| s.opacity(1.0))
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .child(
                        div()
                            .id(SharedString::from(format!("msg-react-btn-{}", msg.id)))
                            .size(metrics.icon_media() + metrics.space_xs())
                            .rounded_full()
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .cursor_pointer()
                            .hover(|s| s.bg(theme.list_hover))
                            .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                cx.stop_propagation();
                                on_react(mid_r.clone(), ev.position, w, cx);
                            })
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::Smile.path())
                                    .size(micro_sz)
                                    .text_color(theme.muted_foreground),
                            ),
                    )
            });

    let make_top_right_chevron = |bg: gpui::Hsla| {
        let on_menu = on_menu_btn.clone();
        let mid = mid_m.clone();
        let gid = group_id.clone();
        let id_str = format!("msg-menu-btn-{}", msg.id);
        let hover_bg = theme.list_hover;
        let fg = theme.muted_foreground;
        (!props.select_mode).then(|| {
            div()
                .id(SharedString::from(id_str))
                .absolute()
                .top(metrics.space_xs())
                .right(if props.sticker_sound.is_some() {
                    metrics.avatar_inline() + metrics.space_sm()
                } else {
                    metrics.space_xs()
                })
                .size(metrics.icon_media())
                .rounded_full()
                .bg(bg.opacity(0.92))
                .opacity(0.0)
                .group_hover(gid, |s| s.opacity(1.0))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                    cx.stop_propagation();
                    on_menu(mid.clone(), ev.position, w, cx);
                })
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(IconName::ChevronDown.path())
                        .size(micro_sz)
                        .text_color(fg),
                )
        })
    };

    let channel = msg
        .forwarded_channel
        .as_ref()
        .filter(|_| !msg.revoked && !pending_scheduled && msg.view_once.is_none());
    let show_forwarded = channel.is_some()
        || (!msg.revoked && !pending_scheduled && !is_borderless_sticker && msg.is_forwarded);
    let forwarded_el = show_forwarded.then(|| {
        div()
            .flex()
            .items_center()
            .gap(metrics.space_xs())
            .text_size(metrics.text_micro())
            .italic()
            .text_color(meta_fg)
            .child(
                svg()
                    .path(IconName::Forward.path())
                    .size(micro_sz)
                    .text_color(meta_fg),
            )
            .child(crate::tr!(Forwarded))
    });

    let channel_name_el = channel.map(|source| {
        let title = super::forwarded_channel::title(source);
        div()
            .flex()
            .items_center()
            .min_w(Pixels::ZERO)
            .gap(metrics.space_sm())
            .py(metrics.space_xs())
            .child(
                div()
                    .size(metrics.avatar_inline())
                    .flex_shrink_0()
                    .rounded_full()
                    .bg(bubble_fg.opacity(0.09))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Megaphone.path())
                            .size(metrics.icon())
                            .text_color(bubble_fg),
                    ),
            )
            .child(
                div()
                    .min_w(Pixels::ZERO)
                    .text_size(metrics.text_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(bubble_fg)
                    .overflow_hidden()
                    .text_ellipsis()
                    .whitespace_nowrap()
                    .child(title.to_owned()),
            )
    });

    let channel_footer = channel.map(|source| {
        let source = source.clone();
        let open = cb.on_open_channel.clone();
        div()
            .w_full()
            .pt(metrics.space_xs())
            .flex()
            .flex_col()
            .gap(metrics.space_xs())
            .child(Divider::new())
            .child(
                div()
                    .debug_selector(|| "view-channel".into())
                    .id(SharedString::from(format!("btn-view-ch-{msg_id}")))
                    .w_full()
                    .py(metrics.space_sm())
                    .rounded(theme.radius_sm)
                    .when(!props.select_mode, |el| {
                        el.cursor_pointer()
                            .hover(|s| s.bg(bubble_fg.opacity(0.08)))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, w, cx| open(&source, w, cx))
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_secondary())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(bubble_fg)
                    .child(crate::tr!(ViewChannel))
                    .child(
                        svg()
                            .path(IconName::ChevronRight.path())
                            .size(metrics.icon_small())
                            .text_color(bubble_fg),
                    ),
            )
    });

    let bubble_card: gpui::AnyElement = if let Some(once) = msg.view_once {
        let open = cb.on_open_media.clone();
        let mid = msg_id.clone();
        div()
            .id(SharedString::from(format!("view-once-{mid}")))
            .relative()
            .debug_selector(move || {
                if once.available {
                    "once-card".into()
                } else {
                    "once-locked".into()
                }
            })
            .max_w(props.bubble_max_w)
            .rounded(theme.radius_lg)
            .bg(bubble_bg)
            .text_color(bubble_fg)
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .flex()
            .flex_col()
            .gap(metrics.space_xs())
            .when(!once.available, |el| el.opacity(0.62))
            .when(once.available && !props.select_mode, |el| {
                el.cursor_pointer().on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    open(mid.clone(), w, cx);
                })
            })
            .when(props.is_group && !from_me && props.is_first_in_run, |el| {
                el.child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(sender_color)
                        .child(props.sender_label.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(super::view_once::icon(bubble_fg, cx))
                    .child(
                        div()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .text_size(metrics.text_body())
                            .when(once.available, |el| {
                                el.child(div().font_weight(FontWeight::SEMIBOLD).child(
                                    match once.kind {
                                        oxidezap_core::ViewOnceKind::Text => crate::tr!(Text),
                                        oxidezap_core::ViewOnceKind::Image => crate::tr!(Photo),
                                        oxidezap_core::ViewOnceKind::Video => crate::tr!(Video),
                                        oxidezap_core::ViewOnceKind::Audio => {
                                            crate::tr!(VoiceMessage)
                                        }
                                        oxidezap_core::ViewOnceKind::Document => {
                                            crate::tr!(Document)
                                        }
                                        oxidezap_core::ViewOnceKind::Unknown => {
                                            crate::tr!(ViewOnce)
                                        }
                                    },
                                ))
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(meta_fg)
                                        .child(crate::tr!(TapToView)),
                                )
                            })
                            .when(!once.available, |el| el.child(crate::tr!(ViewOncePhone))),
                    ),
            )
            .child(render_meta_row(
                time_str,
                starred_shown,
                make_tick(),
                meta_fg,
                cx,
            ))
            .when(!props.select_mode, |el| {
                el.child(secondary_press(move |position, w, cx| {
                    on_menu_rclick(mid_rc.clone(), position, w, cx);
                }))
            })
            .into_any_element()
    } else if is_borderless_sticker {
        let dl = msg.media.as_ref().and_then(|m| m.downloadable.clone());
        let chevron = make_top_right_chevron(theme.elevated);
        div()
            .id(SharedString::from(format!("msg-card-{}", msg.id)))
            .relative()
            .when(channel.is_some(), |el| {
                el.flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .max_w(props.bubble_max_w)
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .rounded(theme.radius_lg)
                    .bg(bubble_bg)
            })
            .when_some(forwarded_el, |el, header| el.child(header))
            .when_some(channel_name_el, |el, name| el.child(name))
            .child(render_sticker_bubble_body(
                &msg_id,
                props.media_image,
                dl,
                time_str,
                starred_shown,
                make_tick(),
                cb.on_download_media.clone(),
                cb.on_open_media.clone(),
                cx,
            ))
            .when_some(props.sticker_sound, |el, sound| el.child(sound))
            .when_some(channel_footer, |el, footer| el.child(footer))
            .when_some(chevron, |el, c| el.child(c))
            .when(!props.select_mode, |el| {
                el.child(secondary_press(move |position, w, cx| {
                    on_menu_rclick(mid_rc.clone(), position, w, cx);
                }))
            })
            .into_any_element()
    } else if let Some(clusters) = emoji_only {
        let chevron = make_top_right_chevron(theme.elevated);
        div()
            .id(SharedString::from(format!("msg-card-{}", msg.id)))
            .relative()
            .flex()
            .flex_col()
            .when(from_me, |el| el.items_end())
            .when(!from_me, |el| el.items_start())
            .gap(metrics.space_xxs())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .children(
                        clusters
                            .into_iter()
                            .map(|c| crate::emoji::Artwork::new(c, metrics.avatar_row())),
                    ),
            )
            .child(
                div()
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(theme.elevated.opacity(0.85))
                    .child(render_meta_row(
                        time_str,
                        starred_shown,
                        make_tick(),
                        theme.muted_foreground,
                        cx,
                    )),
            )
            .when_some(chevron, |el, c| el.child(c))
            .when(!props.select_mode, |el| {
                el.child(secondary_press(move |position, w, cx| {
                    on_menu_rclick(mid_rc.clone(), position, w, cx);
                }))
            })
            .into_any_element()
    } else {
        let quote_el = (!msg.revoked)
            .then(|| {
                msg.quoted.as_ref().map(|q| {
                    let q_bg = product.bubble_quote_bg(from_me);
                    let q_accent = product.bubble_quote_speaker(&q.sender, from_me);
                    let q_speaker = props.quote_speaker.clone().unwrap_or_else(|| {
                        if !q.sender_name.trim().is_empty() && !q.sender_name.contains("@lid") {
                            q.sender_name.clone()
                        } else {
                            "Message".to_string()
                        }
                    });
                    let q_text = q.summary().to_string();

                    div()
                        .min_w(Pixels::ZERO)
                        .mb(metrics.space_xs())
                        .pl(metrics.space_sm())
                        .pr(metrics.space_sm())
                        .py(metrics.space_xs())
                        .rounded(theme.radius_sm)
                        .bg(q_bg)
                        .border_l_2()
                        .border_color(q_accent)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(q_accent)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(q_speaker),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(bubble_fg.opacity(0.82))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(q_text),
                        )
                })
            })
            .flatten();

        let is_poll = !msg.revoked && msg.poll.is_some();
        let is_contact = !msg.revoked && !msg.contacts.is_empty();
        let is_pack = !msg.revoked && msg.view_once.is_none() && msg.sticker_pack.is_some();

        let special_body: Option<gpui::AnyElement> = if let Some(album) = props.album {
            Some(album.render(
                props.bubble_max_w,
                from_me,
                bubble_fg,
                props.select_mode,
                &cb.on_open_media,
                cx,
            ))
        } else if let Some(pack) = msg.sticker_pack.as_ref().filter(|_| is_pack) {
            Some(
                super::sticker_pack_modal::cover(
                    pack,
                    &msg_id,
                    props.media_image.clone(),
                    props.bubble_max_w,
                    bubble_fg,
                    meta_fg,
                    cx,
                )
                .into_any_element(),
            )
        } else if is_contact {
            let contact = &msg.contacts[0];
            Some(
                div()
                    .w(props.bubble_max_w.min(metrics.sticker_pack_card_width()))
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .py(metrics.space_xs())
                    .child(Avatar::user_placeholder())
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(
                                div()
                                    .text_size(metrics.text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(bubble_fg)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .child(contact.display_name.clone()),
                            )
                            .when_some(contact.organization.clone(), |el, org| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(meta_fg)
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .child(org),
                                )
                            }),
                    )
                    .into_any_element(),
            )
        } else if let Some(event) = msg
            .event
            .as_ref()
            .filter(|_| !msg.revoked && msg.view_once.is_none())
        {
            Some(
                super::event_card::card(
                    &msg_id,
                    event,
                    props.bubble_max_w,
                    bubble_fg,
                    cb.on_event.clone(),
                    cx,
                )
                .into_any_element(),
            )
        } else if let Some(poll) = msg.poll.as_ref().filter(|_| is_poll) {
            let multi = poll.selectable_count > 1;
            let helper_text = if multi {
                crate::tr!(SelectOneOrMore)
            } else {
                crate::tr!(SelectOne)
            };
            let counts: Vec<u32> = poll
                .options
                .iter()
                .enumerate()
                .map(|(idx, _)| {
                    if let Some(ov) = poll.option_votes.get(idx) {
                        ov.count
                    } else if poll.my_votes.contains(&(idx as u32)) {
                        1
                    } else {
                        0
                    }
                })
                .collect();
            let max_votes = counts.iter().copied().max().unwrap_or(0).max(1);
            let current_selected = poll.my_votes.clone();
            let selectable_cap = poll.selectable_count as usize;
            let pid = msg_id.clone();

            let mut card = div()
                .w(props.bubble_max_w.min(metrics.sticker_pack_card_width()))
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(
                    div()
                        .text_size(metrics.text_strong())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(bubble_fg)
                        .child(poll.question.clone()),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .text_size(metrics.text_small())
                        .text_color(meta_fg)
                        .child(
                            svg()
                                .path(IconName::Check.path())
                                .size(icon_sm)
                                .text_color(meta_fg),
                        )
                        .child(helper_text),
                );

            for (idx, opt_name) in poll.options.iter().enumerate() {
                if opt_name.trim().is_empty() {
                    continue;
                }
                let is_mine = current_selected.contains(&(idx as u32));
                let opt_count = counts.get(idx).copied().unwrap_or(0);
                let fill_ratio = (opt_count as f32 / max_votes as f32).clamp(0.0, 1.0);
                let avatars: Vec<ImageSource> = props
                    .poll_voter_avatars
                    .get(idx)
                    .cloned()
                    .unwrap_or_default();
                let on_vote = cb.on_vote_poll.clone();
                let pid_opt = pid.clone();
                let sel_now = current_selected.clone();

                card = card.child(
                    div()
                        .id(SharedString::from(format!("poll-opt-{pid}-{idx}")))
                        .w_full()
                        .cursor_pointer()
                        .on_click(move |_, w, cx| {
                            let idx_u32 = idx as u32;
                            let next = if multi {
                                let mut s = sel_now.clone();
                                if let Some(pos) = s.iter().position(|x| *x == idx_u32) {
                                    s.remove(pos);
                                } else if s.len() < selectable_cap {
                                    s.push(idx_u32);
                                }
                                s
                            } else if sel_now.contains(&idx_u32) {
                                Vec::new()
                            } else {
                                vec![idx_u32]
                            };
                            if !next.is_empty() {
                                on_vote(pid_opt.clone(), next, w, cx);
                            }
                        })
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .size(metrics.checkbox_size())
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .border_1()
                                        .border_color(if is_mine {
                                            theme.primary
                                        } else {
                                            bubble_fg.opacity(0.6)
                                        })
                                        .bg(if is_mine {
                                            theme.primary
                                        } else {
                                            theme.surface.opacity(0.0)
                                        })
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .when(is_mine, |el| {
                                            el.child(
                                                svg()
                                                    .path(IconName::Check.path())
                                                    .size(micro_sz)
                                                    .text_color(theme.primary_foreground),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .text_size(metrics.text_body())
                                        .text_color(bubble_fg)
                                        .child(opt_name.clone()),
                                )
                                .when(!avatars.is_empty(), |el| {
                                    el.child(div().flex().items_center().children(
                                        avatars.into_iter().take(3).map(|av| {
                                            div()
                                                .size(metrics.checkbox_size())
                                                .rounded_full()
                                                .overflow_hidden()
                                                .border_1()
                                                .border_color(bubble_bg)
                                                .child(
                                                    img(av)
                                                        .size_full()
                                                        .object_fit(ObjectFit::Cover),
                                                )
                                        }),
                                    ))
                                })
                                .child(
                                    div()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(metrics.text_small())
                                        .font_weight(FontWeight::MEDIUM)
                                        .text_color(bubble_fg)
                                        .child(opt_count.to_string()),
                                ),
                        )
                        .child(
                            div()
                                .w_full()
                                .h(metrics.space_xs())
                                .rounded_full()
                                .bg(bubble_fg.opacity(0.16))
                                .overflow_hidden()
                                .child(div().h_full().w(relative(fill_ratio)).rounded_full().bg(
                                    if is_mine {
                                        theme.primary
                                    } else {
                                        bubble_fg.opacity(0.55)
                                    },
                                )),
                        ),
                );
            }
            Some(card.into_any_element())
        } else {
            None
        };

        let is_voice = !msg.revoked
            && msg
                .media
                .as_ref()
                .is_some_and(|m| m.media_type == MediaType::Audio);

        let media_el = (!msg.revoked && special_body.is_none())
            .then(|| {
                msg.media.as_ref().map(|media| {
                    if media.media_type == MediaType::Document {
                        return super::document::card(
                            &msg_id,
                            media,
                            props.bubble_max_w,
                            bubble_fg,
                            meta_fg,
                            cx,
                        )
                        .into_any_element();
                    }
                    if media.media_type == MediaType::Audio {
                        return render_voice_bubble_body(
                            &msg.id,
                            &props.sender_label,
                            props.voice_avatar.clone(),
                            media.waveform.as_deref().map(Vec::as_slice),
                            media.duration_secs,
                            props.voice_state.as_ref(),
                            bubble_bg,
                            bubble_fg,
                            meta_fg,
                            time_str.clone(),
                            starred_shown,
                            make_tick(),
                            cb.on_voice_toggle.clone(),
                            cb.on_voice_cycle_speed.clone(),
                            cb.on_voice_seek.clone(),
                            cx,
                        );
                    }
                    let max_w = f32::from(props.bubble_max_w - metrics.space_xl()).max(64.0);
                    let max_h = f32::from(metrics.media_max_size()).max(64.0);
                    let block_viewer_for_channel = props.is_channel && !props.has_full_media;
                    let size_label = media
                        .downloadable
                        .as_ref()
                        .map(|d| d.file_length)
                        .filter(|&s| s > 0)
                        .map(|s| {
                            if s >= 1024 * 1024 {
                                format!("{:.1} MB", s as f64 / (1024.0 * 1024.0))
                            } else {
                                format!("{} kB", (s / 1024).max(1))
                            }
                        })
                        .unwrap_or_else(|| crate::tr!(Download).to_string());

                    if media.media_type == MediaType::Video {
                        let (fw, fh) = if let (Some(w), Some(h)) = (media.width, media.height) {
                            crate::utils::scale_media_dimensions_in_bounds(w, h, max_w, max_h)
                        } else {
                            (max_w, (max_w * 0.62).min(max_h))
                        };
                        let mid_open = msg_id.clone();
                        let on_open = cb.on_open_media.clone();
                        let on_dl = cb.on_download_media.clone();
                        let dl_opt = media.downloadable.clone();
                        let mid_dl = msg_id.clone();
                        let dur_label = media
                            .duration_secs
                            .map(format_media_duration)
                            .unwrap_or_else(|| crate::tr!(Video).to_string());
                        let play_sz = metrics.avatar_header() + metrics.space_sm();
                        let play_icon_sz = Pixels::from(f32::from(metrics.space_xl()).round());
                        let badge_icon_sz = Pixels::from(f32::from(metrics.icon_micro()).round());

                        return div()
                            .id(SharedString::from(format!("video-card-{mid_open}")))
                            .relative()
                            .w(Pixels::from(fw))
                            .h(Pixels::from(fh))
                            .rounded(theme.radius_sm)
                            .overflow_hidden()
                            .mb(metrics.space_xs())
                            .bg(theme.inset)
                            .cursor_pointer()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                cx.stop_propagation();
                            })
                            .on_click(move |_, w, cx| {
                                if block_viewer_for_channel {
                                    if let Some(dl) = dl_opt.clone() {
                                        on_dl(mid_dl.clone(), dl, w, cx);
                                    }
                                } else {
                                    on_open(mid_open.clone(), w, cx);
                                }
                            })
                            .when_some(props.media_image.clone(), |el, source| {
                                el.child(img(source).size_full().object_fit(ObjectFit::Cover))
                            })
                            .when(props.media_image.is_none(), |el| {
                                el.flex().items_center().justify_center().child(
                                    svg()
                                        .path(IconName::Film.path())
                                        .size(metrics.icon_media())
                                        .text_color(theme.muted_foreground),
                                )
                            })
                            .child(
                                div()
                                    .absolute()
                                    .inset_0()
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(if props.is_downloading_media {
                                        div()
                                            .px(metrics.space_md())
                                            .py(metrics.space_xs())
                                            .rounded_full()
                                            .bg(theme.scrim)
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                Spinner::new(SharedString::from(format!(
                                                    "vid-dl-spin-{msg_id}"
                                                )))
                                                .size(badge_icon_sz)
                                                .color(theme.primary_foreground),
                                            )
                                            .child(
                                                div()
                                                    .text_size(metrics.text_micro())
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.primary_foreground)
                                                    .child(crate::tr!(Downloading)),
                                            )
                                            .into_any_element()
                                    } else if block_viewer_for_channel {
                                        div()
                                            .px(metrics.space_md())
                                            .py(metrics.space_xs())
                                            .rounded_full()
                                            .bg(theme.scrim)
                                            .hover(|s| s.opacity(0.9))
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                svg()
                                                    .path(IconName::Download.path())
                                                    .size(badge_icon_sz)
                                                    .text_color(theme.primary_foreground),
                                            )
                                            .child(
                                                div()
                                                    .font_family(theme.mono_font_family.clone())
                                                    .text_size(metrics.text_micro())
                                                    .font_weight(FontWeight::MEDIUM)
                                                    .text_color(theme.primary_foreground)
                                                    .child(size_label),
                                            )
                                            .into_any_element()
                                    } else {
                                        div()
                                            .size(play_sz)
                                            .rounded_full()
                                            .bg(theme.scrim)
                                            .hover(|s| s.opacity(0.9))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                svg()
                                                    .path(IconName::Play.path())
                                                    .size(play_icon_sz)
                                                    .text_color(theme.primary_foreground),
                                            )
                                            .into_any_element()
                                    }),
                            )
                            .child(
                                div()
                                    .absolute()
                                    .bottom(metrics.space_sm())
                                    .left(metrics.space_sm())
                                    .px(metrics.space_sm())
                                    .py(metrics.space_xxs())
                                    .rounded_full()
                                    .bg(theme.scrim)
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xxs())
                                    .child(
                                        svg()
                                            .path(IconName::Video.path())
                                            .size(badge_icon_sz)
                                            .text_color(theme.primary_foreground),
                                    )
                                    .child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_size(metrics.text_micro())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.primary_foreground)
                                            .child(dur_label),
                                    ),
                            )
                            .into_any_element();
                    }

                    if let Some(source) = props.media_image.clone() {
                        let mid_open = msg_id.clone();
                        let on_open = cb.on_open_media.clone();
                        let on_dl = cb.on_download_media.clone();
                        let dl_opt = media.downloadable.clone();
                        let mid_dl = msg_id.clone();
                        let is_clickable = media.media_type == MediaType::Image;
                        let badge_icon_sz = Pixels::from(f32::from(metrics.icon_small()).round());
                        let dl_overlay = (is_clickable && block_viewer_for_channel).then(|| {
                            div()
                                .absolute()
                                .inset_0()
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(if props.is_downloading_media {
                                    div()
                                        .px(metrics.space_md())
                                        .py(metrics.space_xs())
                                        .rounded_full()
                                        .bg(theme.scrim)
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .child(
                                            Spinner::new(SharedString::from(format!(
                                                "img-dl-spin-{msg_id}"
                                            )))
                                            .size(badge_icon_sz)
                                            .color(theme.primary_foreground),
                                        )
                                        .child(
                                            div()
                                                .text_size(metrics.text_micro())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.primary_foreground)
                                                .child(crate::tr!(Downloading)),
                                        )
                                        .into_any_element()
                                } else {
                                    div()
                                        .px(metrics.space_md())
                                        .py(metrics.space_xs())
                                        .rounded_full()
                                        .bg(theme.scrim)
                                        .hover(|s| s.opacity(0.9))
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .child(
                                            svg()
                                                .path(IconName::Download.path())
                                                .size(badge_icon_sz)
                                                .text_color(theme.primary_foreground),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_size(metrics.text_micro())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.primary_foreground)
                                                .child(size_label),
                                        )
                                        .into_any_element()
                                })
                        });
                        let frame = if let (Some(w), Some(h)) = (media.width, media.height) {
                            let (fw, fh) =
                                crate::utils::scale_media_dimensions_in_bounds(w, h, max_w, max_h);
                            div()
                                .id(SharedString::from(format!("img-card-{mid_open}")))
                                .relative()
                                .w(Pixels::from(fw))
                                .h(Pixels::from(fh))
                                .rounded(theme.radius_sm)
                                .overflow_hidden()
                                .mb(metrics.space_xs())
                                .when(is_clickable, |el| {
                                    el.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, w, cx| {
                                            if block_viewer_for_channel {
                                                if let Some(dl) = dl_opt.clone() {
                                                    on_dl(mid_dl.clone(), dl, w, cx);
                                                }
                                            } else {
                                                on_open(mid_open.clone(), w, cx);
                                            }
                                        })
                                })
                                .child(img(source).size_full().object_fit(ObjectFit::Cover))
                                .when_some(dl_overlay, |el, ov| el.child(ov))
                        } else {
                            div()
                                .id(SharedString::from(format!("img-card-{mid_open}")))
                                .relative()
                                .w(Pixels::from(max_w))
                                .max_h(Pixels::from(max_h))
                                .rounded(theme.radius_sm)
                                .overflow_hidden()
                                .mb(metrics.space_xs())
                                .when(is_clickable, |el| {
                                    el.cursor_pointer()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, w, cx| {
                                            if block_viewer_for_channel {
                                                if let Some(dl) = dl_opt.clone() {
                                                    on_dl(mid_dl.clone(), dl, w, cx);
                                                }
                                            } else {
                                                on_open(mid_open.clone(), w, cx);
                                            }
                                        })
                                })
                                .child(
                                    img(source)
                                        .w_full()
                                        .max_h(Pixels::from(max_h))
                                        .object_fit(ObjectFit::Cover),
                                )
                                .when_some(dl_overlay, |el, ov| el.child(ov))
                        };
                        return frame.into_any_element();
                    }

                    let (icon, label) = match media.media_type {
                        MediaType::Image => (IconName::Image, crate::tr!(Photo)),
                        MediaType::Video => (IconName::Film, crate::tr!(Video)),
                        MediaType::Audio => (IconName::Mic, crate::tr!(VoiceMessage)),
                        MediaType::Document => (
                            IconName::FileText,
                            media.file_name.as_deref().unwrap_or(crate::tr!(Document)),
                        ),
                        MediaType::Sticker => (IconName::Sticker, crate::tr!(StickerText)),
                    };
                    let downloadable = media.downloadable.clone();
                    let mid_dl = msg_id.clone();
                    let on_dl = cb.on_download_media.clone();
                    let card_label = if props.is_downloading_media {
                        crate::tr!(Downloading)
                    } else {
                        label
                    };

                    let placeholder_dims = (media.media_type == MediaType::Image).then(|| {
                        if let (Some(w), Some(h)) = (media.width, media.height) {
                            crate::utils::scale_media_dimensions_in_bounds(w, h, max_w, max_h)
                        } else {
                            (max_w, (max_w * 0.65).min(max_h))
                        }
                    });
                    div()
                        .id(SharedString::from(format!("media-card-{mid_dl}")))
                        .when_some(placeholder_dims, |el, (fw, fh)| {
                            el.w(Pixels::from(fw)).h(Pixels::from(fh))
                        })
                        .when(placeholder_dims.is_none(), |el| {
                            el.min_w(metrics.gallery_col_date())
                                .h(metrics.thumb_preview() + metrics.space_lg())
                        })
                        .mb(metrics.space_xs())
                        .px(metrics.space_md())
                        .rounded(theme.radius_sm)
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .when(
                            downloadable.is_some() && !props.is_downloading_media,
                            |el| {
                                el.cursor_pointer()
                                    .hover(|s| s.border_color(theme.border_hover))
                                    .on_click(move |_, w, cx| {
                                        if let Some(dl) = downloadable.clone() {
                                            on_dl(mid_dl.clone(), dl, w, cx);
                                        }
                                    })
                            },
                        )
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_xs())
                        .child(
                            svg()
                                .path(icon.path())
                                .size(metrics.icon_media())
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(theme.muted_foreground)
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(card_label.to_string()),
                        )
                        .into_any_element()
                })
            })
            .flatten();

        let text_el = if msg.revoked {
            Some(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_secondary())
                    .italic()
                    .text_color(meta_fg)
                    .child(
                        svg()
                            .path(IconName::MinusCircle.path())
                            .size(icon_sm)
                            .flex_shrink_0()
                            .text_color(meta_fg),
                    )
                    .child(crate::tr!(ThisMessageWasDeleted))
                    .into_any_element(),
            )
        } else if let Some(content) = msg.business.as_ref().filter(|_| special_body.is_none()) {
            Some(
                super::interactive_modals::card(
                    &msg,
                    content,
                    props.bubble_max_w - metrics.space_xl(),
                    bubble_fg,
                    (!props.select_mode).then(|| cb.on_business.clone()),
                    cx,
                )
                .into_any_element(),
            )
        } else if special_body.is_none() && !msg.content.is_empty() {
            Some(render_rich_message_body(
                &msg.content,
                from_me,
                bubble_fg,
                cx,
            ))
        } else if special_body.is_none()
            && let Some(cap) = msg
                .media
                .as_ref()
                .and_then(|m| m.caption.as_deref())
                .filter(|c| !c.trim().is_empty())
        {
            Some(render_rich_message_body(cap, from_me, bubble_fg, cx))
        } else {
            None
        };

        let footer_el: Option<gpui::AnyElement> = if let Some(doc) =
            msg.media.as_ref().filter(|media| {
                !msg.revoked
                    && special_body.is_none()
                    && media.media_type == MediaType::Document
                    && super::document::available(media)
            }) {
            Some(
                super::document::actions(
                    msg.clone(),
                    doc,
                    cb.on_document.clone(),
                    props.select_mode,
                    bubble_fg,
                    cx,
                )
                .into_any_element(),
            )
        } else if let Some(contact) = msg.contacts.first().filter(|_| is_contact) {
            let phone = contact.phones.first().cloned().unwrap_or_default();
            let on_msg = cb.on_open_contact.clone();
            let on_save = cb.on_save_contact.clone();
            Some(
                div()
                    .w_full()
                    .pt(metrics.space_xs())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(Divider::new())
                    .child(
                        div()
                            .w_full()
                            .flex()
                            .items_center()
                            .child(
                                div()
                                    .id(SharedString::from(format!("btn-cnt-msg-{msg_id}")))
                                    .flex_1()
                                    .py(metrics.space_xs())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(bubble_fg.opacity(0.08)))
                                    .on_click(move |_, w, cx| on_msg(phone.clone(), w, cx))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(metrics.text_secondary())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(bubble_fg)
                                    .child(crate::tr!(MessageAction)),
                            )
                            .child(
                                div()
                                    .w(metrics.hairline())
                                    .h(metrics.space_lg())
                                    .bg(theme.border_subtle),
                            )
                            .child(
                                div()
                                    .id(SharedString::from(format!("btn-cnt-save-{msg_id}")))
                                    .flex_1()
                                    .py(metrics.space_xs())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(bubble_fg.opacity(0.08)))
                                    .on_click(move |_, w, cx| on_save(w, cx))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(metrics.text_secondary())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(bubble_fg)
                                    .child(crate::tr!(SaveContact)),
                            ),
                    )
                    .into_any_element(),
            )
        } else if is_pack {
            let on_view = cb.on_view_sticker_pack.clone();
            let mid_pack = msg_id.clone();
            Some(
                div()
                    .w_full()
                    .pt(metrics.space_xs())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(Divider::new())
                    .child(
                        div()
                            .id(SharedString::from(format!("btn-view-pack-{msg_id}")))
                            .w_full()
                            .py(metrics.space_xs())
                            .rounded(theme.radius_sm)
                            .cursor_pointer()
                            .hover(|s| s.bg(bubble_fg.opacity(0.08)))
                            .on_click(move |_, w, cx| on_view(mid_pack.clone(), w, cx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(metrics.text_secondary())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(bubble_fg)
                            .child(crate::tr!(ViewStickerPack)),
                    )
                    .into_any_element(),
            )
        } else if is_poll {
            let on_votes = cb.on_view_poll_votes.clone();
            let mid_votes = msg_id.clone();
            Some(
                div()
                    .w_full()
                    .pt(metrics.space_xs())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(Divider::new())
                    .child(
                        div()
                            .id(SharedString::from(format!("btn-view-votes-{msg_id}")))
                            .w_full()
                            .py(metrics.space_xs())
                            .rounded(theme.radius_sm)
                            .cursor_pointer()
                            .hover(|s| s.bg(bubble_fg.opacity(0.08)))
                            .on_click(move |_, w, cx| on_votes(mid_votes.clone(), w, cx))
                            .flex()
                            .items_center()
                            .justify_center()
                            .text_size(metrics.text_secondary())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(bubble_fg)
                            .child(crate::tr!(ViewVotes)),
                    )
                    .into_any_element(),
            )
        } else {
            None
        };

        let chevron = make_top_right_chevron(bubble_bg);
        let constrained_bubble_w = msg
            .media
            .as_ref()
            .filter(|m| {
                !msg.revoked
                    && matches!(m.media_type, MediaType::Image | MediaType::Video)
                    && (m.media_type == MediaType::Video || props.media_image.is_some())
            })
            .map(|m| {
                let max_w = f32::from(props.bubble_max_w - metrics.space_xl()).max(64.0);
                let max_h = f32::from(metrics.media_max_size()).max(64.0);
                let fw = if let (Some(w), Some(h)) = (m.width, m.height) {
                    crate::utils::scale_media_dimensions_in_bounds(w, h, max_w, max_h).0
                } else {
                    max_w
                };
                Pixels::from(fw) + metrics.space_xl()
            });

        div()
            .id(SharedString::from(format!("msg-card-{}", msg.id)))
            .relative()
            .max_w(constrained_bubble_w.unwrap_or(props.bubble_max_w))
            .min_w(Pixels::ZERO)
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(theme.radius_lg)
            .when(from_me && props.is_first_in_run, |el| {
                el.rounded_tr(metrics.radius_bubble_tail())
            })
            .when(!from_me && props.is_first_in_run, |el| {
                el.rounded_tl(metrics.radius_bubble_tail())
            })
            .bg(bubble_bg)
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .when_some(scheduled_header, |el, h| el.child(h))
            .when_some(forwarded_el, |el, f| el.child(f))
            .when_some(channel_name_el, |el, c| el.child(c))
            .when(props.is_group && !from_me && props.is_first_in_run, |el| {
                let on_info_name = cb.on_open_contact_info.clone();
                let sender_jid_name = msg.sender.clone();
                let on_copy_num = cb.on_copy_phone.clone();
                el.child(
                    div()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_md())
                        .child(
                            div()
                                .id(SharedString::from(format!("msg-sender-name-{}", msg.id)))
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .on_click(move |_, w, cx| {
                                    on_info_name(sender_jid_name.clone(), w, cx);
                                })
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(sender_color)
                                .child(props.sender_label.clone()),
                        )
                        .when_some(props.sender_phone, |row, phone| {
                            let phone_copy = phone.clone();
                            row.child(
                                div()
                                    .id(SharedString::from(format!("msg-sender-phone-{}", msg.id)))
                                    .flex_shrink_0()
                                    .cursor_pointer()
                                    .hover(|s| s.underline())
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .on_click(move |_, w, cx| {
                                        on_copy_num(phone_copy.clone(), w, cx);
                                    })
                                    .text_size(metrics.text_micro())
                                    .text_color(meta_fg)
                                    .child(phone),
                            )
                        }),
                )
            })
            .when_some(quote_el, |el, q| el.child(q))
            .when_some(special_body, |el, s| el.child(s))
            .when_some(media_el, |el, m| el.child(m))
            .when_some(text_el, |el, t| el.child(t))
            // The header already carries the reveal time; the envelope's
            // own timestamp under the text would read as a send time.
            .when(!is_voice && !pending_scheduled, |el| {
                el.child(render_meta_row(
                    time_str,
                    starred_shown,
                    make_tick(),
                    meta_fg,
                    cx,
                ))
            })
            .when_some(footer_el, |el, f| el.child(f))
            .when_some(channel_footer, |el, f| el.child(f))
            .when_some(chevron, |el, c| el.child(c))
            .when(!props.select_mode, |el| {
                el.child(secondary_press(move |position, w, cx| {
                    on_menu_rclick(mid_rc.clone(), position, w, cx);
                }))
            })
            .into_any_element()
    };

    let avatar_gutter = (props.is_group && !from_me).then(|| {
        let on_info_av = cb.on_open_contact_info.clone();
        let on_info_press = cb.on_open_contact_info.clone();
        let sender_jid_av = msg.sender.clone();
        let sender_jid_press = msg.sender.clone();
        div()
            .w(metrics.avatar_header())
            .flex_shrink_0()
            .when(props.is_first_in_run, |el| {
                let mut av = Avatar::from_name(&props.sender_label).small();
                if props.sender_avatar.is_some() {
                    av = av.photo(props.sender_avatar);
                }
                el.child(
                    div()
                        .id(SharedString::from(format!("msg-sender-av-{}", msg.id)))
                        .cursor_pointer()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                            cx.stop_propagation();
                        })
                        .on_click(move |_, w, cx| {
                            on_info_av(sender_jid_av.clone(), w, cx);
                        })
                        .relative()
                        .child(av)
                        .child(secondary_press(move |_, w, cx| {
                            on_info_press(sender_jid_press.clone(), w, cx);
                        })),
                )
            })
    });

    let mut hover_left = None;
    let mut hover_right = None;
    if let Some(ha) = hover_actions {
        if from_me {
            hover_left = Some(ha);
        } else {
            hover_right = Some(ha);
        }
    }

    let select_mode = props.select_mode;
    let on_sel = cb.on_toggle_select;

    div()
        .id(SharedString::from(format!("msg-wrap-{}", msg.id)))
        .group(group_id)
        .w_full()
        .flex_shrink_0()
        .px(metrics.space_xl())
        .pt(if props.is_first_in_run {
            metrics.bubble_gap_authored() + metrics.space_sm()
        } else {
            metrics.bubble_gap_grouped() + metrics.space_xs()
        })
        .when(total_reactions > 0 && !msg.revoked, |el| {
            el.pb(metrics.space_xs())
        })
        .when(props.selected, |el| el.bg(theme.primary_soft))
        // A pending scheduled message is cancelled, never bulk-deleted,
        // so select mode does not take it.
        .when(select_mode && !pending_scheduled, |el| {
            el.cursor_pointer()
                .on_click(move |_, w, cx| on_sel(mid_sel.clone(), w, cx))
        })
        .flex()
        .items_start()
        .when(from_me, |el| el.justify_end())
        .when(!from_me, |el| el.justify_start())
        .gap(metrics.space_md())
        .when(select_mode && !pending_scheduled, |el| {
            el.child(
                div()
                    .mt(metrics.space_xs())
                    .size(metrics.checkbox_size_sm())
                    .flex_shrink_0()
                    .rounded(theme.radius_sm)
                    .border_1()
                    .border_color(if props.selected {
                        theme.primary
                    } else {
                        theme.border
                    })
                    .bg(if props.selected {
                        theme.primary
                    } else {
                        theme.surface.opacity(0.0)
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .when(props.selected, |el| {
                        el.child(
                            svg()
                                .path(IconName::Check.path())
                                .size(micro_sz)
                                .text_color(theme.primary_foreground),
                        )
                    }),
            )
        })
        .when_some(avatar_gutter, |el, g| el.child(g))
        .child(
            div()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .when_some(hover_left, |el, h| el.child(h))
                .child(
                    div()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .when(from_me, |el| el.items_end())
                        .when(!from_me, |el| el.items_start())
                        .child(bubble_card)
                        .when_some(reaction_pill, |el, p| el.child(p)),
                )
                .when_some(hover_right, |el, h| el.child(h)),
        )
        .into_any_element()
}
