//! The small pieces every screen is assembled from.
//!
//! Nothing here holds state. Each function is an element chain or theme-token
//! shortcut shared across screens and universal elements so edits to the shape
//! land uniformly across the interface.

use gpui::{App, Div, ElementId, Hsla, ParentElement as _, Pixels, SharedString, Styled as _, div};
use gpui_component::ActiveTheme as _;
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants as _};

use crate::theme::ActiveProductTheme as _;

// ---- palette shortcuts --------------------------------------------------

/// Metadata ink: timestamps, counters, the line under a name.
pub fn subtle(cx: &App) -> Hsla {
    cx.product().hsla(cx.product().palette.subtle_foreground)
}

/// Chrome and disabled glyphs — the step below [`subtle`].
pub fn faint(cx: &App) -> Hsla {
    cx.product().hsla(cx.product().palette.faint_foreground)
}

/// Subtle inner hairline / divider colour.
pub fn border_subtle(cx: &App) -> Hsla {
    cx.product().border_subtle()
}

/// Soft primary wash calibrated over `sidebar`.
pub fn primary_soft(cx: &App) -> Hsla {
    cx.product().primary_soft()
}

/// Read/played double-check colour for non-bubble rows.
pub fn read_tick(cx: &App) -> Hsla {
    cx.product().read_tick()
}

/// Online presence dot colour.
pub fn online(cx: &App) -> Hsla {
    cx.product().online()
}

/// The wash a picture is shown over.
pub fn scrim(cx: &App) -> Hsla {
    cx.product().hsla(cx.product().palette.scrim)
}

/// Ink for what sits on that wash.
pub fn on_scrim(cx: &App) -> Hsla {
    cx.product().hsla(cx.product().palette.on_scrim)
}

// ---- element openers ----------------------------------------------------

/// The column beside a picture: a name over a line about it.
pub fn detail_stack() -> Div {
    div().flex_1().min_w_0().flex().flex_col()
}

/// One line that ends in an ellipsis rather than wrapping or overflowing.
pub fn one_line() -> Div {
    div().overflow_hidden().text_ellipsis().whitespace_nowrap()
}

/// The round emblem a whole-screen message leads with.
pub fn hero_icon(icon: Icon, frame: Pixels, glyph: Pixels, tint: Hsla, cx: &App) -> Div {
    div()
        .size(frame)
        .rounded_full()
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(cx.theme().border)
        .flex()
        .items_center()
        .justify_center()
        .child(icon.size(glyph).text_color(tint))
}

/// A headline and the sentence under it, centred, for a screen that is one
/// message.
pub fn screen_message(
    headline: impl Into<SharedString>,
    body: impl Into<SharedString>,
    cx: &App,
) -> Div {
    let metrics = cx.product().metrics;

    div()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_md())
        .max_w(metrics.call_card_width_wide())
        .text_center()
        .child(
            div()
                .text_size(metrics.text_heading())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(headline.into()),
        )
        .child(
            div()
                .text_size(metrics.text_secondary())
                .text_color(cx.theme().muted_foreground)
                .child(body.into()),
        )
}

/// A quiet icon button in a square frame.
pub fn icon_button(
    id: impl Into<ElementId>,
    icon: Icon,
    tooltip: impl Into<SharedString>,
    frame: Pixels,
) -> Button {
    Button::new(id)
        .icon(icon)
        .ghost()
        .tooltip(tooltip)
        .w(frame)
        .h(frame)
}
