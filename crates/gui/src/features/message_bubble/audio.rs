//! Voice message player with waveform scrub bar and playback speed chip.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{
    App, Bounds, Entity, InteractiveElement as _, IntoElement, MouseButton, MouseDownEvent,
    ParentElement as _, Pixels, SharedString, Styled as _, canvas, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Disableable as _, Icon, IconName, Sizable as _};
use oxidezap_core::MediaContent;

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ProductIcon, parts};

const BARS: usize = 48;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AudioLoadState {
    Ready,
    Downloadable,
    Downloading,
    Preparing,
    Unavailable,
}

impl AudioLoadState {
    fn from_presence(
        has_data: bool,
        can_download: bool,
        is_downloading: bool,
        is_preparing: bool,
    ) -> Self {
        if is_preparing {
            Self::Preparing
        } else if is_downloading {
            Self::Downloading
        } else if has_data {
            Self::Ready
        } else if can_download {
            Self::Downloadable
        } else {
            Self::Unavailable
        }
    }

    fn status(self) -> Option<&'static str> {
        match self {
            Self::Ready => None,
            Self::Downloadable => Some(crate::tr!(Download)),
            Self::Downloading => Some(crate::tr!(Downloading)),
            Self::Preparing => Some(crate::tr!(Preparing)),
            Self::Unavailable => Some(crate::tr!(Unavailable)),
        }
    }

    fn can_activate(self) -> bool {
        matches!(self, Self::Ready | Self::Downloadable | Self::Preparing)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_audio_player(
    media_content: MediaContent,
    message_id: String,
    is_from_me: bool,
    listened: Option<&'static str>,
    is_playing: bool,
    audio: Option<super::AudioProgress>,
    speed: f32,
    is_downloading: bool,
    is_preparing: bool,
    entity: Entity<WhatsAppApp>,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let metrics = product.metrics;
    let meta = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };
    let has_data = media_content.has_data();
    let state = AudioLoadState::from_presence(
        has_data,
        media_content.can_download(),
        is_downloading,
        is_preparing,
    );

    let progress = audio.map_or(0.0, |audio| audio.fraction);
    let elapsed = audio
        .filter(|audio| audio.fraction > 0.0)
        .map(|audio| audio.elapsed_secs as u32);
    let duration = media_content.duration_secs;
    let bars = resample(media_content.waveform.as_ref().map(|w| w.as_slice()), BARS);

    div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .child(render_play_button(
            &media_content,
            message_id.clone(),
            is_playing,
            state,
            entity.clone(),
            metrics,
        ))
        .child(render_waveform(
            bars,
            progress,
            message_id.clone(),
            is_from_me,
            has_data && state == AudioLoadState::Ready,
            entity.clone(),
            metrics,
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .items_end()
                .flex_shrink_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(meta)
                .child(format_clock(elapsed.or(duration)))
                .when_some(listened, |el, label| {
                    el.child(
                        div()
                            .text_color(product.bubble_read_tick(is_from_me))
                            .child(label),
                    )
                })
                .children(state.status().map(|status| {
                    div()
                        .text_size(metrics.text_micro())
                        .text_color(meta)
                        .child(status)
                })),
        )
        .child(render_speed_chip(
            &message_id,
            is_from_me,
            speed,
            entity,
            metrics,
            cx,
        ))
}

fn render_play_button(
    media_content: &MediaContent,
    message_id: String,
    is_playing: bool,
    state: AudioLoadState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let data = media_content.data.clone();
    let downloadable = media_content.downloadable.clone();
    let id: SharedString = format!("play-{message_id}").into();
    let icon = match state {
        AudioLoadState::Ready => Icon::from(if is_playing {
            ProductIcon::Pause
        } else {
            ProductIcon::Play
        }),
        AudioLoadState::Downloadable => Icon::new(IconName::ArrowDown),
        AudioLoadState::Downloading => Icon::new(IconName::LoaderCircle),
        AudioLoadState::Preparing => Icon::from(if is_playing {
            ProductIcon::Pause
        } else {
            ProductIcon::Play
        }),
        AudioLoadState::Unavailable => Icon::from(ProductIcon::Play),
    };
    let tooltip = match state {
        AudioLoadState::Ready if is_playing => crate::tr!(Pause),
        AudioLoadState::Ready => crate::tr!(Play),
        AudioLoadState::Downloadable => crate::tr!(DownloadAudio),
        AudioLoadState::Downloading => crate::tr!(DownloadingAudio),
        AudioLoadState::Preparing if is_playing => crate::tr!(PauseWhenAudioIsReady),
        AudioLoadState::Preparing => crate::tr!(PlayWhenAudioIsReady),
        AudioLoadState::Unavailable => crate::tr!(AudioUnavailable),
    };

    Button::new(id)
        .icon(icon.size(metrics.icon_small()))
        .primary()
        .rounded_full()
        .w(metrics.avatar_inline())
        .h(metrics.avatar_inline())
        .disabled(!state.can_activate())
        .tooltip(tooltip)
        .when(state.can_activate(), |button| button.cursor_pointer())
        .on_click(move |_, _window, cx| {
            let message_id = message_id.clone();
            entity.update(cx, |app, cx| {
                if !data.is_empty() {
                    app.toggle_audio(message_id, (*data).clone(), cx);
                } else if let Some(dl) = downloadable.clone() {
                    app.toggle_audio_lazy(message_id, dl, cx);
                }
            });
        })
}

#[allow(clippy::too_many_arguments)]
fn render_waveform(
    bars: Vec<u8>,
    progress: f32,
    message_id: String,
    is_from_me: bool,
    can_seek: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let id: SharedString = format!("waveform-{message_id}").into();
    let seek_id = message_id;
    let height = metrics.waveform_height();
    let product = cx.product();
    let played = if is_from_me {
        product.on_message_sent()
    } else {
        cx.theme().primary
    };
    let remaining = if is_from_me {
        played.opacity(0.35)
    } else {
        parts::faint(cx)
    };
    let playhead = if is_from_me {
        played
    } else {
        product.on_message_received()
    };
    let count = bars.len().max(1);

    let strip: Rc<Cell<Bounds<Pixels>>> = Rc::new(Cell::new(Bounds::default()));
    let measured = strip.clone();

    div()
        .id(id)
        .relative()
        .flex_1()
        .min_w(Pixels::ZERO)
        .h(height)
        .flex()
        .items_center()
        .gap(metrics.waveform_bar_gap())
        .child(
            canvas(move |bounds, _, _| measured.set(bounds), |_, _, _, _| {})
                .absolute()
                .size_full(),
        )
        .when(can_seek, move |el| {
            el.cursor_pointer().on_mouse_down(
                MouseButton::Left,
                move |event: &MouseDownEvent, _w, cx| {
                    let fraction = seek_fraction(event.position.x, strip.get());
                    entity.update(cx, |app, cx| app.seek_audio(&seek_id, fraction, cx));
                },
            )
        })
        .children(bars.into_iter().enumerate().map(move |(ix, level)| {
            let position = (ix as f32 + 0.5) / count as f32;
            div()
                .w(metrics.waveform_bar_width())
                .h((height * (level as f32 / 100.0)).max(metrics.bar_thin()))
                .rounded_full()
                .bg(if position <= progress {
                    played
                } else {
                    remaining
                })
        }))
        .when(progress > 0.0, |el| {
            el.child(
                div()
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left(gpui::relative(progress))
                    .w(metrics.bar_thin())
                    .rounded_full()
                    .bg(playhead),
            )
        })
}

fn render_speed_chip(
    message_id: &str,
    is_from_me: bool,
    speed: f32,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let is_default = (speed - 1.0).abs() < f32::EPSILON;
    let product = cx.product();
    let on_bubble = if is_from_me {
        product.on_message_sent()
    } else {
        product.on_message_received()
    };
    let meta = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };

    Button::new(SharedString::from(format!("playback-speed-{message_id}")))
        .label(format_speed(speed))
        .ghost()
        .xsmall()
        .rounded_full()
        .bg(product.bubble_quote_bg(is_from_me))
        .border_1()
        .border_color(parts::border_subtle(cx))
        .flex_shrink_0()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(metrics.text_micro())
        .text_color(if is_default { meta } else { on_bubble })
        .tooltip(crate::tr!(PlaybackSpeed))
        .cursor_pointer()
        .on_click(move |_, _window, cx| {
            entity.update(cx, |app, cx| app.cycle_playback_speed(cx));
        })
}

pub fn seek_fraction(x: Pixels, bounds: Bounds<Pixels>) -> f32 {
    let width = f32::from(bounds.size.width);
    if width <= 0.0 {
        return 0.0;
    }
    ((f32::from(x) - f32::from(bounds.origin.x)) / width).clamp(0.0, 1.0)
}

pub fn resample(source: Option<&[u8]>, target: usize) -> Vec<u8> {
    const FLAT: u8 = 30;

    let Some(source) = source.filter(|s| !s.is_empty()) else {
        return vec![FLAT; target];
    };
    (0..target)
        .map(|ix| {
            let start = ix * source.len() / target;
            let end = ((ix + 1) * source.len())
                .div_ceil(target)
                .clamp(start + 1, source.len());
            let slice = &source[start..end];
            let sum: u32 = slice.iter().map(|&v| u32::from(v)).sum();
            (sum / slice.len() as u32).min(100) as u8
        })
        .collect()
}

fn format_clock(secs: Option<u32>) -> String {
    match secs {
        Some(secs) => oxidezap_core::format_duration(secs),
        None => "--:--".to_string(),
    }
}

fn format_speed(speed: f32) -> String {
    if (speed.fract()).abs() < f32::EPSILON {
        format!("{speed:.0}×")
    } else {
        format!("{speed:.1}×")
    }
}

pub(super) fn played_label(
    from_me: bool,
    status: oxidezap_core::MessageStatus,
) -> Option<&'static str> {
    (status == oxidezap_core::MessageStatus::Played).then_some(if from_me {
        "Played by recipient"
    } else {
        "Listened"
    })
}
