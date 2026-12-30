//! Cursor-anchored right-click context menu for chat rows with smooth
//! expand/slide animations and hover-triggered `Mute notifications` & `Change list` submenus.
//!
//! Uses [`gpui::anchored`] so `ev.position` (window coordinates) is never double-offset
//! by parent `.relative()` containers such as the navigation rail or chat list column.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, anchored, deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{Chat, ChatLabel};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{Divider, IconName};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextSubmenu {
    Mute,
    ChangeList,
}

#[derive(Debug, Clone)]
pub struct ContextMenuState {
    pub jid: String,
    pub anchor: Point<Pixels>,
    pub seq: u64,
    pub submenu: Option<ContextSubmenu>,
    pub submenu_seq: u64,
}

pub struct ContextCallbacks {
    pub on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_submenu: Rc<dyn Fn(ContextSubmenu, &mut Window, &mut App)>,
    pub on_hover_submenu: Rc<dyn Fn(Option<ContextSubmenu>, &mut Window, &mut App)>,
    pub on_archive: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_mute: Rc<dyn Fn(Option<u64>, &mut Window, &mut App)>,
    pub on_pin: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_unread: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_favorite: Rc<dyn Fn(bool, &mut Window, &mut App)>,
    pub on_toggle_label: Rc<dyn Fn(String, bool, &mut Window, &mut App)>,
    pub on_new_list: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_clear: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_delete_or_exit: Rc<dyn Fn(bool, &mut Window, &mut App)>,
}

#[allow(clippy::too_many_arguments)]
fn menu_row(
    id: impl Into<SharedString>,
    icon: Option<IconName>,
    label: impl Into<SharedString>,
    has_submenu: bool,
    active: bool,
    danger: bool,
    cx: &App,
    on_hover_enter: Option<Rc<dyn Fn(&mut Window, &mut App)>>,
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
    let active_bg = theme.list_active;

    div()
        .id(id.into())
        .w_full()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(theme.radius_sm)
        .when(active, |el| el.bg(active_bg))
        .cursor_pointer()
        .hover(move |s| s.bg(hover_bg))
        .when_some(on_hover_enter, |el, cb| {
            el.on_hover(move |hovered, window, cx| {
                if *hovered {
                    cb(window, cx);
                }
            })
        })
        .on_click(move |_, window, cx| on_click(window, cx))
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_md())
        .child(
            div()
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
                ),
        )
        .when(has_submenu, |el| {
            el.child(
                svg()
                    .path(IconName::ChevronRight.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(theme.muted_foreground),
            )
        })
        .into_any_element()
}

pub fn render_context_menu(
    chat: Arc<Chat>,
    state: &ContextMenuState,
    labels: &[ChatLabel],
    cb: ContextCallbacks,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let now = oxidezap_core::time::now_utc();
    let is_archived = chat.archived;
    let is_muted = crate::utils::mute_active(chat.muted_until, now);
    let is_pinned = chat.pinned_at.is_some();
    let is_unread = chat.unread_count > 0 || chat.manually_unread;
    let is_fav = chat.is_favorite;
    let is_group = chat.is_group;
    let chat_labels = chat.label_ids.clone();
    let submenu = state.submenu;
    let menu_seq = state.seq;
    let sub_seq = state.submenu_seq;

    let viewport = window.viewport_size();
    let vw = f32::from(viewport.width);
    let vh = f32::from(viewport.height);
    let menu_min_w = metrics.gallery_col_date();
    let menu_w_px = f32::from(menu_min_w + metrics.space_lg());
    let sub_w_px = f32::from(menu_min_w);
    let est_h_px = f32::from(metrics.nav_item_height()) * 9.5;
    let pad = f32::from(metrics.space_md());
    let gap = f32::from(metrics.space_xxs());
    let slide_px = f32::from(metrics.motion_page_offset());

    let anchor_x = f32::from(state.anchor.x).clamp(pad, (vw - menu_w_px - pad).max(pad));
    let anchor_y = f32::from(state.anchor.y).clamp(pad, (vh - est_h_px - pad).max(pad));
    let open_sub_right = anchor_x + menu_w_px + gap + sub_w_px + pad <= vw;
    let sub_x = if open_sub_right {
        anchor_x + menu_w_px + gap
    } else {
        (anchor_x - sub_w_px - gap).max(pad)
    };
    let sub_y_offset = match submenu {
        Some(ContextSubmenu::Mute) => f32::from(metrics.nav_item_height()),
        Some(ContextSubmenu::ChangeList) => f32::from(metrics.nav_item_height()) * 5.0,
        None => 0.0,
    };
    let sub_y = (anchor_y + sub_y_offset).clamp(
        pad,
        (vh - f32::from(metrics.nav_item_height()) * 4.5).max(pad),
    );

    let on_close_backdrop = cb.on_close.clone();
    let on_archive = cb.on_archive.clone();
    let on_sub_mute = cb.on_toggle_submenu.clone();
    let on_pin = cb.on_pin.clone();
    let on_unread = cb.on_unread.clone();
    let on_fav = cb.on_favorite.clone();
    let on_sub_list = cb.on_toggle_submenu.clone();
    let on_clear = cb.on_clear.clone();
    let on_delete = cb.on_delete_or_exit.clone();

    let hover_close: Rc<dyn Fn(&mut Window, &mut App)> = {
        let h = cb.on_hover_submenu.clone();
        Rc::new(move |w, cx| h(None, w, cx))
    };
    let hover_mute: Rc<dyn Fn(&mut Window, &mut App)> = {
        let h = cb.on_hover_submenu.clone();
        Rc::new(move |w, cx| h(Some(ContextSubmenu::Mute), w, cx))
    };
    let hover_list: Rc<dyn Fn(&mut Window, &mut App)> = {
        let h = cb.on_hover_submenu.clone();
        Rc::new(move |w, cx| h(Some(ContextSubmenu::ChangeList), w, cx))
    };

    let main_menu = anchored()
        .position(point(Pixels::from(anchor_x), Pixels::from(anchor_y)))
        .snap_to_window_with_margin(metrics.space_md())
        .child(
            div()
                .id("chat-context-menu-panel")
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
                // Name the target: on touch the menu opens after a hold,
                // and the list may have re-sorted under the finger.
                .child(
                    div()
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .text_size(metrics.text_secondary())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .whitespace_nowrap()
                        .overflow_hidden()
                        .text_ellipsis()
                        .child(chat.name.clone()),
                )
                .child(Divider::new())
                .child(menu_row(
                    "ctx-archive",
                    Some(IconName::NavArchived),
                    if is_archived {
                        crate::tr!(UnarchiveChat)
                    } else {
                        crate::tr!(ArchiveChat)
                    },
                    false,
                    false,
                    false,
                    cx,
                    Some(hover_close.clone()),
                    move |w, cx| on_archive(!is_archived, w, cx),
                ))
                .child(menu_row(
                    "ctx-mute",
                    Some(IconName::BellOff),
                    crate::tr!(MuteNotifications),
                    true,
                    submenu == Some(ContextSubmenu::Mute),
                    false,
                    cx,
                    Some(hover_mute),
                    move |w, cx| on_sub_mute(ContextSubmenu::Mute, w, cx),
                ))
                .child(menu_row(
                    "ctx-pin",
                    Some(IconName::Pin),
                    if is_pinned {
                        crate::tr!(UnpinChat)
                    } else {
                        crate::tr!(PinChat)
                    },
                    false,
                    false,
                    false,
                    cx,
                    Some(hover_close.clone()),
                    move |w, cx| on_pin(!is_pinned, w, cx),
                ))
                .child(menu_row(
                    "ctx-unread",
                    Some(IconName::MailUnread),
                    if is_unread {
                        crate::tr!(MarkAsRead)
                    } else {
                        crate::tr!(MarkAsUnread)
                    },
                    false,
                    false,
                    false,
                    cx,
                    Some(hover_close.clone()),
                    move |w, cx| on_unread(!is_unread, w, cx),
                ))
                .child(menu_row(
                    "ctx-fav",
                    Some(IconName::Heart),
                    if is_fav {
                        crate::tr!(RemoveFromFavourites)
                    } else {
                        crate::tr!(AddToFavourites)
                    },
                    false,
                    false,
                    false,
                    cx,
                    Some(hover_close.clone()),
                    move |w, cx| on_fav(is_fav, w, cx),
                ))
                .child(menu_row(
                    "ctx-change-list",
                    Some(IconName::ListPlus),
                    crate::tr!(ChangeList),
                    true,
                    submenu == Some(ContextSubmenu::ChangeList),
                    false,
                    cx,
                    Some(hover_list),
                    move |w, cx| on_sub_list(ContextSubmenu::ChangeList, w, cx),
                ))
                .child(div().py(metrics.space_xxs()).child(Divider::new()))
                .child(menu_row(
                    "ctx-clear",
                    Some(IconName::MinusCircle),
                    crate::tr!(ClearChat),
                    false,
                    false,
                    false,
                    cx,
                    Some(hover_close.clone()),
                    move |w, cx| on_clear(w, cx),
                ))
                .child(menu_row(
                    "ctx-delete-exit",
                    Some(IconName::LogOut),
                    if is_group {
                        crate::tr!(ExitGroup)
                    } else {
                        crate::tr!(DeleteChat)
                    },
                    false,
                    false,
                    true,
                    cx,
                    Some(hover_close),
                    move |w, cx| on_delete(is_group, w, cx),
                ))
                .with_animation(
                    SharedString::from(format!("ctx-open-{menu_seq}")),
                    Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                    move |el, delta| {
                        let dy = (1.0 - delta) * -slide_px;
                        el.relative().top(Pixels::from(dy)).opacity(delta)
                    },
                ),
        );

    let sub_panel = submenu.map(|kind| {
        let content = match kind {
            ContextSubmenu::Mute => {
                let m8 = cb.on_mute.clone();
                let m1w = cb.on_mute.clone();
                let malways = cb.on_mute.clone();
                let munmute = cb.on_mute.clone();
                div()
                    .id("ctx-submenu-mute")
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
                    .when(is_muted, |el| {
                        el.child(menu_row(
                            "ctx-mute-off",
                            None,
                            crate::tr!(UnmuteNotifications),
                            false,
                            false,
                            false,
                            cx,
                            None,
                            move |w, cx| munmute(Some(0), w, cx),
                        ))
                    })
                    .child(menu_row(
                        "ctx-mute-8h",
                        None,
                        crate::tr!(Mute8Hours),
                        false,
                        false,
                        false,
                        cx,
                        None,
                        move |w, cx| m8(Some(28_800), w, cx),
                    ))
                    .child(menu_row(
                        "ctx-mute-1w",
                        None,
                        crate::tr!(Mute1Week),
                        false,
                        false,
                        false,
                        cx,
                        None,
                        move |w, cx| m1w(Some(604_800), w, cx),
                    ))
                    .child(menu_row(
                        "ctx-mute-always",
                        None,
                        crate::tr!(MuteAlways),
                        false,
                        false,
                        false,
                        cx,
                        None,
                        move |w, cx| malways(None, w, cx),
                    ))
                    .into_any_element()
            }
            ContextSubmenu::ChangeList => {
                let on_new_list = cb.on_new_list.clone();
                let mut panel = div()
                    .id("ctx-submenu-list")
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
                    .gap(metrics.space_xxs());

                for label in labels
                    .iter()
                    .filter(|l| crate::stores::chats::is_custom_user_label(l))
                {
                    let lid = label.id.clone();
                    let is_member = chat_labels.iter().any(|id| id == &lid);
                    let toggle = cb.on_toggle_label.clone();
                    panel = panel.child(menu_row(
                        SharedString::from(format!("ctx-lbl-{lid}")),
                        is_member.then_some(IconName::Check),
                        label.name.clone(),
                        false,
                        false,
                        false,
                        cx,
                        None,
                        move |w, cx| toggle(lid.clone(), !is_member, w, cx),
                    ));
                }
                if !labels.is_empty() {
                    panel = panel.child(div().py(metrics.space_xxs()).child(Divider::new()));
                }
                panel
                    .child(menu_row(
                        "ctx-new-list",
                        Some(IconName::Plus),
                        crate::tr!(NewList),
                        false,
                        false,
                        false,
                        cx,
                        None,
                        move |w, cx| on_new_list(w, cx),
                    ))
                    .into_any_element()
            }
        };

        let dir_sign = if open_sub_right { -1.0 } else { 1.0 };
        anchored()
            .position(point(Pixels::from(sub_x), Pixels::from(sub_y)))
            .snap_to_window_with_margin(metrics.space_md())
            .child(div().child(content).with_animation(
                SharedString::from(format!("ctx-sub-{sub_seq}")),
                Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                move |el, delta| {
                    let dx = (1.0 - delta) * slide_px * dir_sign;
                    el.relative().left(Pixels::from(dx)).opacity(delta)
                },
            ))
    });

    div()
        .child(
            deferred(
                anchored()
                    .position(point(Pixels::ZERO, Pixels::ZERO))
                    .child(
                        div()
                            .id("chat-context-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .on_mouse_down(MouseButton::Left, move |_, w, cx| {
                                on_close_backdrop(w, cx);
                            }),
                    ),
            )
            .with_priority(20),
        )
        .child(deferred(main_menu).with_priority(22))
        .when_some(sub_panel, |el, panel| {
            el.child(deferred(panel).with_priority(23))
        })
}
