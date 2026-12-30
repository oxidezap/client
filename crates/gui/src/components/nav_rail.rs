//! Navigation destinations in two arrangements of the same list:
//! - the fixed left rail (top group of 5, divider, Archived, then Media,
//!   Settings and Profile at the foot), and
//! - the phone bottom tab bar (the same top group of 5 plus More, whose
//!   sheet holds Archived, Media, Settings and Profile).
//!
//! One destination table feeds both, so a badge, an active state or a
//! side effect (Archived loads its chats, Settings drops focus) cannot
//! exist in one arrangement and not the other.

use gpui::{
    App, FontWeight, ImageSource, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, anchored, deferred, div, point, prelude::FluentBuilder as _,
};

use crate::stores::{self, NavPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{Avatar, Divider, IconButton, IconName, NavBadge};

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavAction {
    Page(NavPage),
    Archived,
    Media,
    Settings,
    Profile,
    More,
}

impl NavAction {
    fn run(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::Page(page) => {
                stores::nav(cx).update(cx, |n, cx| n.open_page(page, cx));
            }
            Self::Archived => {
                log::info!("[archived] nav-archived clicked");
                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Archived, cx));
                crate::hooks::load_archived_chats(true, cx);
            }
            Self::Media => {
                stores::nav(cx).update(cx, |n, cx| n.toggle_media_modal(cx));
            }
            Self::Settings => {
                window.blur(cx);
                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Settings, cx));
            }
            Self::Profile => {
                stores::nav(cx).update(cx, |n, cx| n.open_page(NavPage::Profile, cx));
            }
            Self::More => {
                stores::nav(cx).update(cx, |n, cx| n.toggle_phone_more(cx));
            }
        }
    }
}

struct Destination {
    id: &'static str,
    icon: IconName,
    label: &'static str,
    badge: NavBadge,
    active: bool,
    action: NavAction,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum NavLayout {
    Rail,
    BottomBar { more_open: bool },
}

/// Navigation bar: the left rail by default, the phone bottom tab bar
/// after [`NavRail::bottom_bar`]. Sits seamlessly on `theme.rail`; in the
/// rail arrangement the adjacent page container owns the curved seam.
#[derive(IntoElement)]
pub struct NavRail {
    layout: NavLayout,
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
            layout: NavLayout::Rail,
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

    /// The phone arrangement: five tabs plus More, whose sheet carries the
    /// destinations the rail keeps below its divider.
    pub fn bottom_bar(mut self, more_open: bool) -> Self {
        self.layout = NavLayout::BottomBar { more_open };
        self
    }

    /// The five destinations both arrangements show first.
    fn primary(&self) -> [Destination; 5] {
        [
            Destination {
                id: "nav-chats",
                icon: IconName::NavChats,
                label: crate::tr!(Chats),
                badge: NavBadge::Definite(self.chats_unread),
                active: self.active_page == NavPage::Chats,
                action: NavAction::Page(NavPage::Chats),
            },
            Destination {
                id: "nav-calls",
                icon: IconName::NavCalls,
                label: crate::tr!(Calls),
                badge: NavBadge::Definite(self.calls_missed),
                active: self.active_page == NavPage::Calls,
                action: NavAction::Page(NavPage::Calls),
            },
            Destination {
                id: "nav-status",
                icon: IconName::NavStatus,
                label: crate::tr!(Status),
                badge: NavBadge::Indefinite(self.status_active),
                active: self.active_page == NavPage::Status,
                action: NavAction::Page(NavPage::Status),
            },
            Destination {
                id: "nav-channels",
                icon: IconName::NavChannels,
                label: crate::tr!(Channels),
                badge: NavBadge::Indefinite(self.channels_active),
                active: self.active_page == NavPage::Channels,
                action: NavAction::Page(NavPage::Channels),
            },
            Destination {
                id: "nav-communities",
                icon: IconName::NavCommunities,
                label: crate::tr!(Communities),
                badge: NavBadge::None,
                active: self.active_page == NavPage::Communities,
                action: NavAction::Page(NavPage::Communities),
            },
        ]
    }

    fn archived(&self) -> Destination {
        Destination {
            id: "nav-archived",
            icon: IconName::NavArchived,
            label: crate::tr!(Archived),
            badge: NavBadge::Definite(self.archived_unread),
            active: self.active_page == NavPage::Archived,
            action: NavAction::Archived,
        }
    }

    fn media(&self) -> Destination {
        Destination {
            id: "nav-media",
            icon: IconName::NavMedia,
            label: crate::tr!(Media),
            badge: NavBadge::None,
            active: self.media_open,
            action: NavAction::Media,
        }
    }

    fn settings(&self) -> Destination {
        Destination {
            id: "nav-settings",
            icon: IconName::NavSettings,
            label: crate::tr!(Settings),
            badge: NavBadge::None,
            active: self.active_page == NavPage::Settings,
            action: NavAction::Settings,
        }
    }

    /// Whether the active destination lives behind More, so the tab itself
    /// carries the active state (and the archived count) for all of them.
    fn more_active(&self) -> bool {
        self.media_open
            || matches!(
                self.active_page,
                NavPage::Archived | NavPage::Settings | NavPage::Profile
            )
    }
}

fn icon_button(destination: &Destination) -> IconButton {
    let action = destination.action;
    IconButton::new(destination.id, destination.icon)
        .circular()
        .large_icon()
        .active(destination.active)
        .nav_badge(destination.badge)
        .on_click(move |window, cx| action.run(window, cx))
}

impl RenderOnce for NavRail {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        match self.layout {
            NavLayout::Rail => self.render_rail(cx).into_any_element(),
            NavLayout::BottomBar { more_open } => self
                .render_bottom_bar(more_open, window, cx)
                .into_any_element(),
        }
    }
}

impl NavRail {
    fn render_rail(self, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let primary = self.primary();
        let archived = self.archived();
        let media = self.media();
        let settings = self.settings();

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
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics.space_sm())
                    .children(primary.iter().map(icon_button)),
            )
            .child(
                div()
                    .w_full()
                    .px(metrics.space_sm())
                    .py(metrics.space_md())
                    .child(Divider::new()),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .child(icon_button(&archived)),
            )
            // Flexible spacer pushing the foot group to the bottom.
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_shrink_0()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(icon_button(&media))
                    .child(icon_button(&settings))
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

    fn render_bottom_bar(
        self,
        more_open: bool,
        window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let viewport = window.viewport_size();

        let mut tabs: Vec<Destination> = self.primary().into_iter().collect();
        tabs.push(Destination {
            id: "nav-more",
            icon: IconName::Grid,
            label: crate::tr!(More),
            badge: NavBadge::Definite(self.archived_unread),
            active: more_open || self.more_active(),
            action: NavAction::More,
        });

        let sheet = more_open.then(|| {
            let rows = [self.archived(), self.media(), self.settings()];
            let profile_active = self.active_page == NavPage::Profile;
            let profile_photo = self.profile_photo.clone();
            // The sheet is a floating surface like any other: its height is
            // clamped to the viewport above the bar, and it scrolls rather
            // than running off the top on a short screen.
            let visible = window.fully_visible_bounds();
            let pad_bottom = (viewport.height - visible.bottom()).max(Pixels::ZERO);
            let pad_left = visible.left().max(Pixels::ZERO);
            let pad_right = (viewport.width - visible.right()).max(Pixels::ZERO);
            // Above the bar, its bottom gap, and a top margin: exactly the
            // space the sheet may occupy without running off the top.
            let max_h = Pixels::from(
                (f32::from(visible.size.height)
                    - f32::from(metrics.phone_nav_bar_height())
                    - f32::from(metrics.space_md()) * 2.0)
                    .max(0.0),
            );
            deferred(
                anchored()
                    .position(point(Pixels::ZERO, Pixels::ZERO))
                    .child(
                        div()
                            .id("phone-more-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .bg(theme.scrim.opacity(0.32))
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                stores::nav(cx).update(cx, |n, cx| n.close_phone_more(cx));
                            })
                            .child(
                                div()
                                    .id("phone-more-sheet")
                                    .debug_selector(|| "phone-more-sheet".into())
                                    .absolute()
                                    .left(pad_left + metrics.space_md())
                                    .right(pad_right + metrics.space_md())
                                    .bottom(
                                        pad_bottom
                                            + metrics.phone_nav_bar_height()
                                            + metrics.space_md(),
                                    )
                                    .max_h(max_h)
                                    .overflow_y_scroll()
                                    .p(metrics.space_sm())
                                    .rounded(theme.radius_lg)
                                    .bg(theme.elevated)
                                    .border_1()
                                    .border_color(theme.border)
                                    .shadow_lg()
                                    .occlude()
                                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                        cx.stop_propagation();
                                    })
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .children(rows.iter().map(|row| sheet_row(row, None, cx)))
                                    .child(sheet_row(
                                        &Destination {
                                            id: "nav-profile",
                                            icon: IconName::User,
                                            label: crate::tr!(Profile),
                                            badge: NavBadge::None,
                                            active: profile_active,
                                            action: NavAction::Profile,
                                        },
                                        Some(profile_photo),
                                        cx,
                                    )),
                            ),
                    ),
            )
            .with_priority(30)
        });

        div()
            .id("workspace-phone-nav")
            .debug_selector(|| "workspace-phone-nav".into())
            .w_full()
            .h(metrics.phone_nav_bar_height())
            .flex_shrink_0()
            .bg(theme.rail)
            .border_t_1()
            .border_color(theme.border_subtle)
            .flex()
            .items_stretch()
            .children(tabs.iter().map(|tab| {
                let action = tab.action;
                let active = tab.active;
                div()
                    .id(SharedString::from(format!("phone-{}", tab.id)))
                    .debug_selector({
                        let id = format!("phone-{}", tab.id);
                        move || id.clone()
                    })
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| action.run(window, cx))
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .gap(metrics.space_xxs())
                    .child(
                        // Visual only: the tab around it owns the click, so
                        // the whole cell is the touch target.
                        IconButton::new(tab.id, tab.icon)
                            .circular()
                            .large_icon()
                            .active(active)
                            .nav_badge(tab.badge),
                    )
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_xxs())
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_center()
                            .text_size(metrics.text_micro())
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(if active {
                                theme.foreground
                            } else {
                                theme.muted_foreground
                            })
                            .child(tab.label),
                    )
            }))
            .when_some(sheet, |el, sheet| el.child(sheet))
    }
}

/// One More-sheet row: icon (or the profile photo), label, and the same
/// definite count the rail badge would show.
fn sheet_row(
    destination: &Destination,
    profile_photo: Option<Option<ImageSource>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let action = destination.action;
    let count = match destination.badge {
        NavBadge::Definite(count) if count > 0 => Some(count),
        _ => None,
    };
    div()
        .id(SharedString::from(format!("phone-more-{}", destination.id)))
        .debug_selector({
            let id = format!("phone-more-{}", destination.id);
            move || id.clone()
        })
        .w_full()
        .min_h(metrics.touch_target())
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_md)
        .cursor_pointer()
        .when(destination.active, |el| el.bg(theme.list_active))
        .hover(|s| s.bg(theme.list_hover))
        .on_click(move |_, window, cx| action.run(window, cx))
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(match profile_photo {
            Some(photo) => Avatar::user_placeholder()
                .photo(photo)
                .small()
                .active(destination.active)
                .into_any_element(),
            None => IconButton::new(destination.id, destination.icon)
                .circular()
                .large_icon()
                .active(destination.active)
                .into_any_element(),
        })
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .overflow_hidden()
                .text_ellipsis()
                .whitespace_nowrap()
                .text_size(metrics.text_body())
                .text_color(theme.foreground)
                .child(destination.label),
        )
        .when_some(count, |el, count| {
            el.child(
                div()
                    .min_w(metrics.checkbox_size())
                    .h(metrics.checkbox_size())
                    .px(metrics.space_xs())
                    .rounded_full()
                    .bg(theme.primary)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(metrics.text_micro())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.primary_foreground)
                    .child(if count > 99 {
                        "99+".to_string()
                    } else {
                        count.to_string()
                    }),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, Render, px, size};

    struct PhoneNav;
    impl Render for PhoneNav {
        fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let more_open = stores::nav(cx).read(cx).is_phone_more_open();
            div()
                .size_full()
                .flex()
                .flex_col()
                .child(div().flex_1())
                .child(
                    NavRail::new(NavPage::Chats, false, 3, 0, true, false, 2, None)
                        .bottom_bar(more_open),
                )
        }
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn phone_bottom_bar_and_more_sheet_stay_inside_the_viewport(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
        });
        let handle = cx.open_window(size(px(360.), px(640.)), |_, _| PhoneNav);
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();

        let bar = visual.debug_bounds("workspace-phone-nav").unwrap();
        assert_eq!(f32::from(bar.origin.x), 0.0);
        assert_eq!(f32::from(bar.size.width), 360.0);
        assert_eq!(f32::from(bar.origin.y + bar.size.height), 640.0);
        for tab in [
            "phone-nav-chats",
            "phone-nav-calls",
            "phone-nav-status",
            "phone-nav-channels",
            "phone-nav-communities",
            "phone-nav-more",
        ] {
            let bounds = visual.debug_bounds(tab).unwrap();
            assert!(f32::from(bounds.origin.x) >= 0.0, "{tab} off the left edge");
            assert!(
                f32::from(bounds.origin.x + bounds.size.width) <= 360.0,
                "{tab} off the right edge"
            );
        }
        assert!(visual.debug_bounds("phone-more-sheet").is_none());

        let more = visual.debug_bounds("phone-nav-more").unwrap();
        visual.simulate_click(more.center(), Default::default());
        visual.run_until_parked();
        visual.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
        let sheet = visual.debug_bounds("phone-more-sheet").unwrap();
        assert!(f32::from(sheet.origin.x) >= 0.0);
        assert!(f32::from(sheet.origin.x + sheet.size.width) <= 360.0);
        assert!(f32::from(sheet.origin.y) >= 0.0);
        assert!(
            f32::from(sheet.origin.y + sheet.size.height) <= f32::from(bar.origin.y),
            "sheet must sit above the tab bar"
        );
        for row in [
            "phone-more-nav-archived",
            "phone-more-nav-media",
            "phone-more-nav-settings",
            "phone-more-nav-profile",
        ] {
            assert!(visual.debug_bounds(row).is_some(), "{row} missing");
        }
    }
}
