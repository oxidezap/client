//! Chat background wallpaper element: either the default ultra-dense SVG
//! doodle pattern or a user-supplied photo buffer.

use gpui::{
    App, ImageSource, IntoElement, ObjectFit, ParentElement as _, Styled as _, StyledImage as _,
    div, img, svg,
};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

const DOODLE_PATH: &str = "icons/chat-doodle-wallpaper.svg";
const DOODLE_ROWS: usize = 3;
const DOODLE_COLS: usize = 4;

/// Render the non-interactive background layer inside a chat timeline container.
///
/// When `photo` is `None`, tiles the square ultra-dense doodle SVG at fixed
/// aspect-locked dimensions so doodles stay crisp, small, and evenly packed at
/// every window size.
pub fn render_chat_wallpaper(photo: Option<ImageSource>, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    if let Some(src) = photo {
        return div()
            .absolute()
            .inset_0()
            .size_full()
            .overflow_hidden()
            .child(img(src).size_full().object_fit(ObjectFit::Cover))
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .size_full()
                    .bg(theme.canvas.opacity(0.18)),
            )
            .into_any_element();
    }

    let tile_size = metrics.media_max_size();
    let stroke_color = theme.muted_foreground.opacity(0.09);

    div()
        .absolute()
        .inset_0()
        .size_full()
        .overflow_hidden()
        .flex()
        .flex_col()
        .children((0..DOODLE_ROWS).map(move |_| {
            div()
                .flex()
                .flex_row()
                .flex_shrink_0()
                .children((0..DOODLE_COLS).map(move |_| {
                    svg()
                        .path(DOODLE_PATH)
                        .size(tile_size)
                        .flex_shrink_0()
                        .text_color(stroke_color)
                }))
        }))
        .into_any_element()
}
