//! Chats column header: title-only text, swapped `New chat (+)` & `More (⋮)` buttons,
//! pill search input (focus ring on outer pill border), responsive filter chips, and
//! window-anchored smooth dropdown menus that open at the exact cursor coordinate.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, anchored, deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::ChatLabel;

use crate::stores::ChatListFilter;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{Divider, Heading, IconButton, IconName, Text, TextScale};

pub struct HeaderCallbacks {
    pub on_toggle_header_menu: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_new_chat: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_new_group: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_starred: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_chats: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_exit_select: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_app_lock: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_lock_now: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_logout: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_search: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_select_filter: Rc<dyn Fn(ChatListFilter, &mut Window, &mut App)>,
    pub on_toggle_filter_menu: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_new_list: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_close_menus: Rc<dyn Fn(&mut Window, &mut App)>,
}

fn filter_chip(
    id: impl Into<SharedString>,
    label: impl Into<SharedString>,
    active: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let bg = if active {
        theme.primary_soft
    } else {
        theme.surface.opacity(0.0)
    };
    let border = if active {
        theme.primary
    } else {
        theme.border_subtle
    };
    let fg = if active {
        theme.primary
    } else {
        theme.secondary_foreground
    };
    let hover_bg = theme.list_hover;

    div()
        .id(id.into())
        .h(metrics.filter_chip_height())
        .px(metrics.space_md())
        .rounded_full()
        .bg(bg)
        .border_1()
        .border_color(border)
        .flex()
        .items_center()
        .justify_center()
        .flex_shrink_0()
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .on_click(move |_, w, cx| on_click(w, cx))
        .text_size(metrics.text_small())
        .font_weight(if active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(fg)
        .whitespace_nowrap()
        .child(label.into())
        .into_any_element()
}

fn popover_row(
    id: impl Into<SharedString>,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    danger: bool,
    cx: &App,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let hover_bg = theme.list_hover;

    div()
        .id(id.into())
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
        .when_some(icon, |el, ic| {
            el.child(
                svg()
                    .path(ic.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(fg),
            )
        })
        .child(
            div()
                .text_size(metrics.text_secondary())
                .font_weight(FontWeight::MEDIUM)
                .text_color(fg)
                .whitespace_nowrap()
                .child(label.into()),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
pub fn render_header(
    active_filter: &ChatListFilter,
    labels: &[ChatLabel],
    unread_chats_count: u32,
    multi_select: bool,
    selected_count: usize,
    collapse_favourites: bool,
    show_groups_chip: bool,
    show_communities_chip: bool,
    app_lock_enabled: bool,
    header_menu_anchor: Option<(Point<Pixels>, u64)>,
    filter_menu_anchor: Option<(Point<Pixels>, u64)>,
    cb: HeaderCallbacks,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());
    let viewport = window.viewport_size();
    let vw = f32::from(viewport.width);
    let menu_min_w = metrics.gallery_col_date();
    let est_menu_w = f32::from(menu_min_w + metrics.space_xl());
    let pad = f32::from(metrics.space_md());
    let slide_px = f32::from(metrics.motion_page_offset());

    let overflow_label: Option<String> = match active_filter {
        ChatListFilter::Favourites if collapse_favourites => {
            Some(crate::tr!(FilterFavourites).to_string())
        }
        ChatListFilter::Groups if !show_groups_chip => Some(crate::tr!(FilterGroups).to_string()),
        ChatListFilter::Communities if !show_communities_chip => {
            Some(crate::tr!(Communities).to_string())
        }
        ChatListFilter::CustomList(id) => {
            labels.iter().find(|l| &l.id == id).map(|l| l.name.clone())
        }
        _ => None,
    };

    let on_menu = cb.on_toggle_header_menu.clone();
    let on_new_chat = cb.on_new_chat.clone();
    let on_exit_select = cb.on_exit_select.clone();
    let on_search = cb.on_open_search.clone();
    let on_all = cb.on_select_filter.clone();
    let on_unread = cb.on_select_filter.clone();
    let on_fav = cb.on_select_filter.clone();
    let on_groups_chip = cb.on_select_filter.clone();
    let on_comm_chip = cb.on_select_filter.clone();
    let on_filter_btn = cb.on_toggle_filter_menu.clone();

    let header_popover = header_menu_anchor.map(|(anchor, seq)| {
        let on_ng = cb.on_new_group.clone();
        let on_st = cb.on_starred.clone();
        let on_sel = cb.on_select_chats.clone();
        let on_al = cb.on_app_lock.clone();
        let on_lock = cb.on_lock_now.clone();
        let on_lo = cb.on_logout.clone();
        let close_for_settings = cb.on_close_menus.clone();
        let on_close = cb.on_close_menus.clone();

        let ax = (f32::from(anchor.x) - est_menu_w + f32::from(metrics.space_xl()))
            .clamp(pad, (vw - est_menu_w - pad).max(pad));
        let ay = f32::from(anchor.y).max(pad);

        let panel = anchored()
            .position(point(Pixels::from(ax), Pixels::from(ay)))
            .snap_to_window_with_margin(metrics.space_md())
            .child(
                div()
                    .id("chat-header-menu-panel")
                    .min_w(menu_min_w)
                    .p(metrics.space_xs())
                    .rounded(theme.radius_lg)
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .child(popover_row(
                        "hm-new-group",
                        Some(IconName::Users),
                        crate::tr!(NewGroup),
                        false,
                        cx,
                        move |w, cx| on_ng(w, cx),
                    ))
                    .child(popover_row(
                        "hm-starred",
                        Some(IconName::Star),
                        crate::tr!(StarredMessages),
                        false,
                        cx,
                        move |w, cx| on_st(w, cx),
                    ))
                    .child(popover_row(
                        "hm-select",
                        Some(IconName::CheckSquare),
                        crate::tr!(SelectChats),
                        false,
                        cx,
                        move |w, cx| on_sel(w, cx),
                    ))
                    .child(div().py(metrics.space_xxs()).child(Divider::new()))
                    .when(app_lock_enabled, |el| {
                        el.child(popover_row(
                            "hm-lock-now",
                            Some(IconName::Lock),
                            crate::tr!(LockApp),
                            false,
                            cx,
                            move |w, cx| on_lock(w, cx),
                        ))
                    })
                    .child(popover_row(
                        "hm-settings",
                        Some(IconName::NavSettings),
                        crate::tr!(Settings),
                        false,
                        cx,
                        move |window, cx| {
                            close_for_settings(window, cx);
                            window.blur(cx);
                            crate::stores::nav(cx).update(cx, |nav, cx| {
                                nav.open_page(crate::stores::NavPage::Settings, cx)
                            });
                        },
                    ))
                    .child(popover_row(
                        "hm-app-lock",
                        Some(IconName::Shield),
                        crate::tr!(AppLock),
                        false,
                        cx,
                        move |w, cx| on_al(w, cx),
                    ))
                    .child(popover_row(
                        "hm-logout",
                        Some(IconName::LogOut),
                        crate::tr!(LogOut),
                        true,
                        cx,
                        move |w, cx| on_lo(w, cx),
                    ))
                    .with_animation(
                        SharedString::from(format!("hm-open-{seq}")),
                        Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                        move |el, delta| {
                            let dy = (1.0 - delta) * -slide_px;
                            el.relative().top(Pixels::from(dy)).opacity(delta)
                        },
                    ),
            );

        div()
            .child(
                deferred(
                    anchored()
                        .position(point(Pixels::ZERO, Pixels::ZERO))
                        .child(
                            div()
                                .id("chat-header-menu-backdrop")
                                .w(viewport.width)
                                .h(viewport.height)
                                .on_mouse_down(MouseButton::Left, move |_, w, cx| on_close(w, cx)),
                        ),
                )
                .with_priority(20),
            )
            .child(deferred(panel).with_priority(22))
    });

    let filter_popover = filter_menu_anchor.map(|(anchor, seq)| {
        let on_fav_menu = cb.on_select_filter.clone();
        let on_grp = cb.on_select_filter.clone();
        let on_com = cb.on_select_filter.clone();
        let on_nl = cb.on_new_list.clone();
        let on_close = cb.on_close_menus.clone();

        let mut panel = div()
            .id("chat-filter-menu-panel")
            .min_w(menu_min_w)
            .p(metrics.space_xs())
            .rounded(theme.radius_lg)
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.border)
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .when(collapse_favourites, |el| {
                el.child(popover_row(
                    "fm-favourites",
                    Some(IconName::Heart),
                    crate::tr!(FilterFavourites),
                    false,
                    cx,
                    move |w, cx| on_fav_menu(ChatListFilter::Favourites, w, cx),
                ))
            })
            .when(!show_groups_chip, |el| {
                el.child(popover_row(
                    "fm-groups",
                    None,
                    crate::tr!(FilterGroups),
                    false,
                    cx,
                    move |w, cx| on_grp(ChatListFilter::Groups, w, cx),
                ))
            })
            .when(!show_communities_chip, |el| {
                el.child(popover_row(
                    "fm-communities",
                    None,
                    crate::tr!(Communities),
                    false,
                    cx,
                    move |w, cx| on_com(ChatListFilter::Communities, w, cx),
                ))
            });

        for label in labels
            .iter()
            .filter(|l| crate::stores::chats::is_custom_user_label(l))
        {
            let lid = label.id.clone();
            let select = cb.on_select_filter.clone();
            panel = panel.child(popover_row(
                SharedString::from(format!("fm-lbl-{lid}")),
                None,
                label.name.clone(),
                false,
                cx,
                move |w, cx| select(ChatListFilter::CustomList(lid.clone()), w, cx),
            ));
        }

        panel = panel
            .child(div().py(metrics.space_xxs()).child(Divider::new()))
            .child(popover_row(
                "fm-new-list",
                Some(IconName::Plus),
                crate::tr!(NewList),
                false,
                cx,
                move |w, cx| on_nl(w, cx),
            ));

        let anchored_panel = anchored()
            .position(anchor)
            .snap_to_window_with_margin(metrics.space_md())
            .child(panel.with_animation(
                SharedString::from(format!("fm-open-{seq}")),
                Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                move |el, delta| {
                    let dy = (1.0 - delta) * -slide_px;
                    el.relative().top(Pixels::from(dy)).opacity(delta)
                },
            ));

        div()
            .child(
                deferred(
                    anchored()
                        .position(point(Pixels::ZERO, Pixels::ZERO))
                        .child(
                            div()
                                .id("chat-filter-menu-backdrop")
                                .w(viewport.width)
                                .h(viewport.height)
                                .on_mouse_down(MouseButton::Left, move |_, w, cx| on_close(w, cx)),
                        ),
                )
                .with_priority(20),
            )
            .child(deferred(anchored_panel).with_priority(22))
    });

    div()
        .w_full()
        .px(metrics.space_lg())
        .pt(metrics.space_lg())
        .pb(metrics.space_md())
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        // Row 1: Select chats bar OR Chats title + [+ Start new chat] then [⋮ More]
        .child(if multi_select {
            div()
                .w_full()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    IconButton::new("select-exit", IconName::X)
                        .circular()
                        .on_click(move |w, cx| on_exit_select(w, cx)),
                )
                .child(
                    Text::new(if selected_count > 0 {
                        format!("{selected_count} selected")
                    } else {
                        crate::tr!(SelectChats).to_string()
                    })
                    .scale(TextScale::Subtitle)
                    .semibold(),
                )
                .into_any_element()
        } else {
            div()
                .w_full()
                .flex()
                .items_center()
                .justify_between()
                .child(Heading::title(crate::tr!(Chats)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        // Swapped: Start new chat (+) FIRST, More (⋮) SECOND
                        .child(
                            div()
                                .id("chat-header-new")
                                .size(metrics.avatar_header())
                                .rounded_full()
                                .bg(theme.primary)
                                .cursor_pointer()
                                .hover(|s| s.opacity(0.9))
                                .on_click(move |_, w, cx| on_new_chat(w, cx))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::MessagePlus.path())
                                        .size(Pixels::from(f32::from(metrics.space_xl()).round()))
                                        .flex_shrink_0()
                                        .text_color(theme.primary_foreground),
                                ),
                        )
                        .child(
                            div()
                                .id("chat-header-more")
                                .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                    cx.stop_propagation();
                                    on_menu(ev.position, w, cx);
                                })
                                .child(
                                    IconButton::new("chat-header-more-btn", IconName::MoreVertical)
                                        .circular()
                                        .active(header_menu_anchor.is_some()),
                                ),
                        ),
                )
                .into_any_element()
        })
        // Row 2: Pill search trigger button — opens Search sub-page so Main never holds stale focus.
        .child(
            div()
                .id("chat-search-trigger")
                .w_full()
                .h(metrics.search_field_height())
                .px(metrics.space_lg())
                .rounded_full()
                .bg(theme.inset)
                .border_1()
                .border_color(theme.border_subtle)
                .cursor_text()
                .hover(|s| s.border_color(theme.border_hover))
                .on_mouse_down(MouseButton::Left, move |_, w, cx| on_search(w, cx))
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    svg()
                        .path(IconName::Search.path())
                        .size(icon_size)
                        .flex_shrink_0()
                        .text_color(theme.muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .overflow_hidden()
                        .text_ellipsis()
                        .whitespace_nowrap()
                        .text_size(metrics.text_body())
                        .text_color(theme.muted_foreground)
                        .child(crate::tr!(SearchOrStartNewChat)),
                ),
        )
        // Row 3: Responsive filter chips + cursor-anchored overflow ▾ dropdown
        .child(
            div()
                .w_full()
                .pt(metrics.space_xxs())
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .child(filter_chip(
                    "chip-all",
                    crate::tr!(FilterAll),
                    *active_filter == ChatListFilter::All,
                    cx,
                    move |w, cx| on_all(ChatListFilter::All, w, cx),
                ))
                .when_some(overflow_label, |el, label| {
                    el.child(filter_chip(
                        "chip-overflow-active",
                        label,
                        true,
                        cx,
                        |_, _| {},
                    ))
                })
                .when(
                    !matches!(active_filter, ChatListFilter::CustomList(_))
                        && !(collapse_favourites && *active_filter == ChatListFilter::Favourites),
                    |el| {
                        let unread_label = if unread_chats_count > 0 {
                            format!("{} {unread_chats_count}", crate::tr!(FilterUnread))
                        } else {
                            crate::tr!(FilterUnread).to_string()
                        };
                        el.child(filter_chip(
                            "chip-unread",
                            unread_label,
                            *active_filter == ChatListFilter::Unread,
                            cx,
                            move |w, cx| on_unread(ChatListFilter::Unread, w, cx),
                        ))
                        .when(!collapse_favourites, |row| {
                            row.child(filter_chip(
                                "chip-favourites",
                                crate::tr!(FilterFavourites),
                                *active_filter == ChatListFilter::Favourites,
                                cx,
                                move |w, cx| on_fav(ChatListFilter::Favourites, w, cx),
                            ))
                        })
                        .when(show_groups_chip, |row| {
                            row.child(filter_chip(
                                "chip-groups",
                                crate::tr!(FilterGroups),
                                *active_filter == ChatListFilter::Groups,
                                cx,
                                move |w, cx| on_groups_chip(ChatListFilter::Groups, w, cx),
                            ))
                        })
                        .when(show_communities_chip, |row| {
                            row.child(filter_chip(
                                "chip-communities",
                                crate::tr!(Communities),
                                *active_filter == ChatListFilter::Communities,
                                cx,
                                move |w, cx| on_comm_chip(ChatListFilter::Communities, w, cx),
                            ))
                        })
                    },
                )
                .child(
                    div()
                        .id("chip-more-dropdown")
                        .size(metrics.filter_chip_height())
                        .flex_shrink_0()
                        .rounded_full()
                        .border_1()
                        .border_color(if filter_menu_anchor.is_some() {
                            theme.primary
                        } else {
                            theme.border_subtle
                        })
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                            cx.stop_propagation();
                            on_filter_btn(ev.position, w, cx);
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::ChevronDown.path())
                                .size(icon_size)
                                .text_color(theme.muted_foreground),
                        ),
                ),
        )
        .when_some(header_popover, |el, pop| el.child(pop))
        .when_some(filter_popover, |el, pop| el.child(pop))
}
