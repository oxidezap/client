//! Business message header and footer rendering.

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, Styled as _, div,
    prelude::FluentBuilder as _,
};
use oxidezap_core::BusinessContent;

use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{BusinessText, RichTextTone, parts, render_message_segment_with_tone};

pub(super) fn render_header(
    parsed: Option<&BusinessText>,
    order: u64,
    is_from_me: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let fg = if is_from_me {
        product.on_message_sent()
    } else {
        product.on_message_received()
    };
    let tone = RichTextTone::from_me(is_from_me);
    let id = parsed
        .map(|p| p.header_id().clone())
        .unwrap_or_else(|| "business-header-unavailable".into());
    let selector = id.clone();
    div()
        .id(id)
        .debug_selector(move || selector.to_string())
        .min_w(Pixels::ZERO)
        .text_size(metrics.text_body())
        .text_color(fg)
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .when_some(parsed, |el, parsed| {
            el.when(!parsed.header().is_empty(), |el| {
                el.child(render_message_segment_with_tone(
                    parsed.header(),
                    parsed.header_key().clone(),
                    order.saturating_mul(3),
                    tone,
                    cx,
                ))
            })
        })
}

pub(super) fn render_footer(
    content: &BusinessContent,
    parsed: Option<&BusinessText>,
    order: u64,
    is_from_me: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let fg = if is_from_me {
        product.on_message_sent()
    } else {
        product.on_message_received()
    };
    let meta = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };
    let quote_bg = product.bubble_quote_bg(is_from_me);
    let tone = RichTextTone::from_me(is_from_me);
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
        .text_color(meta)
        .when_some(parsed, |el, parsed| {
            el.when(!parsed.footer().is_empty(), |el| {
                el.child(render_message_segment_with_tone(
                    parsed.footer(),
                    parsed.footer_key().clone(),
                    order.saturating_mul(3).saturating_add(2),
                    tone,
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
                .bg(quote_bg)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .child(div().text_color(fg).child(button.label.clone()))
                .child(button.action.unavailable_reason())
        }))
        .children(content.notice.clone())
}
