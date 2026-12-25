//! The delivery indicator on an outgoing message.

use gpui::{App, IntoElement, Pixels, Styled};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName};
use oxidezap_core::MessageStatus;

use crate::theme::ActiveProductTheme as _;

use super::ProductIcon;
use super::parts;

/// The tick for `status`, sized to sit on the same line as its timestamp.
pub fn status_ticks(status: MessageStatus, size: Pixels, cx: &App) -> impl IntoElement + use<> {
    ticks(status, size, false, cx)
}

/// As [`status_ticks`], for a tick sitting on an outgoing bubble.
pub fn bubble_status_ticks(
    status: MessageStatus,
    size: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    ticks(status, size, true, cx)
}

fn ticks(
    status: MessageStatus,
    size: Pixels,
    on_accent: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let quiet = if on_accent {
        product.hsla(
            product
                .palette
                .message_sent
                .mix(product.palette.foreground, 0.55),
        )
    } else {
        parts::subtle(cx)
    };

    let (icon, colour): (Icon, _) = match status {
        MessageStatus::Pending => (ProductIcon::Clock.into(), quiet),
        MessageStatus::Sent => (Icon::new(IconName::Check), quiet),
        MessageStatus::Delivered => (ProductIcon::CheckCheck.into(), quiet),
        MessageStatus::Read | MessageStatus::Played => {
            (ProductIcon::CheckCheck.into(), cx.theme().ring)
        }
        MessageStatus::Failed => (Icon::new(IconName::TriangleAlert), cx.theme().danger),
    };

    icon.size(size).flex_shrink_0().text_color(colour)
}
