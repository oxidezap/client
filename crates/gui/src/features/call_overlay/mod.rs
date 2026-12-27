//! Floating / mobile call overlay card (`OverlayLayer` + `Card` + `AvatarNode`).

mod active;
mod ringing;
mod video;

use gpui::{
    AnyElement, App, AppContext as _, DragMoveEvent, Entity, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{IconName, Selectable as _};
use oxidezap_core::{ActiveCall, CallState, Stage};

use crate::state::{AcceptCall, CALL_CONTEXT, CallCard, DeclineCall, ToggleMute, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{ActionButton, AvatarNode, ProductIcon, ResponsiveLayout, parts};

#[derive(Clone)]
struct CallCardDrag;

struct DragPreview;

impl gpui::Render for DragPreview {
    fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
        gpui::Empty
    }
}

/// Renders the floating or mobile-banner call overlay over the workspace.
pub fn render_call_overlay(
    app: &mut WhatsAppApp,
    window: &mut Window,
    cx: &mut gpui::Context<WhatsAppApp>,
) -> Option<AnyElement> {
    let layout = app.responsive_layout(window, cx);
    let call_focus = app.call_focus().clone();
    render_call_card(
        app.call_state(cx),
        app.call_card(cx),
        cx.entity().clone(),
        &call_focus,
        layout,
        app,
        cx,
    )
}

pub fn render_call_card(
    state: &CallState,
    card: &CallCard,
    entity: Entity<WhatsAppApp>,
    focus_handle: &gpui::FocusHandle,
    layout: ResponsiveLayout,
    app: &WhatsAppApp,
    cx: &App,
) -> Option<AnyElement> {
    let stage = state.stage()?;
    let metrics = *layout.metrics();

    if layout.is_mobile() && !card.is_maximized() {
        let waiting = state
            .waiting()
            .map(|waiting| waiting_strip(waiting.caller_name(), entity.clone(), metrics, cx));
        let panes = stage
            .active()
            .filter(|call| call.shows_video())
            .map(|call| {
                div().w_full().bg(cx.theme().popover).child(video::panes(
                    call,
                    app,
                    metrics,
                    layout.viewport().height * 0.4,
                    cx,
                ))
            });
        return Some(
            div()
                .absolute()
                .top_0()
                .left_0()
                .right_0()
                .flex()
                .flex_col()
                .items_center()
                .child(mobile_banner(
                    stage,
                    entity,
                    focus_handle,
                    metrics,
                    app.call_video_requested(cx),
                    app.call_video_showing(cx),
                    cx,
                ))
                .children(panes)
                .children(waiting)
                .into_any_element(),
        );
    }

    let inset = metrics.space_xxl();
    let offset = if card.is_maximized() {
        gpui::Point::default()
    } else {
        card.drawn_offset(layout.viewport(), inset)
    };
    let measurement = card.measurement();
    let body = if card.is_minimized() {
        minimized_pill(stage, entity.clone(), metrics, cx).into_any_element()
    } else {
        expanded_card(stage, card, entity.clone(), layout, metrics, app, cx).into_any_element()
    };
    let waiting = state
        .waiting()
        .map(|waiting| waiting_strip(waiting.caller_name(), entity.clone(), metrics, cx));

    Some(
        div()
            .id("call-card")
            .key_context(CALL_CONTEXT)
            .track_focus(focus_handle)
            .absolute()
            .top(inset + offset.y)
            .right(inset - offset.x)
            .on_action({
                let entity = entity.clone();
                move |_: &AcceptCall, _window, cx| {
                    entity.update(cx, |app, cx| app.accept_call(cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &ToggleMute, _window, cx| {
                    entity.update(cx, |app, cx| app.toggle_call_muted(cx));
                }
            })
            .on_action({
                let entity = entity.clone();
                move |_: &DeclineCall, _window, cx| {
                    entity.update(cx, |app, cx| app.hang_up(cx));
                }
            })
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .items_end()
            .child(
                gpui::canvas(
                    move |bounds, _window, _cx| measurement.set(bounds.size),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .child(body)
            .children(waiting)
            .into_any_element(),
    )
}

fn waiting_strip(
    caller_name: &str,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let label = crate::tr!(also_calling, crate::utils::capped_name(caller_name));

    div()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .pl(metrics.space_lg())
        .pr(metrics.space_md())
        .py(metrics.space_sm())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .shadow_lg()
        .child(
            div()
                .text_size(metrics.text_meta())
                .text_color(cx.theme().popover_foreground)
                .child(label),
        )
        .child(
            ActionButton::new("waiting-decline")
                .danger()
                .small(true)
                .icon(ProductIcon::PhoneOff)
                .tooltip(crate::tr!(DeclineTheWaitingCall))
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.decline_waiting_call(cx));
                }),
        )
}

fn expanded_card(
    stage: &Stage,
    card: &CallCard,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    app: &WhatsAppApp,
    cx: &App,
) -> impl IntoElement + use<> {
    let wide = stage
        .active()
        .map_or_else(|| stage.is_video(), ActiveCall::shows_video);
    let available = gpui::Size {
        width: (layout.viewport().width - metrics.space_xxl() * 2.0).max(Pixels::ZERO),
        height: (layout.viewport().height - metrics.space_xxl() * 2.0).max(Pixels::ZERO),
    };
    let width = if card.is_maximized() {
        available.width
    } else if wide {
        metrics.call_card_width_wide()
    } else {
        metrics.call_card_width()
    }
    .min(available.width);

    let body = match stage {
        Stage::Incoming(call) => {
            ringing::incoming(call, entity.clone(), metrics, cx).into_any_element()
        }
        Stage::Outgoing(call) => {
            ringing::outgoing(call, entity.clone(), metrics, cx).into_any_element()
        }
        Stage::Active(call) if call.shows_video() => {
            let waiting_height = if app.call_state(cx).waiting().is_some() {
                metrics.touch_target() + metrics.space_lg()
            } else {
                Pixels::ZERO
            };
            let reserved = waiting_height
                + metrics.call_drag_handle_height()
                + metrics.touch_target()
                + metrics.call_control()
                + metrics.space_xl() * 4.0;
            let picture_height = video::picture_height(
                available.height,
                reserved,
                metrics.call_card_width() * 0.62,
                card.is_maximized(),
            );
            video::active_video(call, entity.clone(), metrics, picture_height, app, cx)
                .into_any_element()
        }
        Stage::Active(call) => active::active_audio(
            call,
            entity.clone(),
            metrics,
            app.call_video_requested(cx),
            app.call_video_showing(cx),
            card.is_maximized(),
            cx,
        )
        .into_any_element(),
    };

    div()
        .w(width)
        .rounded(metrics.radius_xl())
        .bg(cx.theme().popover)
        .text_color(cx.theme().popover_foreground)
        .border_1()
        .border_color(if stage.active().is_some() {
            cx.theme().primary.opacity(0.45)
        } else {
            cx.theme().border
        })
        .shadow_2xl()
        .overflow_hidden()
        .when(!card.is_maximized(), |el| {
            el.child(drag_handle(card, entity.clone(), layout, metrics, cx))
        })
        .child(body)
}

fn drag_handle(
    card: &CallCard,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let move_entity = entity.clone();
    let down_entity = entity.clone();
    let up_entity = entity;
    let viewport = layout.viewport();
    let inset = metrics.space_xxl();
    let dot = parts::faint(cx);

    div()
        .id("call-card-handle")
        .h(metrics.call_drag_handle_height())
        .flex()
        .items_center()
        .justify_center()
        .gap(metrics.space_xs())
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .cursor(if card.is_dragging() {
            gpui::CursorStyle::ClosedHand
        } else {
            gpui::CursorStyle::OpenHand
        })
        .on_mouse_down(gpui::MouseButton::Left, move |event, _window, cx| {
            down_entity.update(cx, |app, cx| app.begin_call_drag(event.position, cx));
        })
        .on_drag(CallCardDrag, |_, _, _window, cx| cx.new(|_| DragPreview))
        .on_drag_move(move |event: &DragMoveEvent<CallCardDrag>, _window, cx| {
            move_entity.update(cx, |app, cx| {
                app.drag_call_card(event.event.position, viewport, inset, cx)
            });
        })
        .on_mouse_up(gpui::MouseButton::Left, move |_, _window, cx| {
            up_entity.update(cx, |app, cx| app.end_call_drag(cx));
        })
        .children((0..4).map(|_| div().size(metrics.dot_small()).rounded_full().bg(dot)))
}

fn minimized_pill(
    stage: &Stage,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let expand_entity = entity.clone();
    let end_entity = entity;
    let name = crate::utils::capped_name(stage.peer_name());
    let detail = stage
        .active()
        .map(|call| call.elapsed_label())
        .unwrap_or_else(|| "ringing".to_string());

    div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .pl(metrics.space_lg())
        .pr(metrics.space_md())
        .py(metrics.space_md())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().primary.opacity(0.45))
        .shadow_2xl()
        .child(
            AvatarNode::new(stage.peer_jid().to_string(), &name, metrics.avatar_inline())
                .on(cx.theme().popover),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .min_w(Pixels::ZERO)
                .max_w(metrics.text_secondary() * 12.0)
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(name),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .text_color(cx.theme().primary)
                        .child(detail),
                ),
        )
        .child(
            ActionButton::new("call-expand")
                .ghost()
                .small(true)
                .icon(IconName::Maximize)
                .tooltip(crate::tr!(ReturnToCall))
                .on_click(move |_, _window, cx| {
                    expand_entity.update(cx, |app, cx| app.set_call_minimized(false, cx));
                }),
        )
        .child(
            ActionButton::new("call-end")
                .danger()
                .small(true)
                .icon(ProductIcon::PhoneOff)
                .tooltip(crate::tr!(EndCall))
                .on_click(move |_, _window, cx| {
                    end_entity.update(cx, |app, cx| app.hang_up(cx));
                }),
        )
}

fn mobile_banner(
    stage: &Stage,
    entity: Entity<WhatsAppApp>,
    focus_handle: &gpui::FocusHandle,
    metrics: Metrics,
    asked_for_video: bool,
    showing_video: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let accept_entity = entity.clone();
    let camera_entity = entity.clone();
    let end_entity = entity.clone();
    let action_entity = entity;
    let camera = stage.active().map(|_| showing_video);
    let is_incoming = stage.is_incoming();
    let name = stage.peer_name().to_string();
    let detail = match stage {
        Stage::Active(call) => call.elapsed_label(),
        Stage::Incoming(_) => crate::tr!(IncomingCall).to_string(),
        Stage::Outgoing(call) => outgoing_label(call).to_string(),
    };

    div()
        .id("call-banner")
        .key_context(CALL_CONTEXT)
        .track_focus(focus_handle)
        .on_action({
            let entity = action_entity.clone();
            move |_: &AcceptCall, _window, cx| {
                entity.update(cx, |app, cx| app.accept_call(cx));
            }
        })
        .on_action({
            let entity = action_entity.clone();
            move |_: &ToggleMute, _window, cx| {
                entity.update(cx, |app, cx| app.toggle_call_muted(cx));
            }
        })
        .on_action({
            let entity = action_entity;
            move |_: &DeclineCall, _window, cx| {
                entity.update(cx, |app, cx| app.hang_up(cx));
            }
        })
        .w_full()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xl())
        .py(metrics.space_lg())
        .bg(cx.theme().popover)
        .border_b_1()
        .border_color(cx.theme().primary.opacity(0.45))
        .child(
            AvatarNode::new(stage.peer_jid().to_string(), &name, metrics.avatar_inline())
                .on(cx.theme().popover),
        )
        .child(
            parts::detail_stack()
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(cx.theme().foreground)
                        .child(name),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .text_color(cx.theme().primary)
                        .child(detail),
                ),
        )
        .when(is_incoming, |el| {
            el.child(
                ActionButton::new("call-accept")
                    .primary()
                    .icon(ProductIcon::Phone)
                    .tooltip(crate::tr!(Accept))
                    .size(metrics.touch_target())
                    .on_click(move |_, _window, cx| {
                        accept_entity.update(cx, |app, cx| app.accept_call(cx));
                    }),
            )
        })
        .children(camera.map(|on| {
            gpui_component::button::Button::new("call-camera")
                .icon(if on {
                    ProductIcon::Video
                } else {
                    ProductIcon::VideoOff
                })
                .ghost()
                .selected(on || asked_for_video)
                .tooltip(if on {
                    crate::tr!(TurnTheCameraOff)
                } else if asked_for_video {
                    crate::tr!(TheyAskedForVideoTurnTheCameraOn)
                } else {
                    crate::tr!(TurnTheCameraOn)
                })
                .h(metrics.touch_target())
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    camera_entity.update(cx, |app, cx| app.toggle_call_video(cx));
                })
        }))
        .child(
            ActionButton::new("call-hang-up")
                .danger()
                .icon(ProductIcon::PhoneOff)
                .tooltip(match stage {
                    Stage::Incoming(_) => crate::tr!(Decline),
                    Stage::Outgoing(_) => crate::tr!(Cancel),
                    Stage::Active(_) => crate::tr!(EndCall),
                })
                .size(metrics.touch_target())
                .on_click(move |_, _window, cx| {
                    end_entity.update(cx, |app, cx| app.hang_up(cx));
                }),
        )
}

fn outgoing_label(call: &oxidezap_core::OutgoingCall) -> &'static str {
    use oxidezap_core::OutgoingCallState;
    match call.state {
        OutgoingCallState::Initiating => crate::tr!(Calling),
        OutgoingCallState::Ringing => crate::tr!(Ringing),
        OutgoingCallState::Connected => "connected",
        OutgoingCallState::Declined => "declined",
        OutgoingCallState::Timeout => crate::tr!(NoAnswer),
    }
}
