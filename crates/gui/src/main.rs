//! The window: a pure-GPUI front end for the account the daemon holds.
//!
//! Architecture (`feat/gui-v2`):
//! - `widgets/`: domain-free 4-tier Element Hierarchy (`Parent -> Child -> SubElement -> Content`)
//! - `components/`: domain-aware composable elements
//! - `screens/`: stateful screen views (`IntroScreen`, `OnboardingScreen`, `WorkspaceScreen`, `AppRoot`)
//! - `stores/`: Zustand-like headless GPUI `Entity` slices in `AppStores`
//! - `theme/`: native GPUI `Theme` global + `rem`-scaled `Metrics`
//! - `platform/`, `session/`, `video/`, `i18n/`: preserved cross-platform infrastructure

#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
// GPUI callback structs carry `Rc<dyn Fn(...)>` props, and shared platform/widget
// modules retain cross-platform helpers (WASM, calls, plugins) across incremental screens.
#![allow(clippy::type_complexity, dead_code)]

mod assets;
mod components;
mod data;
mod emoji;
mod hooks;
mod i18n;
mod platform;
mod retained_image;
mod screens;
mod session;
mod stores;
mod theme;
mod utils;
mod video;
mod widgets;

use gpui::{
    App, AppContext as _, Bounds, Pixels, SharedString, Size, WindowBounds, WindowOptions, actions,
    px, size,
};

use crate::screens::AppRoot;

actions!(app, [Quit]);

fn main() {
    crate::platform::logging();
    crate::platform::clocks();
    crate::platform::watch_for_departure();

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

    crate::platform::with_downloaded_fonts(move || open_the_window(launch_intent));
}

fn open_the_window(launch_intent: Option<oxidezap_core::SendIntent>) {
    let launch = move |cx: &mut App| {
        crate::platform::fonts(cx);
        cx.set_app_identity(crate::platform::window_identity::APP_ID, "OxideZap");
        theme::init(cx);
        stores::init(cx);
        hooks::init(cx);
        cx.global_mut::<hooks::HooksRuntime>()
            .pending_links
            .extend(launch_intent.clone());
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
            inactive_frame_interval: None,
            ..Default::default()
        };
        crate::platform::window_identity::apply(&mut options, cx);

        let opening = cx.open_window(options, |window, cx| {
            crate::theme::sync_window_appearance(window.appearance(), cx);
            window
                .observe_window_appearance(|window, cx| {
                    let theme = crate::theme::ActiveTheme::theme(cx);
                    let previous = crate::stores::ui::PreviousThemeColors {
                        canvas: theme.canvas,
                        elevated: theme.elevated,
                        border: theme.border_subtle,
                    };
                    if crate::theme::sync_window_appearance(window.appearance(), cx) {
                        stores::ui(cx)
                            .update(cx, |ui, cx| ui.note_external_theme_change(previous, cx));
                        window.refresh();
                    }
                })
                .detach();

            let session = stores::session(cx);

            let quit_session = session.downgrade();
            cx.on_app_quit(move |cx| {
                let _ = quit_session.update(cx, |s, _| s.stop_daemon_with_window());
                async {}
            })
            .detach();

            let close_session = session.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                let _ = close_session.update(cx, |s, _| s.stop_daemon_with_window());
                true
            });

            let handle = window.window_handle();
            cx.global_mut::<hooks::HooksRuntime>().window = Some(handle);
            cx.on_system_notification_response(move |response, cx| {
                cx.dismiss_system_notification(&response.tag).detach();
                hooks::attention::activate(&response.tag, cx);
            });
            cx.spawn(async move |cx| {
                loop {
                    let tag = crate::platform::next_notification_activation().await;
                    cx.update(|cx| hooks::attention::activate(&tag, cx));
                }
            })
            .detach();
            crate::platform::request_notification_authorization();

            hooks::start_all(cx);

            cx.new(|cx| {
                cx.global_mut::<hooks::HooksRuntime>().focused = window.is_window_active();
                cx.observe_window_activation(window, |_, window, cx| {
                    let focused = window.is_window_active();
                    cx.global_mut::<hooks::HooksRuntime>().focused = focused;
                    if focused {
                        stores::timeline(cx).update(cx, |tl, cx| tl.retry_video_posters(cx));
                    }
                    hooks::attention::read_visible(cx);
                })
                .detach();
                AppRoot::new(cx)
            })
        });
        cx.spawn(async move |cx| match opening.await {
            Ok(_) => cx.update(|cx| cx.activate(true)),
            Err(error) => {
                log::error!("Failed to open main window: {error}");
                cx.update(|cx| cx.quit());
            }
        })
        .detach();
    };

    assets::log_nav_icon_diagnostics();
    let application = crate::platform::application().with_assets(assets::Assets);
    crate::platform::run(application, launch);
}

fn install_menus(cx: &mut App) {
    use gpui::{Menu, MenuItem};

    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.bind_keys([
        gpui::KeyBinding::load("secondary-q", Box::new(Quit), None, false, None, cx)
            .expect("valid application shortcut"),
    ]);
    cx.set_menus(vec![
        Menu::new("OxideZap").items([MenuItem::action("Quit OxideZap", Quit)]),
    ]);
}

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
