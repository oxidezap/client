//! Full-window WhatsApp-style photo & video viewer lightbox.
//!
//! Anchors to `(0, 0)` at `window.viewport_size()` so it covers the entire
//! window (NavRail + Sidebar + Chat/Channels pane) with no clipping or bleed.
//! Video playback includes overlay controls (Fullscreen, Picture-in-Picture,
//! Play/Pause, Seek, Speed, Mute) matching the reference design.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, FontWeight, ImageSource, InteractiveElement as _,
    IntoElement, MouseButton, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, anchored, deferred,
    div, img, point, prelude::FluentBuilder as _, relative, svg,
};

use super::bubble::format_media_duration;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::video::VideoPlayerState;
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{Avatar, IconButton, IconName, Spinner};

#[derive(Clone, Copy)]
pub(crate) enum GalleryStep {
    Previous,
    Next,
}

impl GalleryStep {
    pub(crate) fn from_key(key: &gpui::Keystroke) -> Option<Self> {
        if key.modifiers != Default::default() {
            return None;
        }
        match key.key.as_str() {
            "left" => Some(Self::Previous),
            "right" => Some(Self::Next),
            _ => None,
        }
    }

    pub(crate) fn neighbor<T>(self, items: &[T], position: usize) -> Option<&T> {
        let index = match self {
            Self::Previous => position.checked_sub(1)?,
            Self::Next => position.checked_add(1)?,
        };
        items.get(index)
    }
}

pub struct MediaFilmstripItem {
    pub message_id: String,
    pub thumb: Option<ImageSource>,
    pub is_video: bool,
    pub duration_secs: Option<u32>,
    pub active: bool,
}

pub struct MediaViewerProps {
    pub view_once: bool,
    pub open_seq: u64,
    pub message_id: String,
    pub sender_name: String,
    pub sender_phone: Option<String>,
    pub sender_avatar: Option<ImageSource>,
    pub timestamp_label: String,
    pub caption: Option<String>,
    pub is_video: bool,
    pub is_sticker: bool,
    pub sticker_sound: Option<gpui::AnyElement>,
    pub sticker_favorite: Option<bool>,
    pub sticker_pack_label: Option<String>,
    pub caption_expanded: bool,
    pub caption_scroll: gpui::ScrollHandle,
    pub is_starred: bool,
    pub is_channel: bool,
    pub media_image: Option<ImageSource>,
    pub video_state: VideoPlayerState,
    pub video_progress: f32,
    pub video_elapsed: Duration,
    pub video_duration: Duration,
    pub video_error: Option<String>,
    pub video_muted: bool,
    pub video_speed: f32,
    pub video_fullscreen: bool,
    pub video_pip: bool,
    pub album_position: Option<(usize, usize)>,
    pub can_prev: bool,
    pub can_next: bool,
    pub filmstrip: Vec<MediaFilmstripItem>,
}

pub struct MediaViewerCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_prev: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_next: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select: Rc<dyn Fn(String, &mut Window, &mut App)>,
    pub on_toggle_play: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_mute: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_cycle_speed: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_fullscreen: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_pip: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_seek: Rc<dyn Fn(f32, &mut Window, &mut App)>,
    pub on_go_to_message: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
    pub on_reply: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_star: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_sticker_favorite: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_pin: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_react: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_delete: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_download: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_caption: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_collapse_caption: Rc<dyn Fn(&mut Window, &mut App)>,
}

pub fn render_media_viewer(
    props: MediaViewerProps,
    cb: MediaViewerCallbacks,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let viewport = window.viewport_size();
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let is_phone = crate::stores::LayoutMode::for_viewport(viewport.width, metrics).is_phone();
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let icon_micro = Pixels::from(f32::from(metrics.icon_micro()).round());

    let is_playing = props.video_state.is_playing();
    let is_loading = props.video_state.is_loading();
    let progress = props.video_progress.clamp(0.0, 1.0);
    let elapsed_secs = props.video_elapsed.as_secs() as u32;
    let total_secs = props.video_duration.as_secs() as u32;

    // Compact floating Picture-in-Picture mini-player anchored bottom-right.
    if props.is_video && props.video_pip {
        let pip_w = metrics.sidebar_width().min(Pixels::from(vw * 0.42));
        let pip_h = Pixels::from(f32::from(pip_w) * 0.58);
        let margin = metrics.space_xl();
        let x = (vw - f32::from(pip_w) - f32::from(margin)).max(8.0);
        let y = (vh - f32::from(pip_h) - f32::from(margin)).max(8.0);
        let on_play = cb.on_toggle_play.clone();
        let on_expand = cb.on_toggle_pip.clone();
        let on_close = cb.on_close.clone();

        return deferred(
            anchored()
                .position(point(Pixels::from(x), Pixels::from(y)))
                .snap_to_window_with_margin(metrics.space_md())
                .child(
                    div()
                        .id("mv-pip-player")
                        .relative()
                        .w(pip_w)
                        .h(pip_h)
                        .rounded(theme.radius_lg)
                        .overflow_hidden()
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, w, cx| on_play(w, cx))
                        .when_some(props.media_image, |el, src| {
                            el.child(img(src).size_full().object_fit(ObjectFit::Cover))
                        })
                        .child(
                            div()
                                .absolute()
                                .top(metrics.space_xs())
                                .right(metrics.space_xs())
                                .flex()
                                .items_center()
                                .gap(metrics.space_xxs())
                                .child(
                                    div()
                                        .id("mv-pip-expand")
                                        .size(metrics.avatar_inline())
                                        .rounded_full()
                                        .bg(theme.scrim)
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, w, cx| on_expand(w, cx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(IconName::Maximize.path())
                                                .size(icon_micro)
                                                .text_color(theme.primary_foreground),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("mv-pip-close")
                                        .size(metrics.avatar_inline())
                                        .rounded_full()
                                        .bg(theme.scrim)
                                        .cursor_pointer()
                                        .hover(|s| s.opacity(0.9))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(move |_, w, cx| on_close(w, cx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            svg()
                                                .path(IconName::X.path())
                                                .size(icon_micro)
                                                .text_color(theme.primary_foreground),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom(Pixels::ZERO)
                                .left_0()
                                .right_0()
                                .h(metrics.bar_thin())
                                .bg(theme.primary_foreground.opacity(0.25))
                                .child(div().h_full().w(relative(progress)).bg(theme.primary)),
                        ),
                ),
        )
        .with_priority(40);
    }

    let title = match &props.sender_phone {
        Some(phone) if !phone.is_empty() => format!("{phone} {}", props.sender_name),
        _ => props.sender_name.clone(),
    };
    let mut avatar = Avatar::from_name(&props.sender_name).small();
    if props.sender_avatar.is_some() {
        avatar = avatar.photo(props.sender_avatar.clone());
    }

    let on_close = cb.on_close.clone();
    let on_go_to_msg = cb.on_go_to_message.clone();
    let on_reply = cb.on_reply.clone();
    let on_star = cb.on_toggle_star.clone();
    let on_pin = cb.on_pin.clone();
    let on_react = cb.on_react.clone();
    let on_delete = cb.on_delete.clone();
    let on_dl = cb.on_download.clone();
    let on_toggle_cap = cb.on_toggle_caption.clone();
    let on_collapse_stage = cb.on_collapse_caption.clone();
    let on_prev = cb.on_prev.clone();
    let on_next = cb.on_next.clone();
    let on_play = cb.on_toggle_play.clone();
    let on_play_bar = cb.on_toggle_play.clone();
    let on_mute = cb.on_toggle_mute.clone();
    let on_speed = cb.on_cycle_speed.clone();
    let on_fs = cb.on_toggle_fullscreen.clone();
    let on_pip = cb.on_toggle_pip.clone();
    let on_seek = cb.on_seek.clone();

    // Dedicated full-window Sticker Lightbox Modal.
    if props.is_sticker {
        let mut st_avatar = Avatar::from_name(&props.sender_name).small();
        if props.sender_avatar.is_some() {
            st_avatar = st_avatar.photo(props.sender_avatar);
        }
        let st_sz = crate::stores::LayoutMode::clamp_extent(
            metrics.avatar_call() * 3.2,
            viewport.width.min(viewport.height),
            metrics,
        );
        let fav_label = props.sticker_favorite.map(|favorite| {
            if favorite {
                crate::tr!(RemoveFromFavourites)
            } else {
                crate::tr!(AddToFavourites)
            }
        });
        let on_fav = cb.on_toggle_sticker_favorite.clone();
        let on_close_s = cb.on_close.clone();
        let on_reply_s = cb.on_reply.clone();
        let on_star_s = cb.on_toggle_star.clone();
        let on_pin_s = cb.on_pin.clone();
        let on_del_s = on_delete.clone();

        return deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(
                    div()
                        .id("media-viewer-overlay")
                        .w(viewport.width)
                        .h(viewport.height)
                        .bg(theme.canvas)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .child(
                            div()
                                .w_full()
                                .h(metrics.header_height())
                                .flex_shrink_0()
                                .px(metrics.space_lg())
                                .bg(theme.surface)
                                .border_b_1()
                                .border_color(theme.border_subtle)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_md())
                                        .child(st_avatar)
                                        .child(
                                            div()
                                                .flex()
                                                .flex_col()
                                                .child(
                                                    div()
                                                        .text_size(metrics.text_body())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(props.sender_name),
                                                )
                                                .child(
                                                    div()
                                                        .text_size(metrics.text_small())
                                                        .text_color(theme.muted_foreground)
                                                        .child(props.timestamp_label),
                                                ),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .child(
                                            IconButton::new("sv-reply", IconName::Reply)
                                                .circular()
                                                .on_click(move |w, cx| on_reply_s(w, cx)),
                                        )
                                        .child(
                                            IconButton::new("sv-star", IconName::Star)
                                                .circular()
                                                .active(props.is_starred)
                                                .on_click(move |w, cx| on_star_s(w, cx)),
                                        )
                                        .child(
                                            IconButton::new("sv-pin", IconName::Pin)
                                                .circular()
                                                .on_click(move |w, cx| on_pin_s(w, cx)),
                                        )
                                        .child(
                                            IconButton::new("sv-delete", IconName::Trash)
                                                .circular()
                                                .on_click(move |w, cx| on_del_s(w, cx)),
                                        )
                                        .child(
                                            IconButton::new("sv-close", IconName::X)
                                                .circular()
                                                .on_click(move |w, cx| on_close_s(w, cx)),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_h(Pixels::ZERO)
                                .w_full()
                                .flex()
                                .flex_col()
                                .items_center()
                                .justify_center()
                                .gap(metrics.space_lg())
                                .when_some(props.media_image, |el, src| {
                                    el.child(
                                        div()
                                            .relative()
                                            .size(st_sz)
                                            .child(
                                                img(src)
                                                    .id(SharedString::from(format!(
                                                        "viewer-sticker-{}",
                                                        props.message_id
                                                    )))
                                                    .size_full()
                                                    .object_fit(ObjectFit::Contain),
                                            )
                                            .when_some(props.sticker_sound, |el, sound| {
                                                el.child(sound)
                                            }),
                                    )
                                })
                                .when_some(props.sticker_pack_label, |el, label| {
                                    el.child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.muted_foreground)
                                            .child(label),
                                    )
                                })
                                .when_some(fav_label, |column, fav_label| {
                                    column.child(
                                        div()
                                            .id("sv-fav-pill")
                                            .px(metrics.space_xl())
                                            .py(metrics.space_sm())
                                            .rounded_full()
                                            .bg(theme.elevated)
                                            .border_1()
                                            .border_color(theme.border)
                                            .cursor_pointer()
                                            .hover(|s| s.bg(theme.list_hover))
                                            .on_click(move |_, w, cx| on_fav(w, cx))
                                            .text_size(metrics.text_secondary())
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme.primary)
                                            .child(fav_label),
                                    )
                                }),
                        )
                        .with_animation(
                            SharedString::from(format!("mv-enter-{}", props.open_seq)),
                            Animation::new(Duration::from_millis(FAST_MS))
                                .with_easing(ease_out_cubic),
                            |el, delta| el.opacity(delta),
                        ),
                ),
        )
        .with_priority(40);
    }

    let header = (!props.video_fullscreen).then(|| {
        div()
            .w_full()
            .h(metrics.header_height())
            .flex_shrink_0()
            .px(metrics.space_lg())
            .bg(theme.surface)
            .border_b_1()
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
                    .items_center()
                    .gap(metrics.space_md())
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
                                    .text_size(metrics.text_body())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(props.timestamp_label),
                            ),
                    ),
            )
            .when_some(props.album_position, |el, (index, count)| {
                el.child(
                    div()
                        .debug_selector(|| "album-position".into())
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(theme.inset)
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .child(format!("{index} / {count}")),
                )
            })
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .when(props.view_once, |el| el.child(super::view_once::badge(cx)))
                    .when(!props.view_once, |el| {
                        el.when_some(on_go_to_msg, |el, cb| {
                            el.child(
                                IconButton::new("mv-go-to-msg", IconName::MessageSquare)
                                    .circular()
                                    .on_click(move |w, cx| cb(w, cx)),
                            )
                        })
                        .child(
                            IconButton::new("mv-reply", IconName::Reply)
                                .circular()
                                .on_click(move |w, cx| on_reply(w, cx)),
                        )
                        .child(
                            IconButton::new("mv-star", IconName::Star)
                                .circular()
                                .active(props.is_starred)
                                .on_click(move |w, cx| on_star(w, cx)),
                        )
                        .when(!props.is_channel, |el| {
                            el.child(
                                IconButton::new("mv-pin", IconName::Pin)
                                    .circular()
                                    .on_click(move |w, cx| on_pin(w, cx)),
                            )
                        })
                        .child(
                            IconButton::new("mv-react", IconName::Smile)
                                .circular()
                                .on_click(move |w, cx| on_react(w, cx)),
                        )
                        .child(
                            IconButton::new("mv-download", IconName::Download)
                                .circular()
                                .on_click(move |w, cx| on_dl(w, cx)),
                        )
                    })
                    .child(
                        IconButton::new("mv-close", IconName::X)
                            .circular()
                            .on_click(move |w, cx| on_close(w, cx)),
                    ),
            )
    });

    // Prev/next overlay the stage edges, so on a phone the stage keeps
    // nearly the whole width instead of reserving room beside them.
    let side_margin = if props.video_fullscreen || is_phone {
        f32::from(metrics.space_xl()) * 2.0
    } else {
        112.0
    };
    let header_h = if props.video_fullscreen {
        0.0
    } else {
        f32::from(metrics.header_height())
    };
    let filmstrip_h = if !props.video_fullscreen && !props.filmstrip.is_empty() {
        f32::from(metrics.thumb_preview()) + f32::from(metrics.space_md()) * 2.0 + 4.0
    } else {
        0.0
    };
    let caption_h = if !props.video_fullscreen && props.caption.is_some() {
        f32::from(metrics.text_body()) * 2.2 + f32::from(metrics.space_sm())
    } else {
        0.0
    };
    let stage_pad_h = f32::from(metrics.space_md()) * 2.0 + f32::from(metrics.space_sm());
    let chrome_h = if props.video_fullscreen {
        32.0
    } else {
        header_h + filmstrip_h + caption_h + stage_pad_h
    };
    let stage_max_w = (vw - side_margin).clamp(0.0, vw.max(0.0));
    let stage_max_h = (vh - chrome_h).clamp(0.0, vh.max(0.0));

    let speed_label = if (props.video_speed - props.video_speed.round()).abs() < 0.01 {
        format!("{:.1}x", props.video_speed)
    } else {
        format!("{:.2}x", props.video_speed)
            .trim_end_matches('0')
            .to_string()
    };

    let seek_bar = div()
        .id("mv-seek-bar")
        .flex_1()
        .h(metrics.space_sm())
        .rounded_full()
        .bg(theme.primary_foreground.opacity(0.28))
        .cursor_pointer()
        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
            cx.stop_propagation();
            let bar_w = (f32::from(w.viewport_size().width) - side_margin - 180.0).max(100.0);
            let bar_left = (f32::from(w.viewport_size().width) - bar_w) * 0.5;
            let frac = ((f32::from(ev.position.x) - bar_left) / bar_w).clamp(0.0, 1.0);
            on_seek(frac, w, cx);
        })
        .overflow_hidden()
        .child(
            div()
                .h_full()
                .w(relative(progress))
                .rounded_full()
                .bg(theme.primary_foreground),
        );

    let overlay_bottom_bar = props.is_video.then(|| {
        div()
            .absolute()
            .bottom(Pixels::ZERO)
            .left_0()
            .right_0()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .bg(theme.scrim)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                div()
                    .id("mv-play-toggle")
                    .size(metrics.icon_button())
                    .flex_shrink_0()
                    .rounded_full()
                    .border_1()
                    .border_color(theme.primary_foreground.opacity(0.55))
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.primary_foreground.opacity(0.15)))
                    .on_click(move |_, w, cx| on_play_bar(w, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(if is_playing {
                                IconName::Pause.path()
                            } else {
                                IconName::Play.path()
                            })
                            .size(icon_sm)
                            .text_color(theme.primary_foreground),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_micro())
                    .text_color(theme.primary_foreground)
                    .child(format_media_duration(elapsed_secs)),
            )
            .child(seek_bar)
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_micro())
                    .text_color(theme.primary_foreground)
                    .child(format_media_duration(total_secs)),
            )
            .child(
                div()
                    .id("mv-speed-toggle")
                    .px(metrics.space_xs())
                    .py(metrics.space_xxs())
                    .flex_shrink_0()
                    .rounded(theme.radius_sm)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.primary_foreground.opacity(0.16)))
                    .on_click(move |_, w, cx| on_speed(w, cx))
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_micro())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary_foreground)
                    .child(speed_label),
            )
            .child(
                div()
                    .id("mv-mute-toggle")
                    .size(metrics.avatar_inline())
                    .flex_shrink_0()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.primary_foreground.opacity(0.16)))
                    .on_click(move |_, w, cx| on_mute(w, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(if props.video_muted {
                                IconName::VideoOff.path()
                            } else {
                                IconName::Volume.path()
                            })
                            .size(icon_sm)
                            .text_color(theme.primary_foreground),
                    ),
            )
    });

    let stage_media = div()
        .id("mv-stage-media")
        .relative()
        .max_w(Pixels::from(stage_max_w))
        .max_h(Pixels::from(stage_max_h))
        .rounded(theme.radius_md)
        .overflow_hidden()
        .bg(theme.inset)
        .when(props.is_video, |el| {
            el.cursor_pointer().on_click(move |_, w, cx| on_play(w, cx))
        })
        .flex()
        .items_center()
        .justify_center()
        .when_some(props.media_image, |el, src| {
            el.child(
                img(src)
                    .max_w(Pixels::from(stage_max_w))
                    .max_h(Pixels::from(stage_max_h))
                    .object_fit(ObjectFit::Contain),
            )
        })
        .when(props.is_video, |el| {
            el.child(
                div()
                    .id("mv-fullscreen-toggle")
                    .absolute()
                    .top(metrics.space_sm())
                    .left(metrics.space_sm())
                    .size(metrics.icon_button())
                    .rounded_full()
                    .bg(theme.scrim)
                    .cursor_pointer()
                    .hover(|s| s.opacity(0.85))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |_, w, cx| on_fs(w, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Maximize.path())
                            .size(icon_sm)
                            .text_color(theme.primary_foreground),
                    ),
            )
            .when(!props.view_once, |el| {
                el.child(
                    div()
                        .id("mv-pip-toggle")
                        .absolute()
                        .top(metrics.space_sm())
                        .right(metrics.space_sm())
                        .size(metrics.icon_button())
                        .rounded_full()
                        .bg(theme.scrim)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.85))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(move |_, w, cx| on_pip(w, cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::MinimizeCard.path())
                                .size(icon_sm)
                                .text_color(theme.primary_foreground),
                        ),
                )
            })
        })
        .when(
            props.is_video && (is_loading || !is_playing || props.video_error.is_some()),
            |el| {
                let status_el = if let Some(err) = props.video_error.clone() {
                    div()
                        .px(metrics.space_lg())
                        .py(metrics.space_sm())
                        .rounded_full()
                        .bg(theme.scrim)
                        .text_size(metrics.text_small())
                        .text_color(theme.danger)
                        .child(err)
                        .into_any_element()
                } else if is_loading {
                    let label = if props.video_state == VideoPlayerState::Downloading {
                        crate::tr!(Downloading)
                    } else {
                        "Decoding…"
                    };
                    div()
                        .px(metrics.space_lg())
                        .py(metrics.space_sm())
                        .rounded_full()
                        .bg(theme.scrim)
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            Spinner::new("mv-video-loading-spinner")
                                .size(icon_sm)
                                .color(theme.primary_foreground),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.primary_foreground)
                                .child(label),
                        )
                        .into_any_element()
                } else {
                    div()
                        .size(metrics.avatar_call())
                        .rounded_full()
                        .bg(theme.scrim)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Play.path())
                                .size(metrics.icon_media())
                                .text_color(theme.primary_foreground),
                        )
                        .into_any_element()
                };
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(status_el),
                )
            },
        )
        .when_some(overlay_bottom_bar, |el, bar| el.child(bar));

    let caption_el = props
        .caption
        .filter(|_| !props.video_fullscreen)
        .map(|cap| {
            let is_long = cap.chars().count() > 110 || cap.contains('\n');
            if !is_long {
                div()
                    .max_w(Pixels::from(stage_max_w))
                    .text_center()
                    .text_size(metrics.text_body())
                    .text_color(theme.foreground)
                    .child(cap)
                    .into_any_element()
            } else if !props.caption_expanded {
                let first_line = cap.lines().next().unwrap_or(&cap);
                let preview: String = first_line.chars().take(96).collect();
                let on_exp = on_toggle_cap.clone();
                div()
                    .max_w(Pixels::from(stage_max_w))
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap(metrics.space_xs())
                    .text_size(metrics.text_body())
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_color(theme.foreground)
                            .child(format!("{preview}…")),
                    )
                    .child(
                        div()
                            .id("mv-caption-read-more")
                            .flex_shrink_0()
                            .cursor_pointer()
                            .hover(|s| s.underline())
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(move |_, w, cx| on_exp(w, cx))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(crate::tr!(ReadMore)),
                    )
                    .into_any_element()
            } else {
                let on_col = on_toggle_cap.clone();
                div()
                    .id("mv-caption-expanded")
                    .max_w(Pixels::from(stage_max_w))
                    .max_h(metrics.media_max_size())
                    .p(metrics.space_md())
                    .rounded(theme.radius_lg)
                    .bg(theme.elevated.opacity(0.96))
                    .border_1()
                    .border_color(theme.border)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .overflow_y_scroll()
                    .track_scroll(&props.caption_scroll)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .text_color(theme.foreground)
                            .child(cap),
                    )
                    .child(
                        div().w_full().flex().justify_end().child(
                            div()
                                .id("mv-caption-show-less")
                                .cursor_pointer()
                                .hover(|s| s.underline())
                                .on_click(move |_, w, cx| on_col(w, cx))
                                .text_size(metrics.text_small())
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.primary)
                                .child(crate::tr!(ShowLess)),
                        ),
                    )
                    .into_any_element()
            }
        });

    let center_stage = div()
        .relative()
        .flex_1()
        .min_h(Pixels::ZERO)
        .w_full()
        .overflow_hidden()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            on_collapse_stage(w, cx);
        })
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_sm())
        .child(stage_media)
        .when_some(caption_el, |el, cap| el.child(cap))
        .when(props.can_prev && !props.video_fullscreen, |el| {
            el.child(
                div()
                    .debug_selector(|| "album-previous".into())
                    .id("mv-nav-prev")
                    .absolute()
                    .left(metrics.space_lg())
                    .size(metrics.avatar_header() + metrics.space_xs())
                    .rounded_full()
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, w, cx| on_prev(w, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::ChevronLeft.path())
                            .size(icon_md)
                            .text_color(theme.foreground),
                    ),
            )
        })
        .when(props.can_next && !props.video_fullscreen, |el| {
            el.child(
                div()
                    .debug_selector(|| "album-next".into())
                    .id("mv-nav-next")
                    .absolute()
                    .right(metrics.space_lg())
                    .size(metrics.avatar_header() + metrics.space_xs())
                    .rounded_full()
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, w, cx| on_next(w, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::ChevronRight.path())
                            .size(icon_md)
                            .text_color(theme.foreground),
                    ),
            )
        });

    let filmstrip = (!props.video_fullscreen && !props.filmstrip.is_empty()).then(|| {
        let on_sel = cb.on_select.clone();
        let tile_sz = metrics.thumb_preview();
        div()
            .w_full()
            .flex_shrink_0()
            .px(metrics.space_lg())
            .py(metrics.space_md())
            .bg(theme.surface)
            .border_t_1()
            .border_color(theme.border_subtle)
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_sm())
            .overflow_hidden()
            .children(props.filmstrip.into_iter().map(|item| {
                let id_sel = item.message_id.clone();
                let on_click = on_sel.clone();
                div()
                    .id(SharedString::from(format!("mv-strip-{}", item.message_id)))
                    .relative()
                    .size(tile_sz)
                    .flex_shrink_0()
                    .rounded(theme.radius_sm)
                    .overflow_hidden()
                    .bg(theme.inset)
                    .border_2()
                    .border_color(if item.active {
                        theme.primary
                    } else {
                        theme.border_subtle
                    })
                    .cursor_pointer()
                    .on_click(move |_, w, cx| on_click(id_sel.clone(), w, cx))
                    .when_some(item.thumb, |el, src| {
                        el.child(img(src).size_full().object_fit(ObjectFit::Cover))
                    })
                    .when(item.is_video, |el| {
                        let dur = item
                            .duration_secs
                            .map(format_media_duration)
                            .unwrap_or_default();
                        el.child(
                            div()
                                .absolute()
                                .bottom(metrics.space_xxs())
                                .left(metrics.space_xxs())
                                .px(metrics.space_xxs())
                                .rounded_sm()
                                .bg(theme.scrim)
                                .flex()
                                .items_center()
                                .gap(metrics.space_xxs())
                                .child(
                                    svg()
                                        .path(IconName::Video.path())
                                        .size(icon_micro)
                                        .text_color(theme.primary_foreground),
                                )
                                .when(!dur.is_empty(), |r| {
                                    r.child(
                                        div()
                                            .font_family(theme.mono_font_family.clone())
                                            .text_size(metrics.text_micro())
                                            .text_color(theme.primary_foreground)
                                            .child(dur),
                                    )
                                }),
                        )
                    })
            }))
    });

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("media-viewer-overlay")
                    .w(viewport.width)
                    .h(viewport.height)
                    .bg(theme.canvas)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .when_some(header, |el, h| el.child(h))
                    .child(center_stage)
                    .when_some(filmstrip, |el, strip| el.child(strip))
                    .with_animation(
                        SharedString::from(format!("mv-enter-{}", props.open_seq)),
                        Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                        |el, delta| el.opacity(delta),
                    ),
            ),
    )
    .with_priority(40)
}

#[cfg(test)]
mod tests {
    use super::GalleryStep;
    #[test]
    fn only_plain_horizontal_arrows_navigate_the_gallery() {
        let step = |key| GalleryStep::from_key(&gpui::Keystroke::parse(key).unwrap());
        assert!(matches!(step("left"), Some(GalleryStep::Previous)));
        assert!(matches!(step("right"), Some(GalleryStep::Next)));
        for key in ["up", "down", "shift-left", "ctrl-right"] {
            assert!(step(key).is_none());
        }
    }
}
