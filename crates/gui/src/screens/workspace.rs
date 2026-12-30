//! Connected / Offline workspace shell hosting navigation (the fixed left
//! `NavRail`, or the phone bottom tab bar), the WhatsApp-style curved
//! top-left page surface, resizable split-pane columns
//! (`Chats`, `Calls`, `Status`, `Channels`, `Communities`), App Lock overlay,
//! global `Esc` focus/layer dismissal, and deferred `MediaModal`.

use gpui::{
    AppContext as _, Context, Entity, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Render, StatefulInteractiveElement as _, Styled as _, Subscription,
    Window, deferred, div, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::AppState;

use crate::components::{
    ArchivedPage, CallsPage, ChannelsPage, ChatListColumn, ChatView, CommunitiesPage, MediaModal,
    NavRail, StatusOverlay, StatusPage, render_archived_detail, render_calls_detail,
    render_channels_detail, render_communities_detail, render_profile, render_status_detail,
};
use crate::stores::{self, ChatListSubPage, LayoutMode, NavPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Badge, Button, Heading, IconName, InputEvent, Relevancy, Text, TextInput, TextInputState,
    TextScale,
};

/// Clean workspace shell: seamless `theme.rail` titlebar/rail chrome meeting
/// a curved top-left page container (`rounded_tl` + top/left hairline border).
pub struct WorkspaceScreen {
    chat_list: Entity<ChatListColumn>,
    chat_view: Entity<ChatView>,
    calls_page: Entity<CallsPage>,
    status_page: Entity<StatusPage>,
    channels_page: Entity<ChannelsPage>,
    communities_page: Entity<CommunitiesPage>,
    archived_page: Entity<ArchivedPage>,
    media_modal: Entity<MediaModal>,
    status_overlay: Entity<StatusOverlay>,
    unlock_input: Entity<TextInputState>,
    unlock_error: bool,
    resizing_sidebar: bool,
    _escape_sub: Subscription,
}

impl WorkspaceScreen {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let session = stores::session(cx);
        let chats = stores::chats(cx);
        let nav = stores::nav(cx);
        let ui = stores::ui(cx);

        let chat_list = cx.new(ChatListColumn::new);
        let chat_view = cx.new(ChatView::new);
        let calls_page = cx.new(CallsPage::new);
        let status_page = cx.new(StatusPage::new);
        let channels_page = cx.new(ChannelsPage::new);
        let communities_page = cx.new(CommunitiesPage::new);
        let archived_page = cx.new(ArchivedPage::new);
        let media_modal = cx.new(MediaModal::new);
        let status_overlay = cx.new(StatusOverlay::new);

        let unlock_input =
            cx.new(|cx| TextInputState::new(crate::tr!(EnterPassword), cx).max_len(128));
        cx.subscribe(
            &unlock_input,
            |this, input, event: &InputEvent, cx| match event {
                InputEvent::Change(_) => {
                    if this.unlock_error {
                        this.unlock_error = false;
                        cx.notify();
                    }
                }
                InputEvent::Submit(candidate) => {
                    let ok = stores::ui(cx).update(cx, |u, cx| u.try_unlock_app(candidate, cx));
                    if ok {
                        this.unlock_error = false;
                        input.update(cx, |i, cx| i.clear(cx));
                    } else {
                        this.unlock_error = true;
                    }
                    cx.notify();
                }
            },
        )
        .detach();

        let chat_list_esc = chat_list.downgrade();
        let chat_view_esc = chat_view.downgrade();
        let status_page_esc = status_page.downgrade();
        let channels_page_esc = channels_page.downgrade();
        let communities_page_esc = communities_page.downgrade();
        let archived_page_esc = archived_page.downgrade();
        let media_modal_esc = media_modal.downgrade();
        let status_overlay_esc = status_overlay.downgrade();

        let escape_sub = cx.intercept_keystrokes(move |event, window, cx| {
            if stores::calls(cx).read(cx).calls.is_busy()
                && !stores::ui(cx).read(cx).is_app_locked()
            {
                cx.stop_propagation();
                return;
            }
            let key = event.keystroke.key.as_str();
            let (up, down) = crate::platform::keyboard::chat_history_page_keys();
            if (key == up || key == down)
                && event.keystroke.modifiers == Default::default()
                && chat_view_esc
                    .update(cx, |view, cx| view.page_history(key == down, cx))
                    .unwrap_or(false)
            {
                cx.stop_propagation();
                return;
            }
            if matches!(key, "left" | "right" | "space") {
                let handled = status_overlay_esc
                    .update(cx, |so, cx| so.handle_keystroke(key, window, cx))
                    .unwrap_or(false);
                if handled {
                    cx.stop_propagation();
                    return;
                }
            }
            if let Some(step) =
                crate::components::chat_view::media_viewer::GalleryStep::from_key(&event.keystroke)
                && !stores::ui(cx).read(cx).is_app_locked()
                && cx
                    .global::<crate::hooks::HooksRuntime>()
                    .window
                    .is_none_or(|w| w.window_id() == window.window_handle().window_id())
                && stores::status(cx).read(cx).viewer().is_none()
                && stores::status(cx).read(cx).composer().is_none()
                && stores::status(cx).read(cx).privacy_picker_mode().is_none()
            {
                let nav = stores::nav(cx);
                let handled = if nav.read(cx).is_media_modal_open() {
                    media_modal_esc
                        .update(cx, |m, cx| m.step_gallery(step, cx))
                        .unwrap_or(false)
                } else if nav.read(cx).viewer_open()
                    && matches!(
                        nav.read(cx).active_page(),
                        NavPage::Chats
                            | NavPage::Archived
                            | NavPage::Channels
                            | NavPage::Communities
                    )
                {
                    chat_view_esc
                        .update(cx, |v, cx| v.step_gallery(step, cx))
                        .unwrap_or(false)
                } else {
                    false
                };
                if handled {
                    cx.stop_propagation();
                    return;
                }
            }
            if key != "escape" {
                return;
            }
            // Only swallow Escape for a sheet that is actually mounted:
            // stale open state after a resize to desktop must not eat it.
            if stores::nav(cx).read(cx).is_phone_more_open()
                && LayoutMode::for_viewport(
                    window.fully_visible_bounds().size.width,
                    cx.product().metrics,
                )
                .is_phone()
            {
                stores::nav(cx).update(cx, |n, cx| n.close_phone_more(cx));
                return;
            }
            let handled_overlay = status_overlay_esc
                .update(cx, |so, cx| so.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_overlay {
                return;
            }
            let handled_status = status_page_esc
                .update(cx, |sp, cx| sp.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_status {
                return;
            }
            let handled_channels = channels_page_esc
                .update(cx, |cp, cx| cp.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_channels {
                return;
            }
            let handled_communities = communities_page_esc
                .update(cx, |cm, cx| cm.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_communities {
                return;
            }
            let handled_archived = archived_page_esc
                .update(cx, |ap, cx| ap.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_archived {
                return;
            }
            let closed_media = if stores::nav(cx).read(cx).is_media_modal_open() {
                let handled = media_modal_esc
                    .update(cx, |m, cx| m.handle_escape(window, cx))
                    .unwrap_or(false);
                if !handled {
                    stores::nav(cx).update(cx, |n, cx| n.close_media_modal(cx));
                }
                true
            } else {
                false
            };
            if closed_media {
                return;
            }
            let handled_view = chat_view_esc
                .update(cx, |cv, cx| cv.handle_escape(window, cx))
                .unwrap_or(false);
            if handled_view {
                return;
            }
            let handled = chat_list_esc
                .update(cx, |cl, cx| cl.handle_escape(window, cx))
                .unwrap_or(false);
            if handled {
                return;
            }
            if stores::chats(cx).read(cx).selected_jid().is_some() {
                crate::hooks::select_chat(None, cx);
                return;
            }
            window.blur(cx);
        });

        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&nav, |_, nav, cx| {
            if nav.read(cx).active_page() != NavPage::Chats || nav.read(cx).is_media_modal_open() {
                crate::hooks::daemon_sync::cancel_phone_lookup(cx);
            }
            cx.notify();
        })
        .detach();
        cx.subscribe(&nav, |_, nav, _: &stores::nav::StatusOpened, cx| {
            if nav.read(cx).active_page() != NavPage::Status {
                return;
            }
            stores::status(cx).update(cx, |s, cx| s.resume_drafts(cx));
            crate::hooks::daemon_sync::refresh_status_data(cx);
        })
        .detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            chat_list,
            chat_view,
            calls_page,
            status_page,
            channels_page,
            communities_page,
            archived_page,
            media_modal,
            status_overlay,
            unlock_input,
            unlock_error: false,
            resizing_sidebar: false,
            _escape_sub: escape_sub,
        }
    }

    fn render_resize_sash(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let active = self.resizing_sidebar;
        let grip_hover = theme.muted_foreground.opacity(0.45);
        let hairline = theme.border_subtle;

        div()
            .id("sidebar-resize-sash")
            .w(metrics.space_xs())
            .h_full()
            .flex_shrink_0()
            .cursor_col_resize()
            .bg(if active {
                grip_hover
            } else {
                theme.surface.opacity(0.0)
            })
            .hover(move |s| s.bg(grip_hover))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    this.resizing_sidebar = true;
                    cx.notify();
                }),
            )
            .flex()
            .items_center()
            .justify_center()
            .child(div().w(metrics.hairline()).h_full().bg(if active {
                grip_hover
            } else {
                hairline
            }))
            .into_any_element()
    }
}

impl Render for WorkspaceScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::WorkspaceScreen,
        );
        let sash_el = self.render_resize_sash(cx);
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let (app_state, own_jid, own_lid, account_avatar_key, session_photo) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.app_state().clone(),
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
                store.account_avatar_key().map(str::to_owned),
                store.account_avatar_source(),
            )
        };

        let (
            chats_unread,
            archived_unread,
            chats_unseen_status,
            chats_unseen_channels,
            self_avatar_key,
        ) = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            (
                store.unread_chats_count(),
                store.archived_unread_chats_count(),
                store.has_unseen_status_chats(),
                store.has_unseen_channels(),
                store.self_chat_avatar_key(own_jid.as_deref(), own_lid.as_deref()),
            )
        };

        let profile_photo = session_photo
            .or_else(|| crate::hooks::resolve_avatar_image(account_avatar_key.as_deref(), cx))
            .or_else(|| crate::hooks::resolve_avatar_image(self_avatar_key.as_deref(), cx));

        let (active_page, media_open, calls_missed, status_active, channels_active) = {
            let n = stores::nav(cx);
            let store = n.read(cx);
            (
                store.active_page(),
                store.is_media_modal_open(),
                store.missed_calls_count(),
                store.has_unseen_status(),
                store.has_unseen_channels(),
            )
        };
        let status_feed_unseen = {
            let msgs = stores::timeline(cx)
                .read(cx)
                .messages_for(oxidezap_core::STATUS_BROADCAST_JID);
            stores::status(cx).read(cx).has_unseen(
                &msgs,
                stores::chats(cx).read(cx),
                own_jid.as_deref(),
                own_lid.as_deref(),
                oxidezap_core::time::now_utc(),
            )
        };

        let app_locked = stores::ui(cx).read(cx).is_app_locked();
        let is_offline = matches!(
            app_state,
            AppState::Offline | AppState::OfflineLoggedOut { .. }
        );

        // Layout against the visible rectangle, not the layout viewport:
        // safe-area insets (landscape notch) shrink the content box the
        // root padding leaves, and the mode must match that box.
        let viewport_w_px = window.fully_visible_bounds().size.width;
        let layout = LayoutMode::for_viewport(viewport_w_px, metrics);
        let is_phone = layout.is_phone();
        let is_narrow = layout.shows_one_pane();
        let has_open_chat = stores::chats(cx).read(cx).selected_jid().is_some();
        // A phone drill-down owns the whole screen: the conversation (or a
        // chat-list sub-page) replaces the list, and the tab bar goes with
        // the list rather than sitting under the composer.
        let phone_drilldown = media_open
            || app_locked
            || match active_page {
                NavPage::Chats => {
                    has_open_chat || stores::chats(cx).read(cx).sub_page() != ChatListSubPage::Main
                }
                NavPage::Channels => {
                    self.channels_page.read(cx).is_drilldown()
                        || stores::chats(cx)
                            .read(cx)
                            .selected_jid()
                            .is_some_and(|j| j.ends_with("@newsletter"))
                }
                NavPage::Communities => {
                    has_open_chat || self.communities_page.read(cx).is_drilldown()
                }
                NavPage::Status => {
                    stores::status(cx).read(cx).sub_page()
                        != crate::stores::status::StatusSubPage::Main
                }
                NavPage::Archived => has_open_chat,
                _ => false,
            };

        let page_body = match active_page {
            NavPage::Chats => {
                let chat_list_dismiss = self.chat_list.clone();
                let chat_view_dismiss = self.chat_view.clone();
                let detail_slot = div()
                    .id("chats-detail-slot")
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .h_full()
                    .flex()
                    .flex_col()
                    .on_mouse_down(MouseButton::Left, move |_, window, cx| {
                        chat_list_dismiss.update(cx, |cl, cx| {
                            cl.dismiss_transient_on_outside_click(window, cx);
                        });
                        chat_view_dismiss.update(cx, |cv, cx| {
                            cv.dismiss_popovers(cx);
                        });
                    })
                    .child(self.chat_view.clone());

                if is_narrow && has_open_chat {
                    detail_slot.into_any_element()
                } else if is_narrow {
                    self.chat_list.clone().into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.chat_list.clone())
                        .child(sash_el)
                        .child(detail_slot)
                        .into_any_element()
                }
            }
            NavPage::Calls => {
                if is_narrow {
                    self.calls_page.clone().into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.calls_page.clone())
                        .child(sash_el)
                        .child(render_calls_detail(self.calls_page.clone(), cx))
                        .into_any_element()
                }
            }
            NavPage::Status => {
                if is_narrow {
                    self.status_page.clone().into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.status_page.clone())
                        .child(sash_el)
                        .child(render_status_detail(cx))
                        .into_any_element()
                }
            }
            NavPage::Channels => {
                let has_open_channel = stores::chats(cx)
                    .read(cx)
                    .selected_jid()
                    .is_some_and(|j| j.ends_with("@newsletter"));
                if is_narrow && has_open_channel {
                    self.chat_view.clone().into_any_element()
                } else if is_narrow {
                    self.channels_page.clone().into_any_element()
                } else if has_open_channel {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.channels_page.clone())
                        .child(sash_el)
                        .child(self.chat_view.clone())
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.channels_page.clone())
                        .child(sash_el)
                        .child(render_channels_detail(self.channels_page.clone(), cx))
                        .into_any_element()
                }
            }
            NavPage::Communities => {
                let has_open_chat = stores::chats(cx).read(cx).selected_jid().is_some();
                if is_narrow && has_open_chat {
                    self.chat_view.clone().into_any_element()
                } else if is_narrow {
                    self.communities_page.clone().into_any_element()
                } else if has_open_chat {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.communities_page.clone())
                        .child(sash_el)
                        .child(self.chat_view.clone())
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.communities_page.clone())
                        .child(sash_el)
                        .child(render_communities_detail(cx))
                        .into_any_element()
                }
            }
            NavPage::Archived => {
                let has_open_chat = stores::chats(cx).read(cx).selected_jid().is_some();
                if is_narrow && has_open_chat {
                    self.chat_view.clone().into_any_element()
                } else if is_narrow {
                    self.archived_page.clone().into_any_element()
                } else if has_open_chat {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.archived_page.clone())
                        .child(sash_el)
                        .child(self.chat_view.clone())
                        .into_any_element()
                } else {
                    div()
                        .size_full()
                        .flex()
                        .flex_row()
                        .min_h(Pixels::ZERO)
                        .child(self.archived_page.clone())
                        .child(sash_el)
                        .child(render_archived_detail(cx))
                        .into_any_element()
                }
            }
            NavPage::Settings => {
                crate::components::settings::render_settings(cx).into_any_element()
            }
            NavPage::Profile => render_profile(profile_photo.clone(), cx).into_any_element(),
        };

        let unlock_input_btn = self.unlock_input.clone();
        let unlock_error = self.unlock_error;
        let this_entity = cx.entity();

        let lock_overlay = app_locked.then(|| {
            deferred(
                div()
                    .id("app-locked-overlay")
                    .absolute()
                    .inset_0()
                    .size_full()
                    .bg(theme.canvas)
                    .occlude()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(metrics.space_xxl())
                    .child(
                        div()
                            .id("app-lock-card")
                            .w(metrics.call_card_width_wide())
                            .max_w_full()
                            .max_h_full()
                            .overflow_y_scroll()
                            .p(metrics.space_xxl())
                            .rounded(metrics.radius_xl())
                            .bg(theme.elevated)
                            .border_1()
                            .border_color(theme.border)
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(metrics.space_lg())
                            .child(
                                div()
                                    .size(metrics.avatar_call())
                                    .rounded_full()
                                    .bg(theme.primary_soft)
                                    .border_1()
                                    .border_color(theme.primary)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::Lock.path())
                                            .size(metrics.icon_media_large())
                                            .text_color(theme.primary),
                                    ),
                            )
                            .child(Heading::title(crate::tr!(AppLockedTitle)).centered())
                            .child(
                                TextInput::new("unlock-pw-input", self.unlock_input.clone())
                                    .underline()
                                    .masked(),
                            )
                            .when(unlock_error, |el| {
                                el.child(
                                    Text::new(crate::tr!(PasswordsDoNotMatch))
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Danger),
                                )
                            })
                            .child(
                                div()
                                    .w_full()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_sm())
                                    .child(
                                        Button::new("unlock-submit", crate::tr!(Unlock))
                                            .primary()
                                            .full_width()
                                            .on_click(move |_, cx| {
                                                let candidate =
                                                    unlock_input_btn.read(cx).value().to_string();
                                                let ok = stores::ui(cx).update(cx, |u, cx| {
                                                    u.try_unlock_app(&candidate, cx)
                                                });
                                                if ok {
                                                    unlock_input_btn
                                                        .update(cx, |i, cx| i.clear(cx));
                                                    this_entity.update(cx, |w, cx| {
                                                        w.unlock_error = false;
                                                        cx.notify();
                                                    });
                                                } else {
                                                    this_entity.update(cx, |w, cx| {
                                                        w.unlock_error = true;
                                                        cx.notify();
                                                    });
                                                }
                                            }),
                                    )
                                    .child(
                                        Button::new("unlock-logout", crate::tr!(LogOut))
                                            .ghost()
                                            .full_width()
                                            .on_click(|_, cx| {
                                                stores::ui(cx).update(cx, |u, cx| {
                                                    u.disable_app_lock(cx);
                                                });
                                                crate::hooks::logout_session(cx);
                                            }),
                                    ),
                            ),
                    ),
            )
            .with_priority(40)
        });

        let viewport_w = f32::from(window.viewport_size().width);
        let phone_more_open =
            is_phone && !phone_drilldown && stores::nav(cx).read(cx).is_phone_more_open();
        let navigation = NavRail::new(
            active_page,
            media_open,
            chats_unread,
            calls_missed,
            status_active || chats_unseen_status || status_feed_unseen,
            channels_active || chats_unseen_channels,
            archived_unread,
            profile_photo,
        );
        let (rail_nav, bottom_nav) = if is_phone {
            (
                None,
                (!phone_drilldown)
                    .then(|| navigation.bottom_bar(phone_more_open).into_any_element()),
            )
        } else {
            (Some(navigation.into_any_element()), None)
        };

        div()
            .id("workspace-screen")
            .size_full()
            .bg(theme.rail)
            .flex()
            .when(is_phone, |el| el.flex_col())
            .when(!is_phone, |el| el.flex_row())
            .min_h(Pixels::ZERO)
            .on_mouse_move(cx.listener(move |this, ev: &gpui::MouseMoveEvent, _, cx| {
                if !this.resizing_sidebar {
                    return;
                }
                let metrics = cx.product().metrics;
                let rail_w = f32::from(metrics.nav_rail_width());
                let min_w = f32::from(metrics.sidebar_width_drag_min());
                let max_w = f32::from(metrics.sidebar_width_drag_max())
                    .min((viewport_w - rail_w - f32::from(metrics.sidebar_width_min())).max(min_w));
                let next_w = (f32::from(ev.position.x) - rail_w).clamp(min_w, max_w);
                stores::ui(cx).update(cx, |u, cx| {
                    u.set_sidebar_width(Pixels::from(next_w), cx);
                });
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing_sidebar {
                        this.resizing_sidebar = false;
                        cx.notify();
                    }
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    if this.resizing_sidebar {
                        this.resizing_sidebar = false;
                        cx.notify();
                    }
                }),
            )
            .when_some(rail_nav, |el, nav| el.child(nav))
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .min_h(Pixels::ZERO)
                    .bg(theme.surface)
                    // The curved seam belongs to the rail arrangement; on a
                    // phone the page is the whole width and meets the tab
                    // bar square.
                    .when(!is_phone, |el| {
                        el.rounded_tl(theme.radius_lg)
                            .border_t_1()
                            .border_l_1()
                            .border_color(theme.border_subtle)
                    })
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .when_some(stores::nav(cx).read(cx).link_issue(), |el, issue| {
                        use crate::stores::nav::LinkIssue;
                        let message = if issue == LinkIssue::Unregistered {
                            crate::tr!(PhoneNotRegistered)
                        } else {
                            crate::tr!(PhoneLookupFailed)
                        };
                        el.child(
                            div()
                                .w_full()
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .px(metrics.space_md())
                                .py(metrics.space_sm())
                                .bg(theme.elevated)
                                .child(Text::new(message))
                                .when(issue == LinkIssue::Retry, |row| {
                                    row.child(
                                        Button::new("retry-link", crate::tr!(TryAgain))
                                            .primary()
                                            .on_click(|_, cx| {
                                                crate::hooks::attention::resume_links(cx)
                                            }),
                                    )
                                })
                                .child(
                                    Button::new("close-link-error", crate::tr!(Close))
                                        .secondary()
                                        .on_click(|_, cx| {
                                            crate::hooks::attention::dismiss_issue(cx)
                                        }),
                                ),
                        )
                    })
                    .when(is_offline, |el| {
                        let banner_text = match app_state {
                            AppState::OfflineLoggedOut { .. } => {
                                crate::tr!(LoggedOutOnlyMessagesAndMediaStoredLocallyAreAvailable)
                            }
                            _ => crate::tr!(OfflineYourMessagesStayReadableReconnectToSend),
                        };
                        el.child(
                            div()
                                .w_full()
                                .px(metrics.space_lg())
                                .py(metrics.space_sm())
                                .bg(theme.elevated)
                                .border_b_1()
                                .border_color(theme.border_subtle)
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child(
                                            Badge::new(crate::tr!(TitleOffline))
                                                .relevancy(Relevancy::Warning)
                                                .with_dot(),
                                        )
                                        .child(
                                            Text::new(banner_text)
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Secondary),
                                        ),
                                )
                                .child(
                                    Button::new("workspace-reconnect", crate::tr!(Reconnect))
                                        .secondary()
                                        .on_click(|_, cx| {
                                            crate::hooks::retry_connection(cx);
                                        }),
                                ),
                        )
                    })
                    .child(div().flex_1().min_h(Pixels::ZERO).w_full().child(page_body))
                    .when(active_page == NavPage::Profile, |page| {
                        page.child(
                            div()
                                .debug_selector(|| "profile-appearance".into())
                                .flex_shrink_0()
                                .border_t_1()
                                .border_color(theme.border_subtle)
                                .p(metrics.space_md())
                                .flex()
                                .justify_center()
                                .child(
                                    div()
                                        .w_full()
                                        .max_w(metrics.sidebar_width())
                                        .flex()
                                        .flex_col()
                                        .gap(metrics.space_sm())
                                        .child(
                                            Text::new(crate::tr!(AppearanceLabel))
                                                .scale(TextScale::Meta),
                                        )
                                        .child(
                                            crate::components::quick_prefs::appearance_toggle(
                                                cx, true,
                                            )
                                            .full_width(),
                                        ),
                                ),
                        )
                    }),
            )
            .when_some(bottom_nav, |el, nav| el.child(nav))
            .when(media_open, |el| el.child(self.media_modal.clone()))
            .child(self.status_overlay.clone())
            .when(!app_locked, |el| el.child(stores::calls(cx)))
            .when_some(lock_overlay, |el, overlay| el.child(overlay))
    }
}
