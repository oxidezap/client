//! The quote bar inside a reply bubble.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, SharedString,
    StatefulInteractiveElement as _, Styled as _, div,
};
use oxidezap_core::{QuotedMessage, plain_message_text};

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::parts;

pub fn render_quote(
    quoted: &QuotedMessage,
    sender_is_self: bool,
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
    let name: SharedString = crate::i18n::Language::current()
        .quote_author(quoted, sender_is_self)
        .to_owned()
        .into();
    let summary: SharedString =
        plain_message_text(crate::i18n::Language::current().quoted_summary(quoted))
            .into_owned()
            .into();

    div()
        .id(SharedString::from(format!("quote-{target}")))
        .w_full()
        .flex()
        .items_stretch()
        .gap(metrics.space_md())
        .px(metrics.space_sm())
        .py(metrics.space_xs())
        .rounded(metrics.radius_sm())
        .bg(quote_bg)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            div()
                .w(metrics.selection_bar_width())
                .flex_shrink_0()
                .rounded_full()
                .bg(speaker),
        )
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(speaker)
                        .child(name),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(summary_color)
                        .child(summary),
                ),
        )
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
