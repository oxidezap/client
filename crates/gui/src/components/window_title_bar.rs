//! The title bar the window draws where the compositor draws none.
//!
//! GNOME on Wayland has no server-side decorations, so without this the window
//! has no minimize, maximize or close button and nothing to drag it by.

use gpui::{
    App, Decorations, Entity, IntoElement, ParentElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _,
};
use gpui_component::{ActiveTheme as _, TitleBar};

use crate::app::WhatsAppApp;

/// The bar, or nothing where the window already has decorations or needs none.
///
/// Asked of the window rather than of the build: macOS, Windows, a page and a
/// Linux desktop that decorates its windows all answer `Server`.
pub fn render_window_title_bar(
    app: Entity<WhatsAppApp>,
    window: &Window,
    cx: &App,
) -> Option<impl IntoElement + use<>> {
    let Decorations::Client { .. } = window.window_decorations() else {
        return None;
    };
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
