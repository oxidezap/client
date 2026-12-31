//! Pill message composer with:
//! - Reply preview strip
//! - Paperclip attach popup menu (Document, Photos & videos, Camera, Audio, Contact, Poll, Event, New sticker)
//! - Emoji / GIF / Sticker picker toggle
//! - Live voice note recording bar (trash, live dot, timer, waveform, pause, view-once `(1)`, send)
//! - Paused voice note preview bar (trash, play/pause, green dot + waveform + duration, resume mic, view-once `(1)`, send)

use std::rc::Rc;

use gpui::{
    App, Entity, FontWeight, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::QuotedMessage;

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{IconButton, IconName, TextInput, TextInputState, secondary_press};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum VoiceRecordMode {
    #[default]
    Idle,
    Recording,
    Paused,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AttachAction {
    Document,
    PhotosVideos,
    Camera,
    Audio,
    Contact,
    Poll,
    Event,
    NewSticker,
}

pub struct VoiceBarProps<'a> {
    pub mode: VoiceRecordMode,
    pub elapsed_secs: u32,
    pub bars: &'a [u8],
    pub view_once: bool,
    pub preview_playing: bool,
}

pub struct ComposerCallbacks {
    pub on_send: Rc<dyn Fn(&mut Window, &mut App)>,
    /// Open the schedule picker for the current draft: the clock beside
    /// send, and a secondary press (right-click / touch long-press) on
    /// send itself, which is where WhatsApp puts it.
    pub on_schedule: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clear_reply: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_attach: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_attach_action: Rc<dyn Fn(AttachAction, &mut Window, &mut App)>,
    pub on_toggle_picker: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_start_record: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_pause_record: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_resume_record: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_discard_record: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_preview_play: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_view_once: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_send_voice: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn format_mm_ss(secs: u32) -> String {
    format!("{}:{:02}", secs / 60, secs % 60)
}

fn render_view_once_button(
    active: bool,
    on_toggle: Rc<dyn Fn(&mut Window, &mut App)>,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let sz = metrics.icon_button();

    div()
        .id("composer-rec-viewonce")
        .size(sz)
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_dashed()
        .border_color(if active {
            theme.primary
        } else {
            theme.muted_foreground
        })
        .bg(if active {
            theme.primary_soft
        } else {
            theme.elevated
        })
        .cursor_pointer()
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, w, cx| on_toggle(w, cx))
        .flex()
        .items_center()
        .justify_center()
        .text_size(metrics.text_small())
        .font_weight(FontWeight::BOLD)
        .text_color(if active {
            theme.primary
        } else {
            theme.foreground
        })
        .child("1")
        .into_any_element()
}

pub fn render_attach_menu(
    on_action: Rc<dyn Fn(AttachAction, &mut Window, &mut App)>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let menu_w = metrics.sidebar_width() * 0.72;

    let items = [
        (
            AttachAction::Document,
            IconName::FileText,
            "Document",
            theme.info,
        ),
        (
            AttachAction::PhotosVideos,
            IconName::Image,
            "Photos & videos",
            theme.primary,
        ),
        (
            AttachAction::Camera,
            IconName::Camera,
            "Camera",
            theme.danger,
        ),
        (
            AttachAction::Audio,
            IconName::Volume,
            "Audio",
            theme.warning,
        ),
        (AttachAction::Contact, IconName::User, "Contact", theme.info),
        (
            AttachAction::Poll,
            IconName::ListPlus,
            "Poll",
            theme.warning,
        ),
        (
            AttachAction::Event,
            IconName::Calendar,
            "Event",
            theme.danger,
        ),
        (
            AttachAction::NewSticker,
            IconName::Sticker,
            "New sticker",
            theme.success,
        ),
    ];

    div()
        .id("composer-attach-menu")
        .w(menu_w)
        .p(metrics.space_xs())
        .rounded(theme.radius_lg)
        .bg(theme.elevated)
        .border_1()
        .border_color(theme.border_subtle)
        .shadow_lg()
        .occlude()
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .children(items.into_iter().map(|(action, icon, label, tint)| {
            let cb = on_action.clone();
            div()
                .id(SharedString::from(format!("attach-item-{label}")))
                .w_full()
                .px(metrics.space_md())
                .py(metrics.space_sm())
                .rounded(theme.radius_md)
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .on_click(move |_, w, cx| cb(action, w, cx))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(
                    svg()
                        .path(icon.path())
                        .size(icon_sm)
                        .flex_shrink_0()
                        .text_color(tint),
                )
                .child(
                    div()
                        .text_size(metrics.text_secondary())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(label),
                )
        }))
}

#[allow(clippy::too_many_arguments)]
pub fn render_composer(
    input: Entity<TextInputState>,
    has_text: bool,
    can_schedule: bool,
    reply_target: Option<&QuotedMessage>,
    attach_open: bool,
    picker_open: bool,
    voice: VoiceBarProps<'_>,
    cb: ComposerCallbacks,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let bar_h = metrics.touch_target() - metrics.space_xs();

    let reply_strip = reply_target.map(|q| {
        let sender = if !q.sender_name.trim().is_empty() && !q.sender_name.contains("@lid") {
            q.sender_name.clone()
        } else {
            "Message".to_string()
        };
        let preview = q.summary().to_string();
        let on_clear = cb.on_clear_reply.clone();

        div()
            .w_full()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.border_subtle)
            .border_l_2()
            .border_color(theme.primary)
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(format!("{} {sender}", crate::tr!(ReplyingTo))),
                    )
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(preview),
                    ),
            )
            .child(
                IconButton::new("composer-reply-cancel", IconName::X)
                    .circular()
                    .on_click(move |w, cx| on_clear(w, cx)),
            )
    });

    let bar_body: gpui::AnyElement = match voice.mode {
        VoiceRecordMode::Idle => {
            let on_toggle_attach = cb.on_toggle_attach;
            let on_toggle_attach_ctx = on_toggle_attach.clone();
            let on_toggle_picker = cb.on_toggle_picker;
            let on_send = cb.on_send;
            let on_schedule = cb.on_schedule;
            let on_schedule_press = on_schedule.clone();
            let on_start_rec = cb.on_start_record;

            div()
                .w_full()
                .min_h(bar_h)
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded(bar_h * 0.5)
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .id("composer-attach-wrap")
                        .relative()
                        .child(
                            IconButton::new("composer-attach", IconName::Paperclip)
                                .circular()
                                .active(attach_open)
                                .on_click(move |w, cx| on_toggle_attach(w, cx)),
                        )
                        // Right-click and touch long-press alike.
                        .child(secondary_press(move |_, w, cx| {
                            on_toggle_attach_ctx(w, cx);
                        })),
                )
                .child(
                    IconButton::new("composer-emoji", IconName::Smile)
                        .circular()
                        .active(picker_open)
                        .on_click(move |w, cx| on_toggle_picker(w, cx)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .child(TextInput::new("composer-text-input", input).borderless()),
                )
                .when(has_text && can_schedule, |el| {
                    el.child(
                        IconButton::new("composer-schedule", IconName::Clock)
                            .circular()
                            .on_click(move |w, cx| on_schedule(w, cx)),
                    )
                })
                .child(if has_text {
                    div()
                        .id("composer-send-wrap")
                        .relative()
                        .flex_shrink_0()
                        .child(
                            div()
                                .id("composer-send-btn")
                                .size(metrics.avatar_header())
                                .rounded_full()
                                .bg(theme.primary)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, w, cx| on_send(w, cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::Forward.path())
                                        .size(icon_md)
                                        .text_color(theme.primary_foreground),
                                ),
                        )
                        .when(can_schedule, |el| {
                            el.child(secondary_press(move |_, w, cx| {
                                on_schedule_press(w, cx);
                            }))
                        })
                        .into_any_element()
                } else {
                    IconButton::new("composer-mic", IconName::Mic)
                        .circular()
                        .on_click(move |w, cx| on_start_rec(w, cx))
                        .into_any_element()
                })
                .into_any_element()
        }
        VoiceRecordMode::Recording => {
            let on_discard = cb.on_discard_record;
            let on_pause = cb.on_pause_record;
            let on_send_voice = cb.on_send_voice;
            let bar_w = metrics.space_xxs();
            let bar_max_h = metrics.icon_media();

            let waveform = div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xxs())
                .overflow_hidden()
                .children(voice.bars.iter().rev().take(28).rev().map(|&amp| {
                    let frac = (f32::from(amp) / 100.0).clamp(0.14, 1.0);
                    div()
                        .w(bar_w)
                        .h(Pixels::from((f32::from(bar_max_h) * frac).round()))
                        .rounded_full()
                        .bg(theme.muted_foreground)
                }));

            div()
                .w_full()
                .h(bar_h)
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .id("composer-rec-discard")
                        .size(metrics.icon_button())
                        .flex_shrink_0()
                        .rounded_full()
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_discard(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Trash.path())
                                .size(icon_sm)
                                .text_color(theme.foreground),
                        ),
                )
                .child(
                    div()
                        .size(metrics.space_sm())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.danger),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format_mm_ss(voice.elapsed_secs)),
                )
                .child(waveform)
                .child(
                    div()
                        .id("composer-rec-pause")
                        .size(metrics.icon_button())
                        .flex_shrink_0()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_pause(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Pause.path())
                                .size(icon_sm)
                                .text_color(theme.danger),
                        ),
                )
                .child(render_view_once_button(
                    voice.view_once,
                    cb.on_toggle_view_once,
                    cx,
                ))
                .child(
                    div()
                        .id("composer-rec-send")
                        .size(metrics.avatar_header())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.primary)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, w, cx| on_send_voice(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Forward.path())
                                .size(icon_md)
                                .text_color(theme.primary_foreground),
                        ),
                )
                .into_any_element()
        }
        VoiceRecordMode::Paused => {
            let on_discard = cb.on_discard_record;
            let on_play = cb.on_toggle_preview_play;
            let on_resume = cb.on_resume_record;
            let on_send_voice = cb.on_send_voice;
            let bar_w = metrics.space_xxs();
            let bar_max_h = metrics.icon_media();

            let waveform = div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_xxs())
                .overflow_hidden()
                .child(
                    div()
                        .size(metrics.space_sm())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.primary),
                )
                .children(voice.bars.iter().rev().take(24).rev().map(|&amp| {
                    let frac = (f32::from(amp) / 100.0).clamp(0.14, 1.0);
                    div()
                        .w(bar_w)
                        .h(Pixels::from((f32::from(bar_max_h) * frac).round()))
                        .rounded_full()
                        .bg(theme.border_hover)
                }));

            div()
                .w_full()
                .h(bar_h)
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .id("composer-rec-discard")
                        .size(metrics.icon_button())
                        .flex_shrink_0()
                        .rounded_full()
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_discard(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Trash.path())
                                .size(icon_sm)
                                .text_color(theme.foreground),
                        ),
                )
                .child(
                    div()
                        .id("composer-rec-play")
                        .size(metrics.icon_button())
                        .flex_shrink_0()
                        .rounded_full()
                        .border_1()
                        .border_color(theme.border)
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, w, cx| on_play(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(if voice.preview_playing {
                                    IconName::Pause.path()
                                } else {
                                    IconName::Play.path()
                                })
                                .size(icon_sm)
                                .text_color(theme.foreground),
                        ),
                )
                .child(waveform)
                .child(
                    div()
                        .flex_shrink_0()
                        .text_size(metrics.text_body())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format_mm_ss(voice.elapsed_secs)),
                )
                .child(
                    div()
                        .id("composer-rec-resume")
                        .size(metrics.icon_button())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.danger.opacity(0.14))
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.danger.opacity(0.22)))
                        .on_click(move |_, w, cx| on_resume(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Mic.path())
                                .size(icon_sm)
                                .text_color(theme.danger),
                        ),
                )
                .child(render_view_once_button(
                    voice.view_once,
                    cb.on_toggle_view_once,
                    cx,
                ))
                .child(
                    div()
                        .id("composer-rec-send")
                        .size(metrics.avatar_header())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.primary)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(move |_, w, cx| on_send_voice(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Forward.path())
                                .size(icon_md)
                                .text_color(theme.primary_foreground),
                        ),
                )
                .into_any_element()
        }
    };

    div()
        .w_full()
        .px(metrics.space_lg())
        .pt(metrics.space_xs())
        .pb(metrics.space_sm())
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .when_some(reply_strip, |el, strip| el.child(strip))
        .child(bar_body)
}
