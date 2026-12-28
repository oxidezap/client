//! Tier 1 (`AppRootLayer`): `impl Render for WhatsAppApp`, isolated `Body` view,
//! Z-ordered overlay stack, and post-paint focus synchronization.

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _,
    Pixels, Render, Styled as _, WeakEntity, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use oxidezap_core::{AppState, CallState};

use super::call_overlay::render_call_overlay;
use super::composer::register_composer_factory;
use super::error::{render_error_view, render_refused_view};
use super::logged_out::render_logged_out_view;
use super::overlays::{
    PastePreviewProps, render_message_delete, render_offline_strip, render_paste_preview,
};
use super::pairing::render_pairing_view;
use super::settings::render_settings_view;
use super::shell::render_connected_view;
use super::startup::{render_connecting_view, render_loading_view, render_syncing_view};
use crate::state::{
    CloseOverlay, CopyMessage, DeleteSentMessage, EditMessage, FocusSearch, ForwardMessage,
    KeyboardSurfaces, OpenMessageLink, OpenSettings, PageChatHistoryDown, PageChatHistoryUp,
    ReactToMessage, ReplyToMessage, RetryMessage, ReturnToCall, SelectMessage,
    ToggleConversationSearch, WhatsAppApp, clear_window_message_selection,
};
use crate::theme::ActiveProductTheme as _;

/// Cached screen body isolated from 60fps call video frame notifications.
pub(super) struct Body {
    app: WeakEntity<WhatsAppApp>,
    calls: CallState,
}

impl Body {
    pub(super) fn new(
        state: &WhatsAppApp,
        app: Entity<WhatsAppApp>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&app, |_, _, cx| cx.notify()).detach();
        cx.observe(state.pages_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.viewer_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.search_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.recorder_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.recovery_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.plugins_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.settings_entity(), |_, _, cx| cx.notify())
            .detach();
        cx.observe(state.calls_entity(), |body, calls, cx| {
            let state = calls.read(cx).state();
            if body.calls != *state {
                body.calls = state.clone();
                cx.notify();
            }
        })
        .detach();
        Self {
            app: app.downgrade(),
            calls: state.calls_entity().read(cx).state().clone(),
        }
    }
}

impl Render for Body {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.app
            .update(cx, |app, cx| {
                let entity = cx.entity();
                match app.app_state().clone() {
                    AppState::Loading => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        render_loading_view(cx).into_any_element()
                    }
                    AppState::Connecting => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        render_connecting_view(cx).into_any_element()
                    }
                    AppState::WaitingForPairing { qr_code, pair_code } => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        let retained = app.has_retained_history().then(|| entity.clone());
                        render_pairing_view(qr_code.as_ref(), pair_code, retained, cx)
                            .into_any_element()
                    }
                    AppState::Syncing => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        render_syncing_view(cx).into_any_element()
                    }
                    AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
                        if app.showing_settings(cx) =>
                    {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        if gpui_base::TextSelection::has_selection(window, cx) {
                            clear_window_message_selection(window, cx);
                        }
                        render_settings_view(app, window, cx).into_any_element()
                    }
                    AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. } => {
                        render_connected_view(app, &self.calls, window, cx).into_any_element()
                    }
                    AppState::Error(fault) => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        let retry_in = app.retry_countdown(cx);
                        let detail_open = app.error_detail_open(cx);
                        render_error_view(&fault, retry_in, detail_open, entity, cx)
                            .into_any_element()
                    }
                    AppState::Refused { reason } => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        let detail_open = app.error_detail_open(cx);
                        render_refused_view(&reason, detail_open, entity, cx).into_any_element()
                    }
                    AppState::LoggedOut { message } => {
                        app.note_visible_conversation(None, window, cx);
                        app.note_keyboard_surfaces(KeyboardSurfaces::default());
                        render_logged_out_view(&message, entity, cx).into_any_element()
                    }
                }
            })
            .unwrap_or_else(|_| div().into_any_element())
    }
}

impl Render for WhatsAppApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.prepare_frame(window, cx);

        if crate::theme::sync_window_appearance(window.appearance(), cx) {
            window.refresh();
        }
        if crate::theme::fit_to_viewport(window.viewport_size(), cx) {
            window.refresh();
        }
        window.set_rem_size(Pixels::from(cx.product().metrics.rem_size()));
        let entity = cx.entity();
        if self.body.is_none() {
            register_composer_factory(cx);
            self.set_composer_factory(super::composer::composer_factory());
            let body_entity = cx.new(|cx| Body::new(self, entity.clone(), cx));
            self.body = Some(body_entity.into());
        }
        let body = self
            .body
            .as_ref()
            .and_then(|view| view.clone().downcast::<Body>().ok())
            .expect("root body view is Body");

        let font_family = cx.theme().font_family.clone();
        let root = div()
            .size_full()
            .map(move |mut root| {
                root.text_style().font_family = Some(font_family);
                root.text_style().font_fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![
                    "IBM Plex Sans".into(),
                    "Lilex".into(),
                    crate::emoji::FAMILY.into(),
                ]));
                root
            })
            .track_focus(self.root_focus())
            .relative()
            .on_action(cx.listener(|app, _: &FocusSearch, window, cx| {
                app.focus_search(window, cx);
            }))
            .on_action(
                cx.listener(|app, _: &ToggleConversationSearch, window, cx| {
                    app.toggle_conversation_search(window, cx);
                }),
            )
            .on_action(cx.listener(|app, _: &PageChatHistoryUp, window, cx| {
                app.page_chat_history(false, window, cx);
            }))
            .on_action(cx.listener(|app, _: &PageChatHistoryDown, window, cx| {
                app.page_chat_history(true, window, cx);
            }))
            .on_action(cx.listener(|app, _: &OpenSettings, window, cx| {
                app.open_settings(window, cx);
            }))
            .on_action(cx.listener(|app, _: &CloseOverlay, window, cx| {
                app.close_overlay(window, cx);
            }))
            .on_action(cx.listener(|app, _: &ReturnToCall, _window, cx| {
                app.return_to_call(cx);
            }))
            .on_action(cx.listener(|app, edit: &EditMessage, window, cx| {
                app.begin_message_edit(&edit.id, window, cx);
            }))
            .on_action(cx.listener(|app, reply: &ReplyToMessage, window, cx| {
                app.begin_reply(&reply.id, window, cx);
            }))
            .on_action(cx.listener(|app, forward: &ForwardMessage, window, cx| {
                app.begin_forward(
                    std::collections::BTreeSet::from([forward.id.to_string()]),
                    window,
                    cx,
                );
            }))
            .on_action(cx.listener(|app, select: &SelectMessage, _window, cx| {
                app.select_message(&select.id, cx);
            }))
            .on_action(cx.listener(|app, retry: &RetryMessage, window, cx| {
                app.retry_send(&retry.id, window, cx);
            }))
            .on_action(cx.listener(|app, react: &ReactToMessage, window, cx| {
                app.toggle_reaction(&react.id, &react.emoji, window, cx);
            }))
            .on_action(cx.listener(|app, delete: &DeleteSentMessage, _window, cx| {
                app.begin_message_delete(&delete.jid, &delete.id, delete.for_everyone, cx);
            }))
            .on_action(|copy: &CopyMessage, _window, cx| {
                cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy.text.to_string()));
            })
            .on_action(|link: &OpenMessageLink, _window, cx| {
                cx.open_url(&link.url);
            });

        let connected = matches!(
            self.app_state(),
            AppState::Connected | AppState::Offline | AppState::OfflineLoggedOut { .. }
        );

        let paste_preview = self.paste_preview().map(|preview| {
            render_paste_preview(
                PastePreviewProps {
                    files: &preview.files,
                    caption: preview.caption.as_ref(),
                    list_scroll: &preview.list_scroll,
                    app: cx.entity().clone(),
                    can_send: self.can_send(),
                    focus_handle: self.paste_preview_focus(),
                    metrics: cx.product().metrics,
                },
                cx,
            )
            .into_any_element()
        });
        let message_delete = self.delete_confirmation().map(|confirmation| {
            render_message_delete(
                confirmation,
                cx.entity().clone(),
                self.message_delete_focus(),
                cx,
            )
            .into_any_element()
        });

        let paste_preview_open = paste_preview.is_some();
        let message_delete_open = message_delete.is_some();
        let media_viewer_open = self.viewer_entity().read(cx).showing().is_some();
        let modal_open = paste_preview_open || message_delete_open || media_viewer_open;
        let call_overlay = (connected && !modal_open)
            .then(|| render_call_overlay(self, window, cx))
            .flatten();

        let call_card = call_overlay.is_some();

        let conversation_strip = !self.showing_settings(cx)
            && self.destination().has_conversations()
            && self.responsive_layout(window, cx).show_chat_area()
            && self.selected_destination_jid().is_some()
            && self.forward_pick().is_none()
            && self
                .selected_destination_jid()
                .as_deref()
                .and_then(|jid| self.selection_in(jid))
                .is_none();
        let offline_banner =
            self.offline_recovery()
                .filter(|_| !conversation_strip)
                .map(|recovery| {
                    render_offline_strip(entity.clone(), recovery, cx.product().metrics, cx)
                });

        #[cfg(not(target_family = "wasm"))]
        let titlebar = {
            let network = crate::ui::window_chrome::TitleBarNetwork {
                connected,
                logged_in: connected,
                reconnecting: matches!(self.app_state(), AppState::Connecting | AppState::Syncing),
                error: matches!(self.app_state(), AppState::Error(_)),
                rtt_ms: self.network_rtt_ms,
            };
            crate::ui::window_chrome::window_title_bar(window, &network, cx)
        };

        let content = root
            .child(
                div()
                    .size_full()
                    .flex()
                    .flex_col()
                    .when_some(
                        {
                            #[cfg(not(target_family = "wasm"))]
                            {
                                Some(titlebar)
                            }
                            #[cfg(target_family = "wasm")]
                            {
                                Option::<gpui::AnyElement>::None
                            }
                        },
                        |el, bar| el.child(bar),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_h(Pixels::ZERO)
                            .child(body.cached(gpui::StyleRefinement::default().size_full())),
                    )
                    .children(offline_banner),
            )
            .children(paste_preview)
            .children(message_delete)
            .children(call_overlay)
            .child(self.notices().clone())
            .child(
                gpui::canvas(
                    move |_, window, cx| {
                        entity.update(cx, |app, _| {
                            app.note_root_surfaces(
                                call_card,
                                paste_preview_open,
                                message_delete_open,
                            );
                        });
                        let entity = entity.downgrade();
                        window.defer(cx, move |window, cx| {
                            let _ = entity.update(cx, |app, cx| {
                                app.sync_overlay_focus(window, cx);
                            });
                        });
                    },
                    |_, (), _, _| {},
                )
                .absolute(),
            );

        #[cfg(not(target_family = "wasm"))]
        {
            crate::ui::window_chrome::window_frame(window, cx, content)
        }
        #[cfg(target_family = "wasm")]
        {
            content.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::{ChatOpen, Destination, SettingsSection};
    use crate::video::CallFrame;
    use gpui::{RenderImage, TestAppContext, px, size};
    use gpui_component::Root;
    use oxidezap_core::{
        CallState, GroupHierarchy, IncomingCall, PluginNode, PluginRoot, PluginSlot, PluginSurface,
        PluginWidget, SubgroupKind, UiEvent, VideoStream, fixtures,
    };
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn init_test_app(cx: &mut TestAppContext) -> Entity<WhatsAppApp> {
        cx.update(|cx| {
            crate::platform::fonts(cx);
            gpui_component::init(cx);
            crate::theme::init(cx);
            crate::state::init_app_bindings(cx);
            crate::features::InputAreaView::init_bindings(cx);
            crate::features::composer::register_composer_factory(cx);
            cx.new(WhatsAppApp::new)
        })
    }

    #[gpui::test]
    fn root_renders_all_app_states_desktop_mobile_and_settings_without_panics(
        cx: &mut TestAppContext,
    ) {
        let app = init_test_app(cx);
        let root_app = app.clone();
        let handle = cx.open_window(size(px(1200.0), px(800.0)), move |window, cx| {
            app.update(cx, |app, _| app.set_modal_window(window.window_handle()));
            Root::new(app, window, cx)
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();

        // 1. Loading -> Connecting -> Pairing -> Syncing
        for event in [
            UiEvent::InitComplete,
            UiEvent::QrCode {
                code: "2@smoke-qr-payload".into(),
                timeout_secs: 60,
            },
            UiEvent::PairCode {
                code: "ABCD1234".into(),
                timeout_secs: 120,
            },
            UiEvent::PairSuccess,
        ] {
            root_app.update(&mut visual, |app, cx| app.push_test_event(event, cx));
            visual.run_until_parked();
        }

        // 2. Error (with detail closed and open) -> Refused -> LoggedOut
        root_app.update(&mut visual, |app, cx| {
            app.set_test_fault(crate::session::Fault::unreachable("smoke fault"), cx);
        });
        visual.run_until_parked();
        root_app.update(&mut visual, |app, cx| app.toggle_error_detail(cx));
        visual.run_until_parked();

        root_app.update(&mut visual, |app, cx| app.set_test_refused("refused", cx));
        visual.run_until_parked();

        root_app.update(&mut visual, |app, cx| {
            app.push_test_event(UiEvent::LoggedOut("signed out".into()), cx);
        });
        visual.run_until_parked();

        // 3. Connected with chats, community hierarchy, and active selection (Desktop 1200x800)
        root_app.update(&mut visual, |app, cx| {
            app.push_test_event(UiEvent::Connected, cx);
            let msg = fixtures::message("m1", fixtures::PEER, "Hello from smoke test");
            let peer_chat = fixtures::chat_with(fixtures::PEER, 2, vec![msg]);
            let mut comm = fixtures::chat("120363000000000010@g.us", 0);
            comm.name = "Smoke Community".into();
            comm.group_hierarchy = Some(GroupHierarchy::Community);
            let mut sub = fixtures::chat("120363000000000011@g.us", 1);
            sub.name = "General".into();
            sub.group_hierarchy = Some(GroupHierarchy::Subgroup {
                parent_jid: comm.jid.clone(),
                kind: SubgroupKind::General,
            });
            app.install_test_chats(vec![peer_chat, comm, sub], cx);
        });
        visual.run_until_parked();

        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| {
                    app.select_chat(fixtures::PEER.into(), ChatOpen::ToCompose, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        // Cycle destinations on Desktop
        for dest in Destination::ALL {
            handle
                .update(&mut visual, |_, window, cx| {
                    root_app.update(cx, |app, cx| app.set_destination(dest, window, cx));
                })
                .unwrap();
            visual.run_until_parked();
        }

        // 4. Mobile width (420x720) — both ChatList (bottom NavRailLayer) and Chat stage
        visual.simulate_resize(size(px(420.0), px(720.0)));
        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| {
                    app.set_destination(Destination::Chats, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| {
                    app.select_chat(fixtures::PEER.into(), ChatOpen::ToPreview, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        // 5. Settings across sections
        visual.simulate_resize(size(px(1200.0), px(800.0)));
        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| app.open_settings(window, cx));
            })
            .unwrap();
        visual.run_until_parked();

        for section in SettingsSection::ALL {
            root_app.update(&mut visual, |app, cx| {
                app.set_settings_section(section, cx);
            });
            visual.run_until_parked();
        }

        // 6. Light & Dark modes and Compact & Comfortable densities across presets
        for (preset, mode, density) in [
            (
                crate::theme::Preset::Emerald,
                crate::theme::ThemeMode::Light,
                crate::theme::metrics::Density::Comfortable,
            ),
            (
                crate::theme::Preset::Emerald,
                crate::theme::ThemeMode::Dark,
                crate::theme::metrics::Density::Compact,
            ),
            (
                crate::theme::Preset::BlackTouch,
                crate::theme::ThemeMode::Light,
                crate::theme::metrics::Density::Compact,
            ),
            (
                crate::theme::Preset::MidnightOled,
                crate::theme::ThemeMode::Dark,
                crate::theme::metrics::Density::Comfortable,
            ),
        ] {
            handle
                .update(&mut visual, |_, window, cx| {
                    let mut settings = crate::theme::ThemeSettings {
                        preset,
                        mode,
                        density,
                        ..Default::default()
                    };
                    settings.resolve_for_appearance(cx.product().system_is_dark());
                    crate::theme::install(settings, cx);
                    root_app.update(cx, |app, cx| {
                        app.close_settings(cx);
                        app.select_chat(fixtures::PEER.into(), ChatOpen::ToCompose, window, cx);
                    });
                    window.refresh();
                })
                .unwrap();
            visual.run_until_parked();
        }

        // System polarity switching via sync_window_appearance
        handle
            .update(&mut visual, |_, window, cx| {
                let mut settings = crate::theme::ThemeSettings {
                    mode: crate::theme::ThemeMode::System,
                    ..Default::default()
                };
                settings.resolve_for_appearance(true);
                crate::theme::install(settings, cx);
                crate::theme::sync_window_appearance(gpui::WindowAppearance::Light, cx);
                assert!(!cx.product().is_dark());
                crate::theme::sync_window_appearance(gpui::WindowAppearance::Dark, cx);
                assert!(cx.product().is_dark());
                window.refresh();
            })
            .unwrap();
        visual.run_until_parked();
    }

    #[gpui::test]
    fn body_is_isolated_from_60fps_call_video_frames_and_syncs_plugin_fields(
        cx: &mut TestAppContext,
    ) {
        let app = init_test_app(cx);
        let root_app = app.clone();
        let handle = cx.open_window(size(px(1200.0), px(800.0)), move |window, cx| {
            app.update(cx, |app, _| app.set_modal_window(window.window_handle()));
            Root::new(app, window, cx)
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();

        // Connect and establish an active video call + plugin widgets.
        let plugin_surface = PluginSurface {
            id: "test-plugin".into(),
            name: "Test Plugin".into(),
            capabilities: vec!["ui".into()],
            gated: Vec::new(),
            approved: true,
            stopped: None,
            refused: None,
            roots: vec![
                PluginRoot {
                    slot: PluginSlot::ChatHeader,
                    node: PluginNode {
                        widget: PluginWidget::TextField,
                        id: "hdr-field".into(),
                        label: "Header Field".into(),
                        value: "hello".into(),
                        enabled: true,
                        checked: false,
                        children: Vec::new(),
                    },
                },
                PluginRoot {
                    slot: PluginSlot::Settings,
                    node: PluginNode {
                        widget: PluginWidget::DateTime,
                        id: "cfg-dt".into(),
                        label: "Schedule".into(),
                        value: "2026-01-01T10:00:00Z".into(),
                        enabled: true,
                        checked: false,
                        children: Vec::new(),
                    },
                },
            ],
        };

        let mut call_state = CallState::new();
        let incoming = IncomingCall {
            call_id: "call-video-1".into(),
            caller_jid: fixtures::PEER.into(),
            caller_name: "Peer".into(),
            is_video: true,
            is_offline: false,
            received_at: oxidezap_core::time::now_utc(),
        };
        call_state.set_incoming(incoming.clone());
        call_state.connect_accepted(&incoming);
        call_state.set_video(&"call-video-1".into(), VideoStream::Remote, true);

        root_app.update(&mut visual, |app, cx| {
            app.push_test_event(UiEvent::Connected, cx);
            app.install_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
            app.adopt_test_calls(call_state.clone(), cx);
            app.adopt_test_plugins(vec![plugin_surface], cx);
        });
        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| {
                    app.select_chat(fixtures::PEER.into(), ChatOpen::ToPreview, window, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        // Verify plugin fields synced during shell render and settings render.
        root_app.read_with(&visual, |app, cx| {
            assert!(
                app.plugin_field("test-plugin", PluginSlot::ChatHeader, "hdr-field", cx)
                    .is_some()
            );
            assert!(
                app.plugin_datetime("test-plugin", PluginSlot::Settings, "cfg-dt", cx)
                    .is_some()
            );
        });

        handle
            .update(&mut visual, |_, window, cx| {
                root_app.update(cx, |app, cx| {
                    app.open_settings(window, cx);
                    app.set_settings_section(SettingsSection::Plugins, cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        handle
            .update(&mut visual, |_, _, cx| {
                root_app.update(cx, |app, cx| {
                    app.close_settings(cx);
                });
            })
            .unwrap();
        visual.run_until_parked();

        // Attach observers to Calls and Body to verify 60fps video frames do NOT notify Body.
        let calls_notifies = Arc::new(AtomicUsize::new(0));
        let body_notifies = Arc::new(AtomicUsize::new(0));
        let calls_counter = Arc::clone(&calls_notifies);
        let body_counter = Arc::clone(&body_notifies);

        visual.update(|_, cx| {
            let app_ref = root_app.read(cx);
            let calls_entity = app_ref.calls_entity().clone();
            let body_entity = app_ref
                .body
                .as_ref()
                .and_then(|v| v.clone().downcast::<Body>().ok())
                .expect("Body mounted");
            cx.observe(&calls_entity, move |_, _| {
                calls_counter.fetch_add(1, Ordering::Relaxed);
            })
            .detach();
            cx.observe(&body_entity, move |_, _| {
                body_counter.fetch_add(1, Ordering::Relaxed);
            })
            .detach();
        });

        let frame_image = Arc::new(RenderImage::new(smallvec::smallvec![image::Frame::new(
            image::RgbaImage::new(2, 2)
        )]));
        for _ in 0..5 {
            let frame = CallFrame {
                call_id: "call-video-1".into(),
                stream: VideoStream::Remote,
                image: Arc::clone(&frame_image),
            };
            root_app.update(&mut visual, |app, cx| app.draw_test_call_frame(frame, cx));
            visual.run_until_parked();
        }
        assert_eq!(calls_notifies.load(Ordering::Relaxed), 5);
        assert_eq!(
            body_notifies.load(Ordering::Relaxed),
            0,
            "Body must stay isolated from 60fps call video frame notifications"
        );

        // A real CallState change (e.g. mute toggle) DOES notify Body.
        call_state.toggle_muted();
        root_app.update(&mut visual, |app, cx| app.adopt_test_calls(call_state, cx));
        visual.run_until_parked();
        assert!(body_notifies.load(Ordering::Relaxed) >= 1);
    }
}
