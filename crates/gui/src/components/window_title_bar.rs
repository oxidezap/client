//! The title bar the window draws where the compositor draws none.
//!
//! GNOME on Wayland has no server-side decorations, so without this the window
//! has no minimize, maximize or close button and nothing to drag it by.

use gpui::{
    App, Decorations, Entity, IntoElement, ParentElement as _, Pixels, Size, Styled as _, Window,
    div, prelude::FluentBuilder as _, px,
};
use gpui_component::{ActiveTheme as _, TITLE_BAR_HEIGHT, TitleBar};

use crate::app::WhatsAppApp;

/// How much of the window's height the bar takes, which is none where it is not
/// drawn: the window is decorated for us, or it is fullscreen.
///
/// Asked of the window rather than of the build: macOS, Windows, a page and a
/// Linux desktop that decorates its windows all answer `Server`.
pub fn title_bar_height(window: &Window) -> Pixels {
    match window.window_decorations() {
        Decorations::Client { .. } if !window.is_fullscreen() => TITLE_BAR_HEIGHT,
        _ => px(0.),
    }
}

/// The window's size below the bar, for whatever is sized or clamped against it.
pub fn size_below_title_bar(window: &Window) -> Size<Pixels> {
    let mut size = window.viewport_size();
    size.height -= title_bar_height(window);
    size
}

/// The bar, or nothing where [`title_bar_height`] is zero.
pub fn render_window_title_bar(
    app: Entity<WhatsAppApp>,
    window: &Window,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    if title_bar_height(window) == px(0.) {
        return None;
    }
    Some(
        TitleBar::new()
            // The bar's own close removes the window without asking
            // `on_window_should_close`, so the daemon is asked here.
            .on_close_window(move |_, window, cx| {
                app.read(cx).stop_daemon_with_window();
                window.remove_window();
            })
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .when(window.is_window_active(), |title| {
                        title.text_color(cx.theme().foreground)
                    })
                    .child("WhatsApp"),
            ),
    )
}
