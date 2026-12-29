//! Video and group call layouts inside `call_overlay`.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _,
    StyledImage as _, div, img,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{Disableable as _, Icon, Selectable as _};
use oxidezap_core::{ActiveCall, VideoStream};

use super::active::live_header;
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{AvatarNode, ProductIcon, parts};

pub fn active_video(
    call: &ActiveCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    picture_height: Pixels,
    app: &WhatsAppApp,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .child(live_header(
            format!("{} · {}", call.peer_name, call.elapsed_label()),
            entity.clone(),
            metrics,
            app.call_maximized(cx),
            cx,
        ))
        .child(panes(call, app, metrics, picture_height, cx))
        .child(video_controls(call, entity, metrics, app, cx))
}

pub(super) fn picture_height(
    available: Pixels,
    controls: Pixels,
    normal: Pixels,
    maximized: bool,
) -> Pixels {
    let remaining = (available - controls).max(Pixels::ZERO);
    if maximized {
        remaining
    } else {
        normal.min(remaining)
    }
}

pub(super) fn panes(
    call: &ActiveCall,
    app: &WhatsAppApp,
    metrics: Metrics,
    height: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    let remote = app.call_picture(VideoStream::Remote, cx).cloned();
    let local = app.call_picture(VideoStream::Local, cx).cloned();
    div()
        .relative()
        .debug_selector(|| "call-video-panes".into())
        .m(metrics.space_lg())
        .h(height)
        .rounded(metrics.radius_lg())
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .overflow_hidden()
        .flex()
        .items_center()
        .justify_center()
        .child(match remote {
            Some(picture) => img(crate::video::video_image(picture))
                .size_full()
                .object_fit(gpui::ObjectFit::Contain)
                .into_any_element(),
            None => waiting_for(call, VideoStream::Remote, metrics, cx).into_any_element(),
        })
        .child(
            div()
                .absolute()
                .bottom(metrics.space_md())
                .right(metrics.space_md())
                .w(metrics.avatar_call())
                .h(metrics.avatar_call() * 0.75)
                .rounded(metrics.radius_sm())
                .bg(cx.theme().secondary)
                .border_1()
                .border_color(cx.theme().border)
                .overflow_hidden()
                .flex()
                .items_center()
                .justify_center()
                .child(match local {
                    Some(picture) => img(crate::video::video_image(picture))
                        .size_full()
                        .object_fit(gpui::ObjectFit::Contain)
                        .into_any_element(),
                    None => waiting_for(call, VideoStream::Local, metrics, cx).into_any_element(),
                }),
        )
}

fn waiting_for(
    call: &ActiveCall,
    stream: VideoStream,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let label = match (stream, call.video.is_on(stream)) {
        (_, true) => crate::tr!(ConnectingText),
        (VideoStream::Local, false) => crate::tr!(CameraOff),
        (VideoStream::Remote, false) => crate::tr!(NoCamera),
    };
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .children(match stream {
            VideoStream::Remote => Some(
                AvatarNode::new(
                    call.peer_jid.clone(),
                    &call.peer_name,
                    metrics.avatar_inline(),
                )
                .on(cx.theme().background),
            ),
            VideoStream::Local => None,
        })
        .child(placeholder(label, metrics, cx))
}

#[allow(dead_code)]
pub fn active_group(
    call: &ActiveCall,
    participants: &[(String, String)],
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    app: &WhatsAppApp,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .child(live_header(
            format!(
                "{} · {} · {}",
                call.peer_name,
                participants.len(),
                call.elapsed_label()
            ),
            entity.clone(),
            metrics,
            app.call_maximized(cx),
            cx,
        ))
        .child(
            div()
                .m(metrics.space_lg())
                .flex()
                .flex_wrap()
                .gap(metrics.space_md())
                .children(
                    participants
                        .iter()
                        .map(|(jid, name)| participant_tile(jid, name, metrics, cx)),
                ),
        )
        .child(video_controls(call, entity, metrics, app, cx))
}

#[allow(dead_code)]
fn participant_tile(jid: &str, name: &str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .w(metrics.call_card_width() * 0.45)
        .h(metrics.call_card_width() * 0.32)
        .rounded(metrics.radius_lg())
        .bg(cx.theme().background)
        .border_1()
        .border_color(cx.theme().border)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_md())
        .child(
            AvatarNode::new(jid.to_string(), name, metrics.avatar_inline())
                .on(cx.theme().background),
        )
        .child(
            div()
                .text_size(metrics.text_micro())
                .text_color(cx.theme().muted_foreground)
                .child(name.to_string()),
        )
}

fn camera_tooltip(on: bool, asked: bool) -> &'static str {
    match (on, asked) {
        (true, _) => crate::tr!(TurnTheCameraOff),
        (false, true) => crate::tr!(TheyAskedForVideoTurnTheCameraOn),
        (false, false) => crate::tr!(TurnTheCameraOn),
    }
}

fn placeholder(label: &str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(metrics.text_micro())
        .text_color(parts::faint(cx))
        .child(label.to_string())
}

fn video_controls(
    call: &ActiveCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    app: &WhatsAppApp,
    cx: &App,
) -> impl IntoElement + use<> {
    let mute_entity = entity.clone();
    let camera_entity = entity.clone();
    let end_entity = entity;
    let muted = call.muted;
    let camera_on = app.call_video_showing(cx);
    let asked = app.call_video_requested(cx);

    let round = |id: &'static str, icon: Icon, tip: &'static str| {
        parts::icon_button(id, icon, tip, metrics.call_control()).rounded_full()
    };

    div()
        .w_full()
        .debug_selector(|| "call-video-controls".into())
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(metrics.space_lg())
        .pb(metrics.space_xl())
        .child(
            round(
                "call-mute",
                if muted {
                    ProductIcon::MicOff.into()
                } else {
                    ProductIcon::Mic.into()
                },
                if muted {
                    crate::tr!(Unmute)
                } else {
                    crate::tr!(Mute)
                },
            )
            .selected(muted)
            .cursor_pointer()
            .on_click(move |_, _window, cx| {
                mute_entity.update(cx, |app, cx| app.toggle_call_muted(cx));
            }),
        )
        .child(
            round(
                "call-camera",
                if camera_on {
                    ProductIcon::Video.into()
                } else {
                    ProductIcon::VideoOff.into()
                },
                camera_tooltip(camera_on, asked),
            )
            .selected(camera_on || asked)
            .cursor_pointer()
            .on_click(move |_, _window, cx| {
                camera_entity.update(cx, |app, cx| app.toggle_call_video(cx));
            }),
        )
        .child(
            round(
                "call-grid",
                ProductIcon::Grid.into(),
                crate::tr!(GroupCallsAreNotSupportedYet),
            )
            .disabled(true),
        )
        .child(
            round(
                "call-add",
                ProductIcon::UserPlus.into(),
                crate::tr!(GroupCallsAreNotSupportedYet),
            )
            .disabled(true),
        )
        .child(
            round(
                "call-end",
                ProductIcon::PhoneOff.into(),
                crate::tr!(EndCall),
            )
            .danger()
            .cursor_pointer()
            .on_click(move |_, _window, cx| {
                end_entity.update(cx, |app, cx| app.hang_up(cx));
            }),
        )
}
