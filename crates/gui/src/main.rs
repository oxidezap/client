//! The window: a GPUI front end for the account the daemon holds.
//!
//! It owns no session. `oxidezap` reaches `oxidezapd` and starts one if
//! nobody answers, because there is exactly one WhatsApp session per user and
//! it lives in that process. So what this crate has is the protocol, the
//! drawing, and video decode, which writes straight into `gpui::RenderImage`
//! and is not reusable off GPUI.
//!
//! The same crate builds for `wasm32-unknown-unknown`, where this `main`
//! becomes the module's start function and the daemon is one the page starts
//! in its own address space. Everything that differs there lives in
//! `platform/`, so no component above it learns that browsers exist.

// No console window beside the GUI on Windows release builds: opening
// `oxidezap.exe` used to pop a terminal with the daemon in it. Debug keeps
// its console so `cargo run` still shows logs where they can be read.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod assets;
mod emoji;
mod features;
mod i18n;
mod platform;
mod retained_image;
mod session;
mod state;
mod theme;
mod ui;
mod utils;
mod video;

use gpui::{
    App, AppContext, Bounds, Pixels, SharedString, Size, WindowBounds, WindowOptions, px, size,
};
use gpui_component::Root;

use crate::state::{WhatsAppApp, init_app_bindings};

/// The window, on whatever this was built for.
///
/// On the desktop this is the process entry point. Built for wasm and run
/// through `wasm-bindgen`, the same function becomes the module's start
/// function — which is why the platform differences below are `cfg`s inside
/// it rather than two entry points that would drift.
fn main() {
    crate::platform::logging();
    // Before anything reads it: the first read is what settles the default.
    crate::platform::clocks();
    // Before the session exists, so the ask cannot be missed: `shutdown` keeps
    // a permit for one that arrives early.
    crate::platform::watch_for_departure();
    // A `whatsapp://send` link the desktop handed this process: before any
    // window exists, ask the daemon whether one is already up. If it is, the
    // relay has handed the intent to that window and this process is done —
    // opening a second window beside the first is the failure the relay
    // exists to prevent. Otherwise the intent rides into the window opened
    // below and acts there once its chat list has hydrated. A page has no
    // argv to read a link from, so the intent is always absent there.
    #[cfg(not(target_family = "wasm"))]
    let launch_intent = oxidezap_core::send_intent_from_args(std::env::args());
    #[cfg(target_family = "wasm")]
    let launch_intent: Option<oxidezap_core::SendIntent> = None;
    #[cfg(not(target_family = "wasm"))]
    if let Some(intent) = &launch_intent
        && crate::session::relay_open_chat(intent)
    {
        return;
    }
    // Behind whatever this platform has to fetch before it can draw, which on
    // a desktop is nothing and in a page is the emoji face: a font that lands
    // before the first frame avoids initial fallback. Later installations are
    // supported through add_fonts plus a window refresh. See `platform::fonts`.
    crate::platform::with_downloaded_fonts(move || open_the_window(launch_intent));
}

fn open_the_window(launch_intent: Option<oxidezap_core::SendIntent>) {
    let launch = move |cx: &mut App| {
        // Before anything asks for one: a page's text system starts empty and
        // resolving a font it has not been given is a panic, not a fallback.
        crate::platform::fonts(cx);
        cx.set_app_identity(crate::platform::window_identity::APP_ID, "OxideZap");
        gpui_component::init(cx);
        // Reads ~/.config/oxidezap/theme.json over a preset. Cannot fail: a
        // missing or malformed file resolves to the product default and
        // reports what it could not honour in Settings.
        theme::init(cx);
        init_app_bindings(cx);
        crate::features::InputAreaView::init_bindings(cx);
        crate::features::composer::register_composer_factory(cx);
        install_menus(cx);

        let bounds = Bounds::centered(None, opening_size(cx), cx);

        let mut options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            window_min_size: Some(min_window_size(cx)),
            #[cfg(not(target_family = "wasm"))]
            window_decorations: Some(gpui::WindowDecorations::Client),
            #[cfg(not(target_family = "wasm"))]
            window_background: gpui::WindowBackgroundAppearance::Transparent,
            titlebar: Some(gpui::TitlebarOptions {
                title: Some(SharedString::from("OxideZap")),
                appears_transparent: true,
                traffic_light_position: Some(gpui::point(px(12.0), px(10.0))),
            }),
            // GPUI caps a window that is not focused at 30 frames a second.
            // A video is watched while typing elsewhere, and a phone records
            // at 60: the cap showed every other frame. An idle window asks for
            // no frames, so lifting it costs nothing until something moves;
            // the Low Power Mode and thermal caps still apply.
            inactive_frame_interval: None,
            ..Default::default()
        };
        crate::platform::window_identity::apply(&mut options, cx);
        if let Err(error) = cx.open_window(options, |window, cx| {
            crate::theme::sync_window_appearance(window.appearance(), cx);
            window
                .observe_window_appearance(|window, cx| {
                    if crate::theme::sync_window_appearance(window.appearance(), cx) {
                        window.refresh();
                    }
                })
                .detach();
            let view = cx.new(WhatsAppApp::new);
            // However the app ends — close button, Cmd-Q, the menu — the
            // daemon goes with it unless the person chose otherwise.
            let closing_view = view.downgrade();
            cx.on_app_quit(move |cx| {
                let _ = closing_view.update(cx, |app, _| app.stop_daemon_with_window());
                async {}
            })
            .detach();
            // The red close button ends the window without passing through
            // the app's quit, so the daemon has to be asked here too; asking
            // twice is harmless. Before the window goes, while the app that
            // holds the connection is still alive.
            let closing_view = view.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = closing_view.update(cx, |app, _| app.stop_daemon_with_window());
                true
            });
            let notification_view = view.downgrade();
            let notification_window = window.window_handle();
            let app_notification_window = notification_window;
            cx.on_system_notification_response(move |response, cx| {
                let tag = response.tag.to_string();
                cx.dismiss_system_notification(&tag);
                cx.activate(true);
                if notification_window
                    .update(cx, |_, window, cx| {
                        window.activate_window();
                        let _ = notification_view.update(cx, |app, cx| {
                            app.open_system_notification(&tag, window, cx);
                        });
                    })
                    .is_err()
                {
                    log::debug!("notification activated after its window closed");
                }
            });
            // Registering the callback initializes GPUI's notification
            // center and installs its response delegate. Ask only after
            // that delegate exists, and before the session can deliver an
            // incoming message.
            crate::platform::request_notification_authorization();
            // The theme file is watched for the window's whole life,
            // not for the part of it that is pairing. Armed from the
            // pairing screen alone, a window that opened onto an
            // already-linked daemon — the ordinary case, since the
            // daemon outlives the window — never polled it at all,
            // and edits to an existing `theme.json` did nothing until
            // the next restart.
            view.update(cx, |app, cx| {
                // The link that started this process, queued before the
                // connection exists so the first history load is the retry
                // that acts on it.
                if let Some(intent) = launch_intent.clone() {
                    app.queue_open_chat(intent);
                }
                app.set_notification_window(app_notification_window);
                // Beside it, so the send-confirmation modal can build
                // its caption field from event continuations that hold
                // the app but no window.
                app.set_modal_window(window.window_handle());
                app.watch_theme_file(cx);
                // After the window exists, so the ten seconds a cold
                // start can spend waiting for a daemon to come up are
                // spent under the loading screen rather than in front
                // of nothing.
                app.start(cx);
            });
            cx.new(|cx| Root::new(view, window, cx))
        }) {
            log::error!("Failed to open main window: {error}");
            cx.quit();
        } else {
            // Started from a terminal or a launcher an unbundled app is not
            // made the active one, and the menu bar keeps showing whichever
            // app was.
            cx.activate(true);
        }
    };

    assets::log_nav_icon_diagnostics();
    let application = crate::platform::application().with_assets(assets::Assets);

    // Who owns the run loop is a platform question, and it is answered
    // beneath `platform/` like every other one: a desktop blocks here for the
    // life of the process and a page hands the loop back to the browser.
    crate::platform::run(application, launch);
}

/// The menu bar. Without one the system shows only the previous app's menus
/// over this window, which reads as the app not being there at all.
fn install_menus(cx: &mut App) {
    use gpui::{Menu, MenuItem, OsAction};
    use gpui_component::input::{Copy, Cut, Paste, SelectAll};

    cx.on_action(|_: &crate::state::Quit, cx| cx.quit());
    // `load`, not `new`: only it resolves the `secondary` alias to Command on
    // macOS and Control elsewhere. See `init_app_bindings`.
    cx.bind_keys([gpui::KeyBinding::load(
        "secondary-q",
        Box::new(crate::state::Quit),
        None,
        false,
        None,
        cx,
    )
    .expect("valid application shortcut")]);
    cx.set_menus(vec![
        Menu::new("OxideZap").items([
            MenuItem::action("Settings…", crate::state::OpenSettings),
            MenuItem::separator(),
            MenuItem::action("Quit OxideZap", crate::state::Quit),
        ]),
        Menu::new("Edit").items([
            MenuItem::os_action("Cut", Cut, OsAction::Cut),
            MenuItem::os_action("Copy", Copy, OsAction::Copy),
            MenuItem::os_action("Paste", Paste, OsAction::Paste),
            MenuItem::os_action("Select All", SelectAll, OsAction::SelectAll),
        ]),
    ]);
}

/// How big the window opens.
///
/// The design's own size, or the screen's, whichever is smaller. A window
/// that opens larger than the display is not a window someone can resize
/// back: a handheld running a bare compositor has no title bar to drag and
/// no keyboard shortcut to tile with, so it simply loses whatever fell off
/// the edges. Nothing here decides how the interface *looks* at that size —
/// that is `theme::fit_to_viewport`, from whatever size the window ends up.
fn min_window_size(cx: &App) -> Size<Pixels> {
    const MIN: Size<Pixels> = Size {
        width: px(475.0),
        height: px(800.0),
    };
    let opening = opening_size(cx);
    size(MIN.width.min(opening.width), MIN.height.min(opening.height))
}

fn opening_size(cx: &App) -> Size<Pixels> {
    const DESIGN: Size<Pixels> = Size {
        width: px(1200.0),
        height: px(800.0),
    };

    let Some(display) = cx.primary_display() else {
        return DESIGN;
    };
    let screen = display.bounds().size;
    size(
        DESIGN.width.min(screen.width),
        DESIGN.height.min(screen.height),
    )
}
