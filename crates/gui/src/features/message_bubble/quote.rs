//! The quote bar inside a reply bubble, including media thumbnails for
//! images, videos, audio duration badges, and static/animated WebP stickers.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, div, img,
    prelude::FluentBuilder as _,
};
use gpui_component::Icon;
use oxidezap_core::{QuotedKind, QuotedMessage, format_duration, plain_message_text};

use crate::retained_image::RetainedImage;
use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ProductIcon, parts, sticker};

/// Decoded media preview attached to a quoted message bar.
#[derive(Clone, Default)]
pub struct QuotedMediaPreview {
    pub image: Option<RetainedImage>,
    pub is_animated_sticker: bool,
    pub duration_secs: Option<u32>,
}

#[allow(clippy::too_many_arguments)]
pub fn render_quote(
    quoted: &QuotedMessage,
    media_preview: Option<QuotedMediaPreview>,
    sender_is_self: bool,
    sender_phone: Option<String>,
    is_from_me: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let target = quoted.message_id.clone();
    let is_status = quoted.remote_jid.as_deref() == Some(oxidezap_core::STATUS_BROADCAST_JID);
    let product = cx.product();
    let quote_bg = product.bubble_quote_bg(is_from_me);
    let speaker = product.bubble_quote_speaker(&quoted.sender, is_from_me);
    let summary_color = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };
    let raw_name = crate::i18n::Language::current()
        .quote_author(quoted, sender_is_self)
        .to_owned();
    let sender_phone = (!sender_is_self).then_some(sender_phone).flatten();
    let author_label =
        if sender_phone.is_some() && !raw_name.starts_with('+') && !raw_name.starts_with('~') {
            format!("~ {raw_name}")
        } else {
            raw_name
        };

    let duration = media_preview
        .as_ref()
        .and_then(|p| p.duration_secs)
        .or(quoted.duration_secs);
    let is_animated_sticker = media_preview
        .as_ref()
        .is_some_and(|p| p.is_animated_sticker)
        || quoted.is_animated;

    let base_summary =
        plain_message_text(crate::i18n::Language::current().quoted_summary(quoted)).into_owned();
    let summary = match (quoted.kind, duration) {
        (Some(QuotedKind::Audio), Some(secs)) if quoted.preview.is_empty() => {
            format!("{} ({})", base_summary, format_duration(secs))
        }
        (Some(QuotedKind::Video), Some(secs)) if quoted.preview.is_empty() => {
            format!("{} ({})", base_summary, format_duration(secs))
        }
        (Some(QuotedKind::Sticker), _) if quoted.preview.is_empty() && is_animated_sticker => {
            "Sticker".to_string()
        }
        _ => base_summary,
    };

    let kind_icon = quoted.kind.map(|kind| match kind {
        QuotedKind::Image => ProductIcon::Image,
        QuotedKind::Video => ProductIcon::Film,
        QuotedKind::Audio => ProductIcon::Mic,
        QuotedKind::Document => ProductIcon::FileText,
        QuotedKind::Sticker => ProductIcon::Sticker,
    });

    let thumb_size = metrics.thumb_md();
    let trailing_preview = match quoted.kind {
        Some(QuotedKind::Image) => {
            let preview_el =
                if let Some(cached) = media_preview.as_ref().and_then(|p| p.image.clone()) {
                    img(cached.source(false))
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .bg(quote_bg)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(ProductIcon::Image)
                                .size(metrics.icon())
                                .text_color(summary_color),
                        )
                        .into_any_element()
                };
            Some(
                div()
                    .size(thumb_size)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(preview_el)
                    .into_any_element(),
            )
        }
        Some(QuotedKind::Video) => {
            let scrim = parts::scrim(cx);
            let on_scrim = parts::on_scrim(cx);
            let preview_el =
                if let Some(cached) = media_preview.as_ref().and_then(|p| p.image.clone()) {
                    img(cached.source(false))
                        .size_full()
                        .object_fit(gpui::ObjectFit::Cover)
                        .into_any_element()
                } else {
                    div().size_full().bg(quote_bg).into_any_element()
                };
            Some(
                div()
                    .relative()
                    .size(thumb_size)
                    .flex_shrink_0()
                    .overflow_hidden()
                    .child(preview_el)
                    .child(
                        div()
                            .absolute()
                            .inset_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .size(metrics.icon() * 1.35)
                                    .rounded_full()
                                    .bg(scrim)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(ProductIcon::Play)
                                            .size(metrics.icon_small() * 0.85)
                                            .text_color(on_scrim),
                                    ),
                            ),
                    )
                    .into_any_element(),
            )
        }
        Some(QuotedKind::Sticker) => {
            let sticker_id = SharedString::from(format!("quote-sticker-{target}"));
            let preview_el =
                if let Some(cached) = media_preview.as_ref().and_then(|p| p.image.clone()) {
                    let is_webp = cached.bytes.len() >= 12
                        && &cached.bytes[0..4] == b"RIFF"
                        && &cached.bytes[8..12] == b"WEBP";
                    if is_webp {
                        sticker(sticker_id, cached).into_any_element()
                    } else {
                        img(cached.source(false))
                            .size_full()
                            .object_fit(gpui::ObjectFit::Contain)
                            .into_any_element()
                    }
                } else {
                    div()
                        .size_full()
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(ProductIcon::Sticker)
                                .size(metrics.icon())
                                .text_color(summary_color),
                        )
                        .into_any_element()
                };
            Some(
                div()
                    .size(thumb_size)
                    .flex_shrink_0()
                    .p(metrics.space_xxs())
                    .overflow_hidden()
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(preview_el)
                    .into_any_element(),
            )
        }
        _ => None,
    };

    div()
        .id(SharedString::from(format!("quote-{target}")))
        .w_full()
        .overflow_hidden()
        .flex()
        .items_stretch()
        .rounded(metrics.radius_sm())
        .bg(quote_bg)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            div()
                .w(metrics.selection_bar_width())
                .flex_shrink_0()
                .bg(speaker),
        )
        .child(
            parts::detail_stack()
                .px(metrics.space_sm())
                .py(metrics.space_xxs())
                .gap(Pixels::ZERO)
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_sm())
                        .child(
                            div()
                                .min_w(Pixels::ZERO)
                                .overflow_hidden()
                                .text_size(metrics.text_small())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(speaker)
                                .child(crate::emoji::render_inline_text(
                                    author_label,
                                    metrics.text_small() * 1.28,
                                )),
                        )
                        .when_some(sender_phone, |el, phone| {
                            let phone_entity = entity.clone();
                            let copy_num = phone.clone();
                            el.child(
                                div()
                                    .id(SharedString::from(format!("quote-phone-{target}")))
                                    .flex_shrink_0()
                                    .whitespace_nowrap()
                                    .cursor_pointer()
                                    .text_size(metrics.text_micro())
                                    .text_color(summary_color)
                                    .hover(|s| s.underline())
                                    .tooltip(|window, cx| {
                                        parts::smart_tooltip("Click to copy number", window, cx)
                                    })
                                    .on_click(move |_, _window, cx| {
                                        cx.stop_propagation();
                                        phone_entity.update(cx, |app, cx| {
                                            app.copy_phone_number(&copy_num, cx);
                                        });
                                    })
                                    .child(phone),
                            )
                        }),
                )
                .child(
                    div()
                        .w_full()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .when_some(kind_icon, |el, icon| {
                            el.child(
                                Icon::new(icon)
                                    .size(metrics.icon_small())
                                    .flex_shrink_0()
                                    .text_color(summary_color),
                            )
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_secondary())
                                .text_color(summary_color)
                                .child(crate::emoji::render_inline_text(
                                    summary,
                                    metrics.text_secondary() * 1.32,
                                )),
                        ),
                ),
        )
        .children(trailing_preview)
        .cursor_pointer()
        .hover(move |s| s.bg(quote_bg.opacity(0.85)))
        .on_click(move |_, window, cx| {
            entity.update(cx, |app, cx| {
                if is_status {
                    app.open_quoted_status(&target, window, cx);
                } else {
                    app.jump_to_message(&target, cx);
                }
            });
        })
}
