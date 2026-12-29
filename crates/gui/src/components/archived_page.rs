//! Archived chats column reusing `chat_list::render_chat_row` so every row
//! matches the main Chats list (avatars, status rings, disappearing badges,
//! unread counters, delivery ticks, previews, and right-click context menu).

use std::marker::PhantomData;

use gpui::{
    App, Context, FontWeight, InteractiveElement as _, IntoElement, MouseButton,
    ParentElement as _, Pixels, Point, Render, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div,
    prelude::FluentBuilder as _, svg,
};

use crate::components::chat_list::{RowProps, render_chat_row};
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::{CustomScrollbar, Divider, Heading, IconName, Relevancy, Text, TextScale};

pub struct ArchivedPage {
    scroll: ScrollHandle,
    row_menu: Option<(String, Point<Pixels>)>,
    last_logged_count: Option<usize>,
}

impl ArchivedPage {
    pub fn new(cx: &mut Context<Self>) -> Self {
        let chats = stores::chats(cx);
        let ui = stores::ui(cx);
        cx.observe(&chats, |_, _, cx| cx.notify()).detach();
        cx.observe(&ui, |_, _, cx| cx.notify()).detach();

        Self {
            scroll: ScrollHandle::new(),
            row_menu: None,
            last_logged_count: None,
        }
    }

    /// Close an open row context menu on `Esc`.
    pub fn handle_escape(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.row_menu.take().is_some() {
            cx.notify();
            return true;
        }
        false
    }
}

fn menu_item(
    id: &'static str,
    icon: IconName,
    label: &'static str,
    danger: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let hover_bg = theme.list_hover;

    div()
        .id(id)
        .w_full()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_sm)
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, w, cx| on_click(w, cx))
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            svg()
                .path(icon.path())
                .size(icon_sm)
                .flex_shrink_0()
                .text_color(fg),
        )
        .child(
            div()
                .text_size(metrics.text_secondary())
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .whitespace_nowrap()
                .child(label),
        )
        .into_any_element()
}

impl Render for ArchivedPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let _perf = crate::hooks::perf_monitor::ElementRenderGuard::begin(
            crate::hooks::perf_monitor::ElementKind::ArchivedPage,
        );
        let theme = cx.theme();
        let metrics = cx.product().metrics;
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
        let now = oxidezap_core::time::now_utc();
        let this = cx.entity();

        let (own_jid, own_lid) = {
            let s = stores::session(cx);
            let store = s.read(cx);
            (
                store.account().and_then(|a| a.jid.clone()),
                store.account().and_then(|a| a.lid.clone()),
            )
        };

        let (selected_jid, rows_data, archived_loading) = {
            let c = stores::chats(cx);
            let store = c.read(cx);
            let sel = store.selected_jid().map(str::to_owned);
            let archived = store.archived_chats();
            let loading = store.is_archived_loading();
            let list = archived
                .into_iter()
                .map(|chat| {
                    let display_name =
                        store.display_name_for(&chat, own_jid.as_deref(), own_lid.as_deref());
                    let presence = store.presence_for(&chat.jid);
                    (chat, display_name, presence)
                })
                .collect::<Vec<_>>();
            (sel, list, loading)
        };

        if self.last_logged_count != Some(rows_data.len()) {
            self.last_logged_count = Some(rows_data.len());
            log::info!(
                "[archived] ArchivedPage rendered rows={} loading={archived_loading}",
                rows_data.len()
            );
        }

        let is_empty = rows_data.is_empty();
        let rows: Vec<gpui::AnyElement> = rows_data
            .into_iter()
            .map(|(chat, display_name, presence)| {
                let jid_sel = chat.jid.clone();
                let jid_ctx = chat.jid.clone();
                let is_selected = selected_jid.as_deref() == Some(&chat.jid);
                let e_ctx = this.clone();
                render_chat_row(
                    RowProps {
                        chat,
                        display_name,
                        community_parent: None,
                        parent_avatar_key: None,
                        presence,
                        preview_sticker: None,
                        status_ring: None,
                        selected: is_selected,
                        multi_select: false,
                        checked: false,
                        now,
                        _marker: PhantomData,
                    },
                    move |_, cx| {
                        crate::hooks::select_chat(Some(jid_sel.clone()), cx);
                    },
                    move |pos, _, cx| {
                        e_ctx.update(cx, |p, cx| {
                            p.row_menu = Some((jid_ctx.clone(), pos));
                            cx.notify();
                        });
                    },
                    cx,
                )
            })
            .collect();

        let menu_overlay = self.row_menu.clone().and_then(|(menu_jid, anchor)| {
            let chat = stores::chats(cx).read(cx).chat_by_jid(&menu_jid)?;
            let is_muted = crate::utils::mute_active(chat.muted_until, now);
            let is_unread = chat.unread_count > 0 || chat.manually_unread;
            let is_fav = chat.is_favorite;
            let j_unarch = menu_jid.clone();
            let j_mute = menu_jid.clone();
            let j_read = menu_jid.clone();
            let j_fav = menu_jid.clone();
            let j_del = menu_jid;
            let e_close_bg = this.clone();
            let e_unarch = this.clone();
            let e_mute = this.clone();
            let e_read = this.clone();
            let e_fav = this.clone();
            let e_del = this.clone();
            let viewport = window.viewport_size();

            Some(
                deferred(
                    div()
                        .id("archived-row-menu-backdrop")
                        .w(viewport.width)
                        .h(viewport.height)
                        .on_mouse_down(MouseButton::Left, move |_, _, cx| {
                            e_close_bg.update(cx, |p, cx| {
                                p.row_menu = None;
                                cx.notify();
                            });
                        })
                        .child(
                            anchored()
                                .position(anchor)
                                .snap_to_window_with_margin(metrics.space_md())
                                .child(
                                    div()
                                        .id("archived-row-menu-panel")
                                        .min_w(metrics.status_menu_width())
                                        .p(metrics.space_xs())
                                        .rounded(theme.radius_lg)
                                        .bg(theme.elevated)
                                        .border_1()
                                        .border_color(theme.border)
                                        .occlude()
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation()
                                        })
                                        .flex()
                                        .flex_col()
                                        .gap(metrics.space_xxs())
                                        .child(menu_item(
                                            "arch-menu-unarchive",
                                            IconName::NavArchived,
                                            crate::tr!(UnarchiveChat),
                                            false,
                                            cx,
                                            move |_, cx| {
                                                crate::hooks::archive_chat(
                                                    j_unarch.clone(),
                                                    false,
                                                    cx,
                                                );
                                                e_unarch.update(cx, |p, cx| {
                                                    p.row_menu = None;
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                        .child(menu_item(
                                            "arch-menu-mute",
                                            IconName::BellOff,
                                            if is_muted {
                                                crate::tr!(UnmuteNotifications)
                                            } else {
                                                crate::tr!(MuteNotifications)
                                            },
                                            false,
                                            cx,
                                            move |_, cx| {
                                                let dur = if is_muted { Some(0) } else { None };
                                                crate::hooks::mute_chat(j_mute.clone(), dur, cx);
                                                e_mute.update(cx, |p, cx| {
                                                    p.row_menu = None;
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                        .child(menu_item(
                                            "arch-menu-read",
                                            IconName::MailUnread,
                                            if is_unread {
                                                crate::tr!(MarkAsRead)
                                            } else {
                                                crate::tr!(MarkAsUnread)
                                            },
                                            false,
                                            cx,
                                            move |_, cx| {
                                                crate::hooks::set_chat_unread(
                                                    j_read.clone(),
                                                    !is_unread,
                                                    cx,
                                                );
                                                e_read.update(cx, |p, cx| {
                                                    p.row_menu = None;
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                        .child(menu_item(
                                            "arch-menu-fav",
                                            IconName::Heart,
                                            if is_fav {
                                                crate::tr!(RemoveFromFavourites)
                                            } else {
                                                crate::tr!(AddToFavourites)
                                            },
                                            false,
                                            cx,
                                            move |_, cx| {
                                                crate::hooks::toggle_favorite(
                                                    j_fav.clone(),
                                                    !is_fav,
                                                    cx,
                                                );
                                                e_fav.update(cx, |p, cx| {
                                                    p.row_menu = None;
                                                    cx.notify();
                                                });
                                            },
                                        ))
                                        .child(Divider::new())
                                        .child(menu_item(
                                            "arch-menu-delete",
                                            IconName::Trash,
                                            crate::tr!(DeleteChat),
                                            true,
                                            cx,
                                            move |_, cx| {
                                                crate::hooks::delete_chat(j_del.clone(), cx);
                                                e_del.update(cx, |p, cx| {
                                                    p.row_menu = None;
                                                    cx.notify();
                                                });
                                            },
                                        )),
                                ),
                        ),
                )
                .with_priority(30),
            )
        });

        let theme = cx.theme();
        div()
            .id("archived-column")
            .when(is_narrow, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!is_narrow, |el| el.w(sidebar_width).flex_shrink_0())
            .h_full()
            .bg(theme.surface)
            .overflow_hidden()
            .flex()
            .flex_col()
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(metrics.space_lg())
                    .pt(metrics.space_lg())
                    .pb(metrics.space_sm())
                    .child(Heading::title(crate::tr!(Archived))),
            )
            .child(
                div()
                    .w_full()
                    .flex_shrink_0()
                    .px(metrics.space_lg())
                    .pb(metrics.space_md())
                    .text_size(metrics.text_small())
                    .text_color(theme.muted_foreground)
                    .child(
                        "These chats stay archived when new messages are received. To change this experience, go to Settings > Chats on your phone.",
                    ),
            )
            .child(Divider::new())
            .child(
                div()
                    .relative()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .w_full()
                    .child(
                        div()
                            .id("archived-scroll")
                            .size_full()
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .px(metrics.space_sm())
                            .py(metrics.space_xs())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .when(is_empty, |el| {
                                el.child(
                                    div().py(metrics.space_xxl()).flex().justify_center().child(
                                        Text::new(crate::tr!(NoArchivedChats))
                                            .scale(TextScale::Body)
                                            .relevancy(Relevancy::Muted),
                                    ),
                                )
                            })
                            .children(rows),
                    )
                    .child(CustomScrollbar::vertical(
                        "archived-scrollbar",
                        self.scroll.clone(),
                    )),
            )
            .when_some(menu_overlay, |el, ov| el.child(ov))
            .into_any_element()
    }
}

/// Clean empty right pane shown when no archived chat is currently selected.
pub fn render_archived_detail(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id(SharedString::from("archived-detail-pane"))
        .flex_1()
        .h_full()
        .bg(theme.surface)
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_md())
        .p(metrics.space_xxl())
        .child(
            svg()
                .path(IconName::NavArchived.path())
                .size(metrics.avatar_call())
                .text_color(theme.muted_foreground.opacity(0.35)),
        )
        .child(
            Text::new(crate::tr!(SelectChatPrompt))
                .scale(TextScale::Body)
                .relevancy(Relevancy::Muted),
        )
}
