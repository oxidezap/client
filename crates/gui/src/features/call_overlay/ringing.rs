//! Incoming and outgoing ringing stages inside `call_overlay`.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants as _};
use oxidezap_core::{IncomingCall, OutgoingCall};

use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{AvatarNode, ProductIcon, parts};

pub fn incoming(
    call: &IncomingCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let accept_entity = entity.clone();
    let decline_entity = entity;
    let kind = if call.is_video {
        crate::tr!(IncomingVideoCall)
    } else {
        crate::tr!(IncomingVoiceCall)
    };

    body(metrics)
        .child(pulsing_avatar(
            &call.caller_jid,
            &call.caller_name,
            metrics,
            cx,
        ))
        .child(identity(
            &call.caller_name,
            kind,
            call.is_video,
            metrics,
            cx,
        ))
        .child(
            div()
                .w_full()
                .flex()
                .gap(metrics.space_lg())
                .mt(metrics.space_xs())
                .child(
                    Button::new("call-decline")
                        .icon(ProductIcon::PhoneOff)
                        .label(crate::tr!(Decline))
                        .danger()
                        .outline()
                        .flex_1()
                        .h(metrics.call_action_height())
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            decline_entity.update(cx, |app, cx| app.decline_call(cx));
                        }),
                )
                .child(
                    Button::new("call-accept")
                        .icon(ProductIcon::Phone)
                        .label(crate::tr!(Accept))
                        .primary()
                        .flex_1()
                        .h(metrics.call_action_height())
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            accept_entity.update(cx, |app, cx| app.accept_call(cx));
                        }),
                ),
        )
        .child(hint(crate::tr!(EnterAcceptsEscDeclines), metrics, cx))
}

pub fn outgoing(
    call: &OutgoingCall,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let cancel_entity = entity;
    let status = crate::i18n::Language::current().outgoing_status(call.state);

    body(metrics)
        .child(pulsing_avatar(
            &call.recipient_jid,
            &call.recipient_name,
            metrics,
            cx,
        ))
        .child(identity(
            &call.recipient_name,
            status,
            call.is_video,
            metrics,
            cx,
        ))
        .child(
            div()
                .debug_selector(|| "call-cancel".into())
                .w_full()
                .flex()
                .justify_center()
                .mt(metrics.space_xs())
                .child(
                    Button::new("call-cancel")
                        .icon(ProductIcon::PhoneOff)
                        .label(crate::tr!(Cancel))
                        .danger()
                        .outline()
                        .flex_1()
                        .h(metrics.call_action_height())
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            cancel_entity.update(cx, |app, cx| app.hang_up(cx));
                        }),
                ),
        )
        .child(hint(crate::tr!(EscCancels), metrics, cx))
}

fn body(metrics: Metrics) -> gpui::Div {
    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xxl())
        .pt(metrics.space_xxl())
        .pb(metrics.space_xl())
}

fn pulsing_avatar(jid: &str, name: &str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .relative()
        .child(
            div()
                .absolute()
                .inset(-metrics.space_sm())
                .rounded_full()
                .border_1()
                .border_color(cx.theme().primary.opacity(0.35)),
        )
        .child(
            AvatarNode::new(jid.to_string(), name, metrics.avatar_call()).on(cx.theme().secondary),
        )
}

fn identity(
    name: &str,
    status: &str,
    is_video: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let icon: Icon = if is_video {
        ProductIcon::Video.into()
    } else {
        ProductIcon::Phone.into()
    };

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
                .child(name.to_string()),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(cx.theme().primary)
                .child(icon.size(metrics.icon_small()))
                .child(status.to_string()),
        )
}

fn hint(text: &str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(metrics.text_micro())
        .text_color(parts::subtle(cx))
        .child(text.to_string())
}
