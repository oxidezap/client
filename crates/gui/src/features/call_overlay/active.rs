//! Connected audio call view inside `call_overlay`.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{Disableable as _, Icon, IconName, Selectable as _, Sizable as _};
use oxidezap_core::ActiveCall;

use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{AvatarNode, ProductIcon, parts};

pub fn live_header(
    label: String,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    maximized: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let minimize_entity = entity.clone();
    let maximize_entity = entity.clone();
    let end_entity = entity;

    div()
        .flex()
        .debug_selector(|| "call-live-header".into())
        .flex_shrink_0()
        .items_center()
        .justify_between()
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(
            div()
                .flex()
                .min_w(Pixels::ZERO)
                .flex_1()
                .items_center()
                .gap(metrics.space_md())
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(cx.theme().primary)
                .child(
                    div()
                        .size(metrics.dot())
                        .rounded_full()
                        .bg(cx.theme().primary),
                )
                .child(parts::one_line().child(label)),
        )
        .child(
            div()
                .flex()
                .gap(metrics.space_xxs())
                .flex_shrink_0()
                .child(
                    gpui_component::button::Button::new("call-maximize")
                        .icon(if maximized {
                            IconName::Minimize
                        } else {
                            IconName::Maximize
                        })
                        .ghost()
                        .xsmall()
                        .tooltip(if maximized {
                            crate::tr!(RestoreCallView)
                        } else {
                            crate::tr!(MaximizeCallView)
                        })
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            maximize_entity.update(cx, |app, cx| app.toggle_call_maximized(cx));
                        }),
                )
                .child(
                    gpui_component::button::Button::new("call-minimize")
                        .icon(ProductIcon::MinimizeCard)
                        .ghost()
                        .xsmall()
                        .tooltip(crate::tr!(Minimise))
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            minimize_entity.update(cx, |app, cx| app.set_call_minimized(true, cx));
                        }),
                )
                .child(
                    gpui_component::button::Button::new("call-close")
                        .icon(ProductIcon::PhoneOff)
                        .ghost()
                        .xsmall()
                        .tooltip(crate::tr!(EndCall))
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            end_entity.update(cx, |app, cx| app.hang_up(cx));
                        }),
                ),
        )
}

pub fn active_audio(
    call: &ActiveCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    asked_for_video: bool,
    camera_coming_on: bool,
    maximized: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .child(live_header(
            crate::tr!(OnCall).to_string(),
            entity.clone(),
            metrics,
            maximized,
            cx,
        ))
        .child(
            div()
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_lg())
                .px(metrics.space_xxl())
                .pt(metrics.space_xl())
                .pb(metrics.space_xl())
                .child(
                    AvatarNode::new(
                        call.peer_jid.clone(),
                        &call.peer_name,
                        metrics.avatar_call(),
                    )
                    .on(cx.theme().popover),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .text_size(metrics.text_heading())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(cx.theme().foreground)
                                .child(call.peer_name.clone()),
                        )
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_strong())
                                .text_color(cx.theme().primary)
                                .child(call.elapsed_label()),
                        ),
                )
                .child(
                    div()
                        .id("call-mic-state")
                        .tooltip({
                            let label = if call.muted {
                                crate::tr!(YourMicrophoneIsMuted)
                            } else {
                                crate::tr!(YourMicrophoneIsOn)
                            };
                            move |window, cx| {
                                gpui_component::tooltip::Tooltip::new(label).build(window, cx)
                            }
                        })
                        .child(mic_state(call.muted, metrics, cx)),
                )
                .child(controls(
                    call,
                    entity,
                    metrics,
                    asked_for_video,
                    camera_coming_on,
                    cx,
                )),
        )
}

fn mic_state(muted: bool, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    const LEVELS: [f32; 8] = [0.35, 0.7, 1.0, 0.5, 0.85, 0.4, 0.95, 0.6];
    let full: Pixels = metrics.space_xxl();
    let colour = if muted {
        parts::faint(cx)
    } else {
        cx.theme().primary
    };

    div()
        .h(full)
        .flex()
        .items_center()
        .justify_center()
        .gap(metrics.space_xs())
        .children(LEVELS.into_iter().map(move |level| {
            div()
                .w(metrics.bar())
                .h(if muted { metrics.bar() } else { full * level })
                .rounded_full()
                .bg(colour)
        }))
}

fn controls(
    call: &ActiveCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    asked: bool,
    coming_on: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let mute_entity = entity.clone();
    let camera_entity = entity.clone();
    let end_entity = entity;
    let muted = call.muted;

    let round = |id: &'static str, icon: Icon, tip: &'static str| {
        parts::icon_button(id, icon, tip, metrics.call_control()).rounded_full()
    };

    div()
        .w_full()
        .flex()
        .items_start()
        .justify_center()
        .gap(metrics.space_lg())
        .child(labelled(
            if muted {
                crate::tr!(Unmute)
            } else {
                crate::tr!(Mute)
            },
            metrics,
            cx,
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
        ))
        .child(labelled(
            crate::tr!(Output),
            metrics,
            cx,
            round(
                "call-audio-device",
                ProductIcon::Volume.into(),
                crate::tr!(ChoosingAnOutputDeviceIsNotSupportedYet),
            )
            .disabled(true),
        ))
        .child(labelled(
            crate::tr!(Video),
            metrics,
            cx,
            round(
                "call-video",
                ProductIcon::Video.into(),
                if coming_on {
                    crate::tr!(TurningTheCameraOn)
                } else if asked {
                    crate::tr!(TheyAskedForVideoTurnTheCameraOn)
                } else {
                    crate::tr!(TurnTheCameraOn)
                },
            )
            .selected(asked || coming_on)
            .cursor_pointer()
            .on_click(move |_, _window, cx| {
                camera_entity.update(cx, |app, cx| app.toggle_call_video(cx));
            }),
        ))
        .child(labelled(
            crate::tr!(Add),
            metrics,
            cx,
            round(
                "call-add",
                ProductIcon::UserPlus.into(),
                crate::tr!(GroupCallsAreNotSupportedYet),
            )
            .disabled(true),
        ))
        .child(labelled(
            crate::tr!(End),
            metrics,
            cx,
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
        ))
}

fn labelled<C: IntoElement>(
    label: &'static str,
    metrics: Metrics,
    cx: &App,
    control: C,
) -> impl IntoElement + use<C> {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_xxs())
        .child(control)
        .child(
            div()
                .text_size(metrics.text_micro())
                .text_color(parts::subtle(cx))
                .child(label),
        )
}
