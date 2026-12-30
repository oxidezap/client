//! Root application view routing between `IntroScreen` (with inline Auth) and `WorkspaceScreen`.

use gpui::{
    AppContext as _, Context, Entity, IntoElement, ParentElement as _, Pixels, Render, Styled as _,
    Window, div,
};
use oxidezap_core::AppState;

use super::intro::IntroScreen;
use super::workspace::WorkspaceScreen;
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{ViewSlot, WindowShell};

/// Root window view: owns cached screen entities, applies viewport rem scaling,
/// and mounts the native `window_chrome` frame & titlebar.
pub struct AppRoot {
    intro: Entity<IntroScreen>,
    workspace: Entity<WorkspaceScreen>,
}

impl AppRoot {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = stores::session(cx);
        let chats = stores::chats(cx);
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();

        cx.observe(&stores::nav(cx), |_, _, cx| {
            crate::hooks::attention::read_visible(cx)
        })
        .detach();
        cx.observe(&stores::ui(cx), |_, _, cx| {
            crate::hooks::attention::read_visible(cx)
        })
        .detach();
        cx.observe(&stores::status(cx), |_, _, cx| {
            crate::hooks::attention::read_visible(cx)
        })
        .detach();
        Self {
            intro: cx.new(IntroScreen::new),
            workspace: cx.new(WorkspaceScreen::new),
        }
    }
}

impl Render for AppRoot {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let previous = crate::stores::ui::PreviousThemeColors {
            canvas: cx.theme().canvas,
            elevated: cx.theme().elevated,
            border: cx.theme().border_subtle,
        };
        if crate::theme::sync_window_appearance(window.appearance(), cx) {
            stores::ui(cx).update(cx, |ui, cx| ui.note_external_theme_change(previous, cx));
            window.refresh();
        }
        if crate::theme::fit_to_viewport(window.viewport_size(), cx) {
            window.refresh();
        }
        window.set_rem_size(Pixels::from(cx.product().metrics.rem_size()));

        let app_state = stores::session(cx).read(cx).app_state().clone();
        let chats_hydrated = stores::chats(cx).read(cx).hydrated();

        let active_view: gpui::AnyView = match app_state {
            AppState::Connected if chats_hydrated => self.workspace.clone().into(),
            AppState::Offline | AppState::OfflineLoggedOut { .. } => self.workspace.clone().into(),
            _ => self.intro.clone().into(),
        };

        #[cfg(not(target_family = "wasm"))]
        let titlebar = crate::widgets::window_chrome::window_title_bar(
            window,
            &app_state,
            cx,
            |window, cx| {
                // GPUI's remove_window bypasses the native close callback.
                stores::session(cx).update(cx, |s, _| s.stop_daemon_with_window());
                window.remove_window();
            },
        );
        #[cfg(target_family = "wasm")]
        let titlebar: Option<gpui::AnyElement> = None;

        let font_family = cx.theme().font_family.clone();
        let fg = cx.theme().foreground;
        let shell = WindowShell::new(ViewSlot::child(active_view)).titlebar(titlebar);

        // The layout viewport does not shrink for a software keyboard;
        // the visual one does. Padding the root by the occluded strips
        // is what keeps the composer above the keyboard (and content
        // out of the notch under `viewport-fit=cover`) instead of
        // underneath it. The platform refreshes the window when the
        // visual viewport moves, so this follows the keyboard.
        let [pad_top, pad_right, pad_bottom, pad_left] = crate::platform::keyboard::visible_padding(
            window.viewport_size(),
            window.fully_visible_bounds(),
        );
        let mut root = div()
            .size_full()
            .pt(pad_top)
            .pr(pad_right)
            .pb(pad_bottom)
            .pl(pad_left)
            .text_color(fg)
            .child(shell);
        root.text_style().font_family = Some(font_family);
        root.text_style().font_fallbacks = Some(crate::emoji::fallbacks());

        #[cfg(not(target_family = "wasm"))]
        {
            crate::widgets::window_chrome::window_frame(window, cx, root)
        }
        #[cfg(target_family = "wasm")]
        {
            root.into_any_element()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;
    use crate::stores::AuthMethod;
    use crate::theme::{self, ThemeMode};
    use gpui::{TestAppContext, px, size};
    use oxidezap_core::{Fault, UiEvent};

    fn init_app(cx: &mut TestAppContext) {
        cx.update(|cx| {
            crate::platform::fonts(cx);
            theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
        });
    }

    struct TestRoot(Entity<AppRoot>);
    impl Render for TestRoot {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            self.0.clone()
        }
    }

    #[gpui::test]
    fn app_root_renders_inline_auth_fade_slide_pair_code_and_recovery(cx: &mut TestAppContext) {
        init_app(cx);
        let handle = cx.open_window(size(px(1200.0), px(800.0)), |_, cx| {
            TestRoot(cx.new(AppRoot::new))
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();

        // 1. Theme & language switches trigger fade transition keys cleanly.
        for (mode, lang) in [
            (ThemeMode::Light, Language::English),
            (ThemeMode::Dark, Language::Portuguese),
            (ThemeMode::Dark, Language::Spanish),
        ] {
            handle
                .update(&mut visual, |_, window, cx| {
                    stores::ui(cx).update(cx, |ui, cx| {
                        ui.set_theme_mode(mode, window, cx);
                        ui.set_language(lang, window, cx);
                    });
                })
                .unwrap();
            visual.run_until_parked();
        }

        // 2. Compact stacking & desktop split.
        visual.simulate_resize(size(px(420.0), px(720.0)));
        visual.run_until_parked();
        visual.simulate_resize(size(px(1200.0), px(800.0)));
        visual.run_until_parked();

        // 3. Inline Prefs -> Auth (QR tab -> Pair Code tab) -> QR/PairCode events -> Syncing -> Connected.
        visual.update(|_, cx| {
            stores::intro(cx).update(cx, |s, cx| s.proceed_to_auth(cx));
        });
        visual.run_until_parked();

        for event in [
            UiEvent::InitComplete,
            UiEvent::QrCode {
                code: "2@smoke-qr".into(),
                timeout_secs: 60,
            },
        ] {
            visual.update(|_, cx| {
                crate::hooks::dispatch_ui_event(event, cx);
            });
            visual.run_until_parked();
        }

        visual.update(|_, cx| {
            stores::intro(cx).update(cx, |s, cx| s.set_auth_method(AuthMethod::PairCode, cx));
            crate::hooks::dispatch_ui_event(
                UiEvent::PairCode {
                    code: "ABCD1234".into(),
                    timeout_secs: 120,
                },
                cx,
            );
        });
        visual.run_until_parked();

        for event in [UiEvent::PairSuccess, UiEvent::Connected] {
            visual.update(|_, cx| {
                crate::hooks::dispatch_ui_event(event, cx);
            });
            visual.run_until_parked();
        }

        // 3b. Render WorkspaceScreen with fixed NavRail, all full pages,
        // definite (99+) & indefinite badges, photo buffer avatar, Media modal,
        // ChatListColumn sub-pages, filters, and LID-free rendering.
        visual.update(|_, cx| {
            let mut peer = oxidezap_core::fixtures::chat(oxidezap_core::fixtures::PEER, 120);
            peer.name = "Alice".into();
            peer.is_favorite = true;
            peer.label_ids = vec!["lbl-personal".into()];

            let mut lid_chat = oxidezap_core::fixtures::chat(oxidezap_core::fixtures::PEER_LID, 0);
            lid_chat.name = oxidezap_core::fixtures::PEER_LID.into();

            let mut group = oxidezap_core::fixtures::chat(oxidezap_core::fixtures::GROUP, 0);
            group.name = "Rust Team".into();

            let mut archived = oxidezap_core::fixtures::chat("559900000099@s.whatsapp.net", 4);
            archived.name = "Old Thread".into();
            archived.archived = true;

            let mut newsletter = oxidezap_core::fixtures::chat("120363000000000001@newsletter", 9);
            newsletter.name = "News".into();

            let mut status = oxidezap_core::fixtures::chat(oxidezap_core::STATUS_BROADCAST_JID, 3);
            status.is_status = true;

            let mut status_peer = oxidezap_core::fixtures::chat("559900000088@s.whatsapp.net", 2);
            status_peer.name = "Status Friend".into();
            status_peer.is_status = true;
            status_peer.status_count = 2;

            let mut comm_parent = oxidezap_core::fixtures::chat("120363000000000010@g.us", 0);
            comm_parent.name = "OxideZap Community".into();
            comm_parent.is_group = true;
            comm_parent.group_hierarchy = Some(oxidezap_core::GroupHierarchy::Community);

            let mut comm_ann = oxidezap_core::fixtures::chat("120363000000000011@g.us", 1);
            comm_ann.name = "Announcements".into();
            comm_ann.is_group = true;
            comm_ann.group_hierarchy = Some(oxidezap_core::GroupHierarchy::Subgroup {
                parent_jid: comm_parent.jid.clone(),
                kind: oxidezap_core::SubgroupKind::Announcement,
            });

            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(
                    vec![
                        peer,
                        lid_chat,
                        group,
                        archived,
                        newsletter,
                        status,
                        status_peer,
                        comm_parent,
                        comm_ann,
                    ],
                    cx,
                );
                c.apply_labels_updated(
                    vec![oxidezap_core::ChatLabel {
                        id: "lbl-personal".into(),
                        name: "personal".into(),
                        color: 1,
                        predefined_id: None,
                    }],
                    cx,
                );
            });
            stores::nav(cx).update(cx, |n, cx| {
                n.set_missed_calls(105, cx);
                n.set_status_activity(true, cx);
                n.set_channels_activity(true, cx);
            });
        });
        visual.run_until_parked();

        // Exercise narrow sidebar width (collapses Favourites chip into overflow dropdown).
        visual.update(|_, cx| {
            let min_w = cx.product().metrics.sidebar_width_drag_min();
            stores::ui(cx).update(cx, |u, cx| u.set_sidebar_width(min_w, cx));
        });
        visual.run_until_parked();

        // Exercise Chats filter chips & overflow custom list.
        for filter in [
            stores::ChatListFilter::Unread,
            stores::ChatListFilter::Favourites,
            stores::ChatListFilter::Groups,
            stores::ChatListFilter::CustomList("lbl-personal".into()),
            stores::ChatListFilter::All,
        ] {
            visual.update(|_, cx| {
                stores::chats(cx).update(cx, |c, cx| c.set_filter(filter, cx));
            });
            visual.run_until_parked();
        }

        // Exercise all ChatListColumn sub-pages including AppLock + Set password modal.
        for sub_page in [
            stores::ChatListSubPage::Search,
            stores::ChatListSubPage::NewChat,
            stores::ChatListSubPage::PhoneNumber,
            stores::ChatListSubPage::NewGroupMembers,
            stores::ChatListSubPage::NewGroupDetails,
            stores::ChatListSubPage::NewGroupPermissions,
            stores::ChatListSubPage::NewContact,
            stores::ChatListSubPage::NewCommunityIntro,
            stores::ChatListSubPage::NewCommunityForm,
            stores::ChatListSubPage::StarredMessages,
            stores::ChatListSubPage::NewList,
            stores::ChatListSubPage::AppLock,
        ] {
            visual.update(|_, cx| {
                stores::chats(cx).update(cx, |c, cx| c.push_sub_page(sub_page, cx));
            });
            visual.run_until_parked();
        }
        visual.update(|_, cx| {
            stores::chats(cx).update(cx, |c, cx| c.set_password_modal_open(true, cx));
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            stores::ui(cx).update(cx, |u, cx| {
                u.enable_app_lock("secret123".into(), cx);
                u.lock_app(cx);
                assert!(u.is_app_locked());
                assert!(!u.try_unlock_app("wrong", cx));
                assert!(u.try_unlock_app("secret123", cx));
                assert!(!u.is_app_locked());
                u.disable_app_lock(cx);
            });
            stores::chats(cx).update(cx, |c, cx| {
                c.reset_sub_pages(cx);
                assert_eq!(c.sub_page(), stores::ChatListSubPage::Main);
            });
        });
        visual.run_until_parked();

        for page in [
            stores::NavPage::Chats,
            stores::NavPage::Calls,
            stores::NavPage::Status,
            stores::NavPage::Channels,
            stores::NavPage::Communities,
            stores::NavPage::Archived,
            stores::NavPage::Settings,
            stores::NavPage::Profile,
        ] {
            visual.update(|_, cx| {
                stores::nav(cx).update(cx, |n, cx| n.open_page(page, cx));
            });
            visual.run_until_parked();
            if cfg!(debug_assertions) && page == stores::NavPage::Settings {
                assert!(visual.debug_bounds("settings-appearance").is_some());
                assert!(visual.debug_bounds("settings-presets").is_some());
            }
            if cfg!(debug_assertions) && page == stores::NavPage::Profile {
                assert!(visual.debug_bounds("profile-appearance").is_some());
            }
        }

        if cfg!(debug_assertions) {
            assert!(visual.debug_bounds("profile-name").is_some());
            assert!(visual.debug_bounds("profile-phone").is_some());
        }

        // Select the group chat and populate a rich timeline (roster, pin, quote, reaction, notice).
        visual.update(|_, cx| {
            let group_jid = oxidezap_core::fixtures::GROUP.to_string();
            stores::chats(cx).update(cx, |c, cx| {
                c.apply_group_roster(
                    oxidezap_core::GroupRoster {
                        jid: group_jid.clone(),
                        members: vec![
                            oxidezap_core::GroupMember {
                                jid: oxidezap_core::fixtures::PEER.into(),
                                name: Some("Alice".into()),
                                is_self: false,
                            },
                            oxidezap_core::GroupMember {
                                jid: "559900000077@s.whatsapp.net".into(),
                                name: Some("Bob".into()),
                                is_self: false,
                            },
                        ],
                    },
                    cx,
                );
                c.apply_pinned_messages(
                    &group_jid,
                    vec![oxidezap_core::PinnedMessage {
                        chat_jid: group_jid.clone(),
                        message_id: "GM1".into(),
                        sender_jid: oxidezap_core::fixtures::PEER.into(),
                        sender_name: Some("Alice".into()),
                        preview: "Welcome to the group!".into(),
                        pinned_at_ms: 1_700_000_000_000,
                        expires_at_ms: None,
                    }],
                    cx,
                );
                c.select_chat(Some(group_jid.clone()), cx);
            });

            let mut m1 = oxidezap_core::fixtures::message(
                "GM1",
                oxidezap_core::fixtures::PEER,
                "*Bold* _italic_ ~strike~ `code` https://example.com @@alice",
            );
            m1.sender_name = Some("Alice".into());
            m1.starred = true;
            let mut m2 = oxidezap_core::fixtures::message("GM2", "me", "Glad to be here!");
            m2.is_from_me = true;
            m2.status = oxidezap_core::MessageStatus::Read;
            m2.quoted = Some(oxidezap_core::QuotedMessage {
                remote_jid: None,
                message_id: "GM1".into(),
                sender: oxidezap_core::fixtures::PEER.into(),
                sender_name: "Alice".into(),
                preview: "Welcome!".into(),
                kind: None,
                thumbnail: None,
                duration_secs: None,
                is_animated: false,
            });
            let mut m3 =
                oxidezap_core::fixtures::message("GM3", oxidezap_core::fixtures::PEER, "🤣🤣🤣");
            m3.sender_name = Some("Alice".into());
            let mut m4 = oxidezap_core::fixtures::message("GM4", "me", "");
            m4.is_from_me = true;
            m4.revoked = true;
            stores::timeline(cx).update(cx, |t, cx| {
                t.set_test_messages(&group_jid, vec![m1, m2, m3, m4], cx);
                t.apply_reaction_received(
                    &group_jid,
                    "GM1",
                    (Some(oxidezap_core::fixtures::PEER), None),
                    oxidezap_core::fixtures::PEER,
                    "😂",
                    cx,
                );
                t.apply_system_notice(
                    &group_jid,
                    "SYS1",
                    oxidezap_core::fixtures::at(5),
                    oxidezap_core::SystemNotice::GroupChanged("Group description updated".into()),
                    cx,
                );
            });
        });
        visual.run_until_parked();

        // Toggle Media modal over active page and supply a real PNG avatar buffer.
        visual.update(|_, cx| {
            stores::nav(cx).update(cx, |n, cx| n.open_page(stores::NavPage::Chats, cx));
            stores::nav(cx).update(cx, |n, cx| n.toggle_media_modal(cx));
            if let Some(png) = stores::generate_qr_png("avatar-test") {
                stores::session(cx).update(cx, |s, cx| {
                    s.set_test_account_avatar_bytes(png, cx);
                });
            }
        });
        visual.run_until_parked();
        visual.update(|_, cx| {
            assert_eq!(
                stores::nav(cx).read(cx).active_page(),
                stores::NavPage::Chats
            );
            assert!(stores::nav(cx).read(cx).is_media_modal_open());
            stores::nav(cx).update(cx, |n, cx| n.close_media_modal(cx));
        });
        visual.run_until_parked();

        // 4. Inline recovery states: Error (closed + expanded), Refused, LoggedOut.
        visual.update(|_, cx| {
            stores::session(cx).update(cx, |s, cx| {
                s.set_test_fault(Fault::unreachable("smoke fault"), cx);
            });
        });
        visual.run_until_parked();

        visual.update(|_, cx| {
            stores::intro(cx).update(cx, |s, cx| s.toggle_error_detail(cx));
        });
        visual.run_until_parked();

        visual.update(|_, cx| {
            stores::session(cx).update(cx, |s, cx| s.set_test_refused("refused", cx));
        });
        visual.run_until_parked();

        visual.update(|_, cx| {
            crate::hooks::dispatch_ui_event(UiEvent::LoggedOut("signed out".into()), cx);
        });
        visual.run_until_parked();
    }
}
