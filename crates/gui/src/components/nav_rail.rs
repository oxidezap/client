//! Fixed left navigation bar with 3 structural sections:
//! - Top group (5): Chats (99+), Calls (99+), Status (dot), Channels (dot), Communities (icon only)
//! - Divider
//! - Middle group (1): Archived (99+)
//! - Bottom group with Media, Settings and Profile

use gpui::{
    App, ImageSource, InteractiveElement as _, IntoElement, ParentElement as _, RenderOnce,
    StatefulInteractiveElement as _, Styled as _, Window, div,
};

use crate::stores::{self, NavPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Avatar, Divider, IconButton, IconName, NavBadge};

/// Fixed vertical left navigation bar (10% slimmer, smooth circular rings).
///
/// Sits seamlessly on `theme.rail` with no right border; the adjacent page
/// container owns the WhatsApp-style curved top-left border seam.
#[derive(IntoElement)]
pub struct NavRail {
    active_page: NavPage,
    media_open: bool,
    chats_unread: u32,
    calls_missed: u32,
    status_active: bool,
    channels_active: bool,
    archived_unread: u32,
    profile_photo: Option<ImageSource>,
}

impl NavRail {
    #[allow(clippy::too_many_arguments)]
    pub fn new(
        active_page: NavPage,
        media_open: bool,
        chats_unread: u32,
        calls_missed: u32,
        status_active: bool,
        channels_active: bool,
        archived_unread: u32,
        profile_photo: Option<ImageSource>,
    ) -> Self {
        Self {
            active_page,
            media_open,
            chats_unread,
            calls_missed,
            status_active,
            channels_active,
            archived_unread,
            profile_photo,
        }
    }
}

impl RenderOnce for NavRail {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        div()
            .id("workspace-nav-rail")
            .overflow_y_scroll()
            .w(metrics.nav_rail_width())
            .h_full()
            .flex_shrink_0()
            .py(metrics.space_md())
            .px(metrics.space_xs())
            .bg(theme.rail)
            .flex()
            .flex_col()
            .items_center()
            // Section 1: Top group (5 elements)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics.space_sm())
                    // 1. Chats — icon + definite counter (99+)
                    .child(
                        IconButton::new("nav-chats", IconName::NavChats)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Chats)
                            .nav_badge(NavBadge::Definite(self.chats_unread))
                            .on_click(|_, cx| {
                                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Chats, cx));
                            }),
                    )
                    // 2. Calls — icon + definite counter (99+)
                    .child(
                        IconButton::new("nav-calls", IconName::NavCalls)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Calls)
                            .nav_badge(NavBadge::Definite(self.calls_missed))
                            .on_click(|_, cx| {
                                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Calls, cx));
                            }),
                    )
                    // 3. Status — icon + indefinite dot (no count)
                    .child(
                        IconButton::new("nav-status", IconName::NavStatus)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Status)
                            .nav_badge(NavBadge::Indefinite(self.status_active))
                            .on_click(|_, cx| {
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Status, cx));
                            }),
                    )
                    // 4. Channels — icon + indefinite dot (no count)
                    .child(
                        IconButton::new("nav-channels", IconName::NavChannels)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Channels)
                            .nav_badge(NavBadge::Indefinite(self.channels_active))
                            .on_click(|_, cx| {
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Channels, cx));
                            }),
                    )
                    // 5. Communities — icon only
                    .child(
                        IconButton::new("nav-communities", IconName::NavCommunities)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Communities)
                            .nav_badge(NavBadge::None)
                            .on_click(|_, cx| {
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Communities, cx));
                            }),
                    ),
            )
            // Divider separating Section 1 and Section 2
            .child(
                div()
                    .w_full()
                    .px(metrics.space_sm())
                    .py(metrics.space_md())
                    .child(Divider::new()),
            )
            // Section 2: Middle group (1 element — Archived + definite counter 99+)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .child(
                        IconButton::new("nav-archived", IconName::NavArchived)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Archived)
                            .nav_badge(NavBadge::Definite(self.archived_unread))
                            .on_click(|_, cx| {
                                log::info!("[archived] nav-archived clicked");
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Archived, cx));
                                crate::hooks::load_archived_chats(true, cx);
                            }),
                    ),
            )
            // Flexible spacer pushing Section 3 to the bottom
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics.space_sm())
                    // 1. Media — icon only (opens modal)
                    .child(
                        IconButton::new("nav-media", IconName::NavMedia)
                            .circular()
                            .large_icon()
                            .active(self.media_open)
                            .nav_badge(NavBadge::None)
                            .on_click(|_, cx| {
                                stores::nav(cx).update(cx, |n, cx| n.toggle_media_modal(cx));
                            }),
                    )
                    .child(
                        IconButton::new("nav-settings", IconName::NavSettings)
                            .circular()
                            .large_icon()
                            .active(self.active_page == NavPage::Settings)
                            .on_click(|window, cx| {
                                window.blur(cx);
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Settings, cx));
                            }),
                    )
                    .child(
                        Avatar::user_placeholder()
                            .id("nav-profile")
                            .photo(self.profile_photo)
                            .small()
                            .active(self.active_page == NavPage::Profile)
                            .on_click(|_, cx| {
                                stores::nav(cx)
                                    .update(cx, |n, cx| n.open_page(NavPage::Profile, cx));
                            }),
                    ),
            )
    }
}
