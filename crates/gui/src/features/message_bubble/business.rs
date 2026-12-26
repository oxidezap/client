//! Business message header and footer rendering.

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use oxidezap_core::BusinessContent;

use crate::theme::Metrics;
use crate::ui::{BusinessText, render_message_segment};

pub(super) fn render_header(
    parsed: Option<&BusinessText>,
    order: u64,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = parsed
        .map(|p| p.header_id().clone())
        .unwrap_or_else(|| "business-header-unavailable".into());
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .min_w(Pixels::ZERO)
        .text_size(metrics.text_body())
        .text_color(cx.theme().foreground)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .when_some(parsed, |el, parsed| {
            el.when(!parsed.header().is_empty(), |el| {
                el.child(render_message_segment(
                    parsed.header(),
                    parsed.header_key().clone(),
                    order.saturating_mul(3),
                    cx,
                ))
            })
        })
}

pub(super) fn render_footer(
    content: &BusinessContent,
    parsed: Option<&BusinessText>,
    order: u64,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let id = parsed
        .map(|p| p.footer_id().clone())
        .unwrap_or_else(|| "business-footer-unavailable".into());
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .flex()
        .flex_col()
        .min_w(Pixels::ZERO)
        .gap(metrics.space_xs())
        .text_size(metrics.text_small())
        .text_color(cx.theme().muted_foreground)
        .when_some(parsed, |el, parsed| {
            el.when(!parsed.footer().is_empty(), |el| {
                el.child(render_message_segment(
                    parsed.footer(),
                    parsed.footer_key().clone(),
                    order.saturating_mul(3).saturating_add(2),
                    cx,
                ))
            })
        })
        .children(content.buttons.iter().enumerate().map(|(ix, button)| {
            let id = parsed
                .and_then(|p| p.button_ids().get(ix))
                .cloned()
                .unwrap_or_else(|| format!("business-choice-{ix}").into());
            let selector = id.clone();
            div()
                .id(id)
                .debug_selector(move || selector.to_string())
                .flex()
                .flex_col()
                .min_w(Pixels::ZERO)
                .p(metrics.space_xs())
                .rounded(metrics.radius_sm())
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    div()
                        .text_color(cx.theme().foreground)
                        .child(button.label.clone()),
                )
                .child(button.action.unavailable_reason())
        }))
        .children(content.notice.clone())
}
