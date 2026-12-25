//! The quote bar inside a reply bubble.

use gpui::{App, Entity, IntoElement, ParentElement as _, SharedString, Styled as _, div};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use oxidezap_core::{QuotedMessage, plain_message_text};

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::parts;

pub fn render_quote(
    quoted: &QuotedMessage,
    sender_is_self: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let target = quoted.message_id.clone();
    let is_status = quoted.remote_jid.as_deref() == Some(oxidezap_core::STATUS_BROADCAST_JID);
    let hue = cx.product().speaker(&quoted.sender);
    let name: SharedString = crate::i18n::Language::current()
        .quote_author(quoted, sender_is_self)
        .to_owned()
        .into();
    let summary: SharedString =
        plain_message_text(crate::i18n::Language::current().quoted_summary(quoted))
            .into_owned()
            .into();

    Button::new(SharedString::from(format!("quote-{target}")))
        .ghost()
        .w_full()
        .h_auto()
        .flex()
        .gap(metrics.space_md())
        .py(metrics.space_xxs())
        .rounded(metrics.radius_sm())
        .child(
            div()
                .w(metrics.selection_bar_width())
                .flex_shrink_0()
                .rounded_full()
                .bg(hue),
        )
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(hue)
                        .child(name),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().muted_foreground)
                        .child(summary),
                ),
        )
        .cursor_pointer()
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
