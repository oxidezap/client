//! The small pieces every screen is assembled from.
//!
//! Nothing here holds state. Each function is an element chain or theme-token
//! shortcut shared across screens and universal elements so edits to the shape
//! land uniformly across the interface.

use gpui::prelude::FluentBuilder as _;
use gpui::{
    Anchor, AnyView, App, AppContext as _, Context, Div, ElementId, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, Render, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, anchored, div, point,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Icon;
use gpui_component::button::{Button, ButtonVariants as _};

use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::ClickHandler;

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
        .cursor_pointer()
        .w(frame)
        .h(frame)
}

/// Cursor-anchored, viewport-aware tooltip view.
///
/// Positions itself right next to the live mouse cursor and automatically flips
/// its anchor corner when near the right or bottom edge of the window so it
/// never clips off-screen or hides the hovered element.
pub struct SmartTooltip {
    text: SharedString,
    position: gpui::Point<Pixels>,
    corner: Anchor,
}

impl Render for SmartTooltip {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let theme = cx.theme();
        anchored()
            .position(self.position)
            .anchor(self.corner)
            .snap_to_window_with_margin(metrics.space_sm())
            .child(
                div()
                    .px(metrics.space_md())
                    .py(metrics.space_xs())
                    .rounded(metrics.radius_md())
                    .bg(theme.popover)
                    .text_color(theme.popover_foreground)
                    .border_1()
                    .border_color(border_subtle(cx))
                    .shadow_md()
                    .text_size(metrics.text_small())
                    .whitespace_nowrap()
                    .child(self.text.clone()),
            )
    }
}

/// Construct a [`SmartTooltip`] positioned at the cursor with surrounding-aware
/// edge flipping so it avoids hiding or bumping into adjacent elements.
pub fn smart_tooltip(text: impl Into<SharedString>, window: &Window, cx: &mut App) -> AnyView {
    let metrics = cx.product().metrics;
    let mouse = window.mouse_position();
    let viewport = window.viewport_size();
    let offset_x = metrics.tooltip_offset();
    let offset_y = metrics.tooltip_offset();
    let near_right = mouse.x > viewport.width - metrics.tooltip_flip_x();
    let near_bottom = mouse.y > viewport.height - metrics.tooltip_flip_y();

    let (corner, pos) = match (near_right, near_bottom) {
        (false, false) => (
            Anchor::TopLeft,
            point(mouse.x + offset_x, mouse.y + offset_y),
        ),
        (true, false) => (
            Anchor::TopRight,
            point(mouse.x - offset_x, mouse.y + offset_y),
        ),
        (false, true) => (
            Anchor::BottomLeft,
            point(mouse.x + offset_x, mouse.y - offset_y),
        ),
        (true, true) => (
            Anchor::BottomRight,
            point(mouse.x - offset_x, mouse.y - offset_y),
        ),
    };

    let text = text.into();
    cx.new(move |_| SmartTooltip {
        text,
        position: pos,
        corner,
    })
    .into()
}

/// One info-drawer row: icon, label, optional subtitle/trailing text and
/// an optional click action. Shared by the contact and group drawers so
/// the two cannot drift apart.
pub struct InfoRow {
    pub id: &'static str,
    pub icon: Icon,
    pub label: &'static str,
    pub subtitle: Option<SharedString>,
    pub trailing: Option<SharedString>,
    pub danger: bool,
    pub on_click: Option<ClickHandler>,
}

pub fn info_row(row: InfoRow, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let fg = if row.danger {
        theme.danger
    } else {
        theme.foreground
    };
    let icon_color = if row.danger { theme.danger } else { subtle(cx) };
    let el_id: SharedString = row.id.into();
    div()
        .id(el_id)
        .w_full()
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .when(row.on_click.is_some(), |el| {
            el.cursor_pointer().hover(|s| s.bg(theme.list_hover))
        })
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .child(row.icon.size(metrics.icon()).text_color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(fg)
                        .child(row.label),
                )
                .when_some(row.subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(subtle(cx))
                            .child(sub),
                    )
                }),
        )
        .when_some(row.trailing, |el, t| {
            el.child(
                div()
                    .flex_shrink_0()
                    .text_size(metrics.text_small())
                    .text_color(subtle(cx))
                    .child(t),
            )
        })
        .when_some(row.on_click, |el, cb| {
            el.on_click(move |_, window, cx| cb(window, cx))
        })
}
