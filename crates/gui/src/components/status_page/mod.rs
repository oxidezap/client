//! Status workspace column, segmented rings, privacy sub-page, and re-exported
//! global [`StatusOverlay`] (viewer, composers, privacy contact picker).

mod composer;
mod overlay;
mod privacy;
mod viewer;

use std::f32::consts::TAU;

use chrono::{DateTime, Local, Utc};
use gpui::{
    App, Bounds, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, PathBuilder, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, canvas, deferred, div, point,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{STATUS_BROADCAST_JID, StatusAuthor, StatusFeed};

pub use overlay::StatusOverlay;

use crate::stores::{self, StatusStore, StatusSubPage};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{
    Avatar, CustomScrollbar, Heading, IconButton, IconName, Relevancy, Text, TextScale,
};

/// Active header or row popover menu in the Status column.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StatusHeaderMenu {
    More,
    Add,
    AddChannel,
    MyStatusAdd,
}

pub struct StatusPage {
    scroll: ScrollHandle,
    header_menu: Option<(StatusHeaderMenu, Point<Pixels>)>,
}

impl StatusPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chats = stores::chats(cx);
        let timeline = stores::timeline(cx);
        let session = stores::session(cx);
        let status = stores::status(cx);
        let ui = stores::ui(cx);

        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&timeline, |_, _, cx| cx.notify()).detach();
        cx.observe(&session, |_, _, cx| cx.notify()).detach();
        cx.observe(&status, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            scroll: ScrollHandle::new(),
            header_menu: None,
        }
    }

    /// Handle Escape key inside Status column popovers & privacy sub-page.
    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.header_menu.take().is_some() {
            cx.notify();
            return true;
        }
        let sub_page = stores::status(cx).read(cx).sub_page();
        if sub_page == StatusSubPage::Privacy {
            stores::status(cx).update(cx, |st, cx| st.set_sub_page(StatusSubPage::Main, cx));
            return true;
        }
        false
    }

    fn render_header_popover(
        &self,
        menu: StatusHeaderMenu,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;

        let item =
            |id: &'static str,
             icon: IconName,
             label: &'static str,
             on_click: Box<dyn Fn(&mut StatusPage, &mut Context<StatusPage>)>| {
                div()
                    .id(id)
                    .w_full()
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.header_menu = None;
                        on_click(this, cx);
                        cx.notify();
                    }))
                    .child(
                        svg()
                            .path(icon.path())
                            .size(metrics.icon_small())
                            .text_color(theme.foreground),
                    )
                    .child(
                        Text::new(label)
                            .scale(TextScale::Body)
                            .medium()
                            .relevancy(Relevancy::Primary),
                    )
            };

        let items: Vec<gpui::AnyElement> = match menu {
            StatusHeaderMenu::More => vec![
                item(
                    "st-menu-privacy",
                    IconName::Lock,
                    crate::tr!(StatusPrivacy),
                    Box::new(|_, cx| {
                        stores::status(cx).update(cx, |st, cx| {
                            st.set_sub_page(StatusSubPage::Privacy, cx);
                        });
                    }),
                )
                .into_any_element(),
            ],
            StatusHeaderMenu::Add | StatusHeaderMenu::MyStatusAdd => vec![
                item(
                    "st-menu-media",
                    IconName::Image,
                    crate::tr!(PhotosAndVideos),
                    Box::new(|_, cx| {
                        crate::hooks::pick_status_media_and_open_composer(false, cx);
                    }),
                )
                .into_any_element(),
                item(
                    "st-menu-text",
                    IconName::Edit,
                    crate::tr!(Text),
                    Box::new(|_, cx| {
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_text_composer(false, cx);
                        });
                    }),
                )
                .into_any_element(),
            ],
            StatusHeaderMenu::AddChannel => vec![
                item(
                    "st-menu-ch-media",
                    IconName::Image,
                    crate::tr!(PhotosAndVideos),
                    Box::new(|_, cx| {
                        crate::hooks::pick_status_media_and_open_composer(true, cx);
                    }),
                )
                .into_any_element(),
                item(
                    "st-menu-ch-text",
                    IconName::Edit,
                    crate::tr!(Text),
                    Box::new(|_, cx| {
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_text_composer(true, cx);
                        });
                    }),
                )
                .into_any_element(),
            ],
        };

        deferred(
            div()
                .id("st-menu-backdrop")
                .absolute()
                .inset_0()
                .size_full()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, _, cx| {
                        this.header_menu = None;
                        cx.notify();
                    }),
                )
                .child(
                    anchored()
                        .position(anchor)
                        .snap_to_window_with_margin(metrics.space_sm())
                        .child(
                            div()
                                .id("st-menu-card")
                                .w(metrics.status_menu_width())
                                .p(metrics.space_xs())
                                .rounded(theme.radius_lg)
                                .bg(theme.elevated)
                                .border_1()
                                .border_color(theme.border)
                                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                    cx.stop_propagation();
                                })
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xxs())
                                .children(items),
                        ),
                ),
        )
        .with_priority(35)
        .into_any_element()
    }
}

fn current_feed(cx: &App, now: DateTime<Utc>) -> StatusFeed {
    let (own_jid, own_lid) = own_identity(cx);
    let msgs = stores::timeline(cx)
        .read(cx)
        .messages_for(STATUS_BROADCAST_JID);
    stores::status(cx).read(cx).build_feed(
        &msgs,
        stores::chats(cx).read(cx),
        own_jid.as_deref(),
        own_lid.as_deref(),
        now,
    )
}

fn can_open_chat_status(cx: &App) -> bool {
    let nav = stores::nav(cx);
    let nav = nav.read(cx);
    let status = stores::status(cx);
    let status = status.read(cx);
    matches!(
        nav.active_page(),
        stores::NavPage::Chats | stores::NavPage::Archived
    ) && !nav.viewer_open()
        && !nav.is_media_modal_open()
        && !stores::ui(cx).read(cx).is_app_locked()
        && !stores::calls(cx).read(cx).calls.is_busy()
        && status.viewer().is_none()
        && status.composer().is_none()
        && status.privacy_picker_mode().is_none()
}

fn open_loaded_chat_status(jid: &str, cx: &mut App) -> bool {
    let feed = current_feed(cx, oxidezap_core::time::now_utc());
    let Some(author) = ({
        let chats = stores::chats(cx);
        let chats = chats.read(cx);
        chats
            .chat_by_jid(jid)
            .and_then(|chat| StatusStore::author_for_chat(&feed, &chat, chats))
    }) else {
        return false;
    };
    open_slide(&feed, author, false, cx);
    true
}

pub(crate) fn open_chat_status(jid: &str, cx: &mut App) {
    if !can_open_chat_status(cx) || open_loaded_chat_status(jid, cx) {
        return;
    }
    let status = stores::status(cx);
    if !status.read(cx).loading_page() {
        crate::hooks::reload_status_messages(cx);
    }
    if status.read(cx).loading_page() {
        status.update(cx, |s, _| s.pending_avatar = Some(jid.to_owned()));
    }
}

pub(crate) fn resume_chat_status(cx: &mut App) {
    let status = stores::status(cx);
    let Some(jid) = status.read(cx).pending_avatar.clone() else {
        return;
    };
    if !can_open_chat_status(cx)
        || (!open_loaded_chat_status(&jid, cx) && !status.read(cx).loading_page())
    {
        status.update(cx, |s, _| s.pending_avatar = None);
    }
}

pub fn open_author_in_viewer(author_jid: String, viewing_mine: bool, cx: &mut App) {
    let feed = current_feed(cx, oxidezap_core::time::now_utc());
    let Some(author) = (if viewing_mine {
        feed.mine()
    } else {
        feed.author(&author_jid)
    }) else {
        return;
    };
    open_slide(&feed, author, viewing_mine, cx);
}

fn open_slide(feed: &StatusFeed, author: &StatusAuthor, viewing_mine: bool, cx: &mut App) {
    let author_jid = author.jid.clone();
    let Some(msg) = feed
        .updates_of(author)
        .find(|m| viewing_mine || !m.is_read)
        .or_else(|| feed.updates_of(author).next())
    else {
        return;
    };
    let msg_id = msg.id.clone();
    let duration_ms = StatusStore::slide_duration_ms(msg);
    let is_unseen = !msg.is_read;

    stores::status(cx).update(cx, |st, cx| {
        st.open_viewer(author_jid, msg_id.clone(), duration_ms, viewing_mine, cx);
    });
    if !viewing_mine && is_unseen {
        crate::hooks::mark_status_watched(vec![msg_id], cx);
    }
}

impl Render for StatusPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::StatusPage,
        );
        let metrics = cx.product().metrics;
        let (surface_bg, hover_bg, primary, primary_soft, primary_fg, radius_md) = {
            let theme = cx.theme();
            (
                theme.surface,
                theme.list_hover,
                theme.primary,
                theme.primary_soft,
                theme.primary_foreground,
                theme.radius_md,
            )
        };
        let viewport_w = window.viewport_size().width;
        let is_narrow = stores::UiStore::is_narrow_viewport(viewport_w, metrics);
        let sidebar_width = if is_narrow {
            Pixels::from(
                (f32::from(viewport_w) - f32::from(metrics.nav_rail_width()))
                    .max(f32::from(metrics.sidebar_width_min())),
            )
        } else {
            stores::ui(cx)
                .read(cx)
                .effective_sidebar_width(viewport_w, metrics)
        };

        let account_photo = stores::session(cx).read(cx).account_avatar_source();
        let now = oxidezap_core::time::now_utc();
        let sub_page = stores::status(cx).read(cx).sub_page();
        let feed = current_feed(cx, now);
        let admin_channels = stores::chats(cx).read(cx).owned_or_admin_channels();
        let my_status_subtitle = feed
            .mine()
            .map(|author| format_status_time(author.latest, now))
            .unwrap_or_else(|| crate::tr!(ClickToAddStatusUpdate).to_string());
        let my_status_count = feed.mine().map_or(0, |a| a.updates.len());
        let has_any = !feed.authors().is_empty();
        let failed = stores::status(cx).read(cx).failed_page().is_some();
        let loading = stores::status(cx).read(cx).loading_page();
        let can_retry = stores::session(cx).read(cx).client_arc().is_some();

        let mut recent_rows = Vec::new();
        let mut viewed_rows = Vec::new();
        for author in feed.authors() {
            if author.unseen > 0 {
                recent_rows.push(self.render_author_row("st-rec", author, now, cx));
            } else {
                viewed_rows.push(self.render_author_row("st-view", author, now, cx));
            }
        }

        let sidebar_content = if sub_page == StatusSubPage::Privacy {
            privacy::render_privacy_subpage(cx)
        } else {
            let this_more = cx.entity();
            let this_add = cx.entity();
            let this_mine = cx.entity();
            let this_ch = cx.entity();
            let mine_has_updates = feed.mine().is_some();

            div()
                .size_full()
                .flex()
                .flex_col()
                .min_h(Pixels::ZERO)
                .child(
                    div()
                        .w_full()
                        .px(metrics.space_lg())
                        .pt(metrics.space_lg())
                        .pb(metrics.space_sm())
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(Heading::title(crate::tr!(Status)))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_xs())
                                .child(
                                    div()
                                        .id("status-more-wrap")
                                        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                            let pos = point(
                                                Pixels::from(
                                                    (f32::from(ev.position.x)
                                                        - f32::from(metrics.status_menu_width())
                                                        + f32::from(metrics.space_xl()))
                                                    .max(f32::from(metrics.space_sm())),
                                                ),
                                                ev.position.y + metrics.space_lg(),
                                            );
                                            this_more.update(cx, |p, cx| {
                                                p.header_menu = Some((StatusHeaderMenu::More, pos));
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            IconButton::new("status-more", IconName::MoreVertical)
                                                .circular(),
                                        ),
                                )
                                .child(
                                    div()
                                        .id("status-add-wrap")
                                        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                            let pos = point(
                                                Pixels::from(
                                                    (f32::from(ev.position.x)
                                                        - f32::from(metrics.status_menu_width())
                                                        + f32::from(metrics.space_xl()))
                                                    .max(f32::from(metrics.space_sm())),
                                                ),
                                                ev.position.y + metrics.space_lg(),
                                            );
                                            this_add.update(cx, |p, cx| {
                                                p.header_menu = Some((StatusHeaderMenu::Add, pos));
                                                cx.notify();
                                            });
                                        })
                                        .child(
                                            IconButton::new("status-add", IconName::CirclePlus)
                                                .circular(),
                                        ),
                                ),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .w_full()
                        .child(
                            div()
                                .id("status-scroll")
                                .size_full()
                                .overflow_y_scroll()
                                .track_scroll(&self.scroll)
                                .px(metrics.space_sm())
                                .pb(metrics.space_md())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xxs())
                                .child(
                                    div()
                                        .id("status-my-status")
                                        .w_full()
                                        .flex_shrink_0()
                                        .px(metrics.space_md())
                                        .py(metrics.space_sm())
                                        .rounded(radius_md)
                                        .cursor_pointer()
                                        .hover(move |s| s.bg(hover_bg))
                                        .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                            let pos = ev.position;
                                            this_mine.update(cx, |p, cx| {
                                                if mine_has_updates {
                                                    p.header_menu = None;
                                                    open_author_in_viewer(String::new(), true, cx);
                                                } else {
                                                    p.header_menu =
                                                        Some((StatusHeaderMenu::MyStatusAdd, pos));
                                                    cx.notify();
                                                }
                                            });
                                        })
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_md())
                                        .child(
                                            div()
                                                .relative()
                                                .size(metrics.status_ring_size())
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(render_status_ring(
                                                    my_status_count.max(12),
                                                    my_status_count,
                                                    my_status_count == 0,
                                                    cx,
                                                ))
                                                .child(
                                                    Avatar::user_placeholder().photo(account_photo),
                                                )
                                                .child(
                                                    div()
                                                        .absolute()
                                                        .bottom_0()
                                                        .right_0()
                                                        .size(metrics.checkbox_size_sm())
                                                        .rounded_full()
                                                        .bg(primary)
                                                        .border_1()
                                                        .border_color(surface_bg)
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .child(
                                                            svg()
                                                                .path(IconName::Plus.path())
                                                                .size(Pixels::from(
                                                                    f32::from(metrics.icon_micro())
                                                                        .round(),
                                                                ))
                                                                .text_color(primary_fg),
                                                        ),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(Pixels::ZERO)
                                                .flex()
                                                .flex_col()
                                                .gap(metrics.space_xxs())
                                                .child(
                                                    Text::new(crate::tr!(MyStatus))
                                                        .scale(TextScale::Body)
                                                        .semibold()
                                                        .relevancy(Relevancy::Primary),
                                                )
                                                .child(
                                                    Text::new(my_status_subtitle)
                                                        .scale(TextScale::Meta)
                                                        .relevancy(Relevancy::Muted),
                                                ),
                                        ),
                                )
                                // STRICT GATE: Add channel status ONLY shown when user owns or admins a channel.
                                .when(!admin_channels.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .id("status-channel-status")
                                            .w_full()
                                            .flex_shrink_0()
                                            .px(metrics.space_md())
                                            .py(metrics.space_sm())
                                            .rounded(radius_md)
                                            .cursor_pointer()
                                            .hover(move |s| s.bg(hover_bg))
                                            .on_mouse_down(MouseButton::Left, move |ev, _, cx| {
                                                let pos = ev.position;
                                                this_ch.update(cx, |p, cx| {
                                                    p.header_menu =
                                                        Some((StatusHeaderMenu::AddChannel, pos));
                                                    cx.notify();
                                                });
                                            })
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_md())
                                            .child(
                                                div()
                                                    .relative()
                                                    .size(metrics.status_ring_size())
                                                    .flex()
                                                    .items_center()
                                                    .justify_center()
                                                    .child(
                                                        div()
                                                            .size(metrics.avatar_row())
                                                            .rounded_full()
                                                            .bg(primary_soft)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .path(
                                                                        IconName::NavChannels
                                                                            .path(),
                                                                    )
                                                                    .size(metrics.icon_media())
                                                                    .text_color(primary),
                                                            ),
                                                    )
                                                    .child(
                                                        div()
                                                            .absolute()
                                                            .bottom_0()
                                                            .right_0()
                                                            .size(metrics.checkbox_size_sm())
                                                            .rounded_full()
                                                            .bg(primary)
                                                            .border_1()
                                                            .border_color(surface_bg)
                                                            .flex()
                                                            .items_center()
                                                            .justify_center()
                                                            .child(
                                                                svg()
                                                                    .path(IconName::Plus.path())
                                                                    .size(Pixels::from(
                                                                        f32::from(
                                                                            metrics.icon_micro(),
                                                                        )
                                                                        .round(),
                                                                    ))
                                                                    .text_color(primary_fg),
                                                            ),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w(Pixels::ZERO)
                                                    .flex()
                                                    .flex_col()
                                                    .gap(metrics.space_xxs())
                                                    .child(
                                                        Text::new(crate::tr!(AddChannelStatus))
                                                            .scale(TextScale::Body)
                                                            .semibold()
                                                            .relevancy(Relevancy::Primary),
                                                    )
                                                    .child(
                                                        Text::new(crate::tr!(
                                                            ClickToAddStatusUpdate
                                                        ))
                                                        .scale(TextScale::Meta)
                                                        .relevancy(Relevancy::Muted),
                                                    ),
                                            ),
                                    )
                                })
                                .when(!recent_rows.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .px(metrics.space_md())
                                            .pt(metrics.space_lg())
                                            .pb(metrics.space_xs())
                                            .child(
                                                Text::new(crate::tr!(Recent))
                                                    .scale(TextScale::Meta)
                                                    .semibold()
                                                    .relevancy(Relevancy::Muted),
                                            ),
                                    )
                                    .children(recent_rows)
                                })
                                .when(!viewed_rows.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .px(metrics.space_md())
                                            .pt(metrics.space_lg())
                                            .pb(metrics.space_xs())
                                            .child(
                                                Text::new(crate::tr!(Viewed))
                                                    .scale(TextScale::Meta)
                                                    .semibold()
                                                    .relevancy(Relevancy::Muted),
                                            ),
                                    )
                                    .children(viewed_rows)
                                })
                                .when(failed, |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .flex_shrink_0()
                                            .py(metrics.space_lg())
                                            .flex()
                                            .flex_col()
                                            .items_center()
                                            .gap(metrics.space_sm())
                                            .child(
                                                Text::new(crate::tr!(StatusFeedLoadFailed))
                                                    .scale(TextScale::Meta),
                                            )
                                            .child(
                                                crate::widgets::Button::new(
                                                    "retry-status-feed",
                                                    crate::tr!(TryAgain),
                                                )
                                                .secondary()
                                                .disabled(!can_retry)
                                                .on_click(|_, cx| {
                                                    crate::hooks::daemon_sync::retry_status_page(cx)
                                                }),
                                            ),
                                    )
                                })
                                .when(!has_any && !failed, |el| {
                                    el.child(
                                        div()
                                            .px(metrics.space_md())
                                            .py(metrics.space_xxl())
                                            .flex()
                                            .justify_center()
                                            .child(
                                                Text::new(if loading {
                                                    crate::tr!(Loading)
                                                } else {
                                                    crate::tr!(NoStatusUpdates)
                                                })
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                            ),
                                    )
                                }),
                        )
                        .child(CustomScrollbar::vertical(
                            "status-scrollbar",
                            self.scroll.clone(),
                        )),
                )
                .into_any_element()
        };

        let header_overlay = self
            .header_menu
            .map(|(menu, pos)| self.render_header_popover(menu, pos, cx));

        div()
            .id("status-column")
            .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
            .h_full()
            .bg(surface_bg)
            .overflow_hidden()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(sidebar_content)
            .when_some(header_overlay, |el, ov| el.child(ov))
    }
}

impl StatusPage {
    fn render_author_row(
        &self,
        id_prefix: &'static str,
        author: &StatusAuthor,
        now: DateTime<Utc>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;
        let avatar_key = stores::chats(cx)
            .read(cx)
            .avatar_key_for_sender(&author.jid);
        let photo = crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);
        let avatar = if photo.is_some() {
            Avatar::user_placeholder().photo(photo)
        } else {
            Avatar::from_name(&author.name)
        };
        let ts = format_status_time(author.latest, now);
        let author_jid = author.jid.clone();
        let total = author.updates.len().max(1);
        let unseen = author.unseen;

        div()
            .id(SharedString::from(format!("{id_prefix}-{}", author.jid)))
            .w_full()
            .flex_shrink_0()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(cx.listener(move |_, _, _, cx| {
                open_author_in_viewer(author_jid.clone(), false, cx);
            }))
            .flex()
            .items_center()
            .gap(metrics.space_md())
            .child(
                div()
                    .relative()
                    .size(metrics.status_ring_size())
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(render_status_ring(total, unseen, false, cx))
                    .child(avatar),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .child(
                        div()
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_strong())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(author.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(theme.muted_foreground)
                            .child(ts),
                    ),
            )
            .into_any_element()
    }
}

/// Draw segmented circular arcs around a Status avatar using `canvas` + `PathBuilder`.
fn render_status_ring(
    total: usize,
    unseen: usize,
    dashed_empty: bool,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let unseen_color = theme.primary;
    let seen_color = theme.muted_foreground.opacity(0.42);
    let stroke_w = metrics.ring_gap() * 0.72;

    canvas(
        |_bounds, _window, _cx| (),
        move |bounds: Bounds<Pixels>, (), window: &mut Window, _cx: &mut App| {
            let cx_f = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
            let cy_f = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
            let r = (f32::from(bounds.size.width).min(f32::from(bounds.size.height)) * 0.5)
                - f32::from(stroke_w) * 0.6;
            if r <= 1.0 {
                return;
            }
            let segs = total.clamp(1, 24);
            let gap_rad = if segs == 1 && !dashed_empty {
                0.0
            } else if dashed_empty {
                0.18
            } else {
                0.14
            };
            let arc_span = (TAU / segs as f32 - gap_rad).max(0.08);
            let steps = if segs == 1 { 40 } else { 14 };
            let start_offset = -TAU * 0.25;

            for i in 0..segs {
                let is_unseen = !dashed_empty && i < unseen;
                let a0 = start_offset + (i as f32) * (TAU / segs as f32) + gap_rad * 0.5;
                let mut b = PathBuilder::stroke(stroke_w);
                for s in 0..=steps {
                    let t = s as f32 / steps as f32;
                    let ang = a0 + arc_span * t;
                    let px_pt = point(
                        Pixels::from(cx_f + r * ang.cos()),
                        Pixels::from(cy_f + r * ang.sin()),
                    );
                    if s == 0 {
                        b.move_to(px_pt);
                    } else {
                        b.line_to(px_pt);
                    }
                }
                if let Ok(path) = b.build() {
                    window.paint_path(path, if is_unseen { unseen_color } else { seen_color });
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full()
    .into_any_element()
}

pub(super) fn own_identity(cx: &App) -> (Option<String>, Option<String>) {
    let s = stores::session(cx);
    let store = s.read(cx);
    (
        store.account().and_then(|a| a.jid.clone()),
        store.account().and_then(|a| a.lid.clone()),
    )
}

/// Format a status timestamp as `"Today at 03:09"` / `"Yesterday at 19:13"` (24h).
pub(super) fn format_status_time(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let local_ts = ts.with_timezone(&Local);
    let local_now = now.with_timezone(&Local);
    let clock = local_ts.format("%H:%M").to_string();
    let day_diff = (local_now.date_naive() - local_ts.date_naive()).num_days();
    if day_diff == 0 {
        format!("{} {clock}", crate::tr!(TodayAt))
    } else if day_diff == 1 {
        format!("{} {clock}", crate::tr!(YesterdayAt))
    } else {
        local_ts.format("%d/%m/%Y").to_string()
    }
}

/// Compact relative age displayed in the Status Viewer header (`"Just now"`, `"12m"`, `"8h"`).
pub(super) fn format_relative_age(ts: DateTime<Utc>, now: DateTime<Utc>) -> String {
    let secs = (now - ts).num_seconds().max(0);
    if secs < 60 {
        crate::tr!(JustNow).to_string()
    } else if secs < 3600 {
        format!("{}m", secs / 60)
    } else {
        format!("{}h", secs / 3600)
    }
}

fn status_action(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    div()
        .id(id)
        .cursor_pointer()
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            div()
                .size(metrics.media_control())
                .rounded_full()
                .bg(theme.elevated)
                .border_1()
                .border_color(theme.border_subtle)
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    svg()
                        .path(icon.path())
                        .size(metrics.icon_media())
                        .text_color(theme.foreground),
                ),
        )
        .child(
            Text::new(label)
                .scale(TextScale::Meta)
                .medium()
                .relevancy(Relevancy::Secondary),
        )
        .into_any_element()
}

/// Right-hand Status overview pane (`Share statuses` + interactive composer triggers).
pub fn render_status_detail(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("status-detail-pane")
        .flex_1()
        .h_full()
        .bg(theme.surface)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_lg())
        .p(metrics.space_xxl())
        .child(
            svg()
                .path(IconName::NavStatus.path())
                .size(metrics.avatar_call())
                .text_color(theme.muted_foreground.opacity(0.45)),
        )
        .child(Heading::display(crate::tr!(ShareStatuses)).centered())
        .child(
            div().max_w(metrics.notice_width()).child(
                Text::new(crate::tr!(ShareStatusesDesc))
                    .scale(TextScale::Body)
                    .relevancy(Relevancy::Muted)
                    .centered(),
            ),
        )
        .child(
            div()
                .pt(metrics.space_md())
                .flex()
                .items_center()
                .gap(metrics.space_xxl())
                .child(status_action(
                    "status-action-text",
                    IconName::Edit,
                    crate::tr!(TextStatus),
                    |_, cx| {
                        stores::status(cx).update(cx, |st, cx| {
                            st.open_text_composer(false, cx);
                        });
                    },
                    cx,
                ))
                .child(status_action(
                    "status-action-media",
                    IconName::Camera,
                    crate::tr!(PhotoAndVideo),
                    |_, cx| {
                        crate::hooks::pick_status_media_and_open_composer(false, cx);
                    },
                    cx,
                )),
        )
}
