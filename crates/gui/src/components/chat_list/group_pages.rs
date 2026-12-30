//! Creation flow sub-pages matching the reference design:
//! `Add group members`, `New group` details (+ `Disappearing messages` modal),
//! `Group permissions`, `New contact`, `New community` intro & form (+ photo menu).

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Point, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _, svg,
};
use oxidezap_core::Chat;

use crate::stores::{
    self, ChatListSubPage, DisappearingOption, GroupPermissionField, GroupPermissions,
};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{
    Avatar, Button, CustomScrollbar, Divider, Heading, IconButton, IconName, Relevancy, Switch,
    Text, TextInput, TextInputState, TextScale,
};

fn header_bar(
    id: impl Into<SharedString>,
    back_icon: IconName,
    title: impl Into<SharedString>,
    on_back: impl Fn(&mut Window, &mut App) + 'static,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    div()
        .id(id.into())
        .w_full()
        .px(metrics.space_md())
        .py(metrics.space_md())
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            IconButton::new("grp-back", back_icon)
                .circular()
                .on_click(on_back),
        )
        .child(Heading::subtitle(title))
        .into_any_element()
}

fn photo_menu_overlay(
    anchor: Point<Pixels>,
    seq: u64,
    on_close: Rc<dyn Fn(&mut Window, &mut App)>,
    window: &Window,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_size = Pixels::from(f32::from(metrics.icon_small()).round());
    let menu_w = f32::from(metrics.gallery_filter_menu_width());
    let pad = f32::from(metrics.space_md());
    let vw = f32::from(window.viewport_size().width);
    let vh = f32::from(window.viewport_size().height);
    let slide_px = f32::from(metrics.motion_page_offset());
    let ax = (f32::from(anchor.x) - menu_w * 0.5).clamp(pad, (vw - menu_w - pad).max(pad));
    let ay = f32::from(anchor.y).clamp(
        pad,
        (vh - f32::from(metrics.nav_item_height()) * 4.0).max(pad),
    );

    let row = |id: &'static str,
               icon: IconName,
               label: &'static str,
               on_close: Rc<dyn Fn(&mut Window, &mut App)>| {
        let hover_bg = theme.list_hover;
        div()
            .id(id)
            .w_full()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(theme.radius_sm)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, w, cx| on_close(w, cx))
            .flex()
            .items_center()
            .gap(metrics.space_md())
            .child(
                svg()
                    .path(icon.path())
                    .size(icon_size)
                    .flex_shrink_0()
                    .text_color(theme.foreground),
            )
            .child(
                div()
                    .text_size(metrics.text_secondary())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.foreground)
                    .child(label),
            )
    };

    let c1 = on_close.clone();
    let c2 = on_close.clone();
    let c3 = on_close.clone();

    let anchored_menu = anchored()
        .position(point(Pixels::from(ax), Pixels::from(ay)))
        .snap_to_window_with_margin(metrics.space_md())
        .child(
            div()
                .id("icon-menu-panel")
                .w(Pixels::from(menu_w))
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
                .child(row("im-take", IconName::Camera, crate::tr!(TakePhoto), c1))
                .child(row(
                    "im-upload",
                    IconName::Folder,
                    crate::tr!(UploadPhoto),
                    c2,
                ))
                .child(row(
                    "im-emoji",
                    IconName::Sticker,
                    crate::tr!(EmojiAndSticker),
                    c3,
                ))
                .with_animation(
                    SharedString::from(format!("im-open-{seq}")),
                    Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
                    move |el, delta| {
                        let dy = (1.0 - delta) * -slide_px;
                        el.relative().top(Pixels::from(dy)).opacity(delta)
                    },
                ),
        );

    let viewport = window.viewport_size();
    div()
        .child(
            deferred(
                anchored()
                    .position(point(Pixels::ZERO, Pixels::ZERO))
                    .child(
                        div()
                            .id("icon-menu-backdrop")
                            .w(viewport.width)
                            .h(viewport.height)
                            .on_mouse_down(MouseButton::Left, move |_, w, cx| on_close(w, cx)),
                    ),
            )
            .with_priority(20),
        )
        .child(deferred(anchored_menu).with_priority(22))
        .into_any_element()
}

pub fn render_group_members_subpage(
    search_input: Entity<TextInputState>,
    selected_chips: Vec<(String, String)>,
    contacts: Vec<(Arc<Chat>, String, Option<String>, bool)>,
    scroll_handle: ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let has_selection = !selected_chips.is_empty();

    let mut list = div()
        .id("ngm-scroll")
        .size_full()
        .overflow_y_scroll()
        .track_scroll(&scroll_handle)
        .p(metrics.space_sm())
        .flex()
        .flex_col()
        .gap(metrics.space_xxs());

    let mut current_letter: Option<char> = None;
    for (chat, name, sub, checked) in contacts {
        let letter = name
            .chars()
            .find(|c| c.is_alphabetic())
            .map(|c| c.to_ascii_uppercase())
            .unwrap_or('#');
        if current_letter != Some(letter) {
            current_letter = Some(letter);
            list = list.child(
                div()
                    .px(metrics.space_md())
                    .pt(metrics.space_md())
                    .pb(metrics.space_xs())
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(letter.to_string()),
            );
        }
        let jid = chat.jid.clone();
        let photo = crate::hooks::resolve_avatar_image(chat.avatar_cache_key.as_deref(), cx);
        let avatar = if photo.is_some() {
            Avatar::user_placeholder().photo(photo)
        } else {
            Avatar::from_name(&name)
        };
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_active;

        list = list.child(
            div()
                .id(SharedString::from(format!("ngm-peer-{jid}")))
                .w_full()
                .flex_shrink_0()
                .px(metrics.space_md())
                .py(metrics.space_sm())
                .rounded(theme.radius_md)
                .when(checked, |el| el.bg(active_bg))
                .cursor_pointer()
                .hover(move |s| s.bg(hover_bg))
                .on_click(move |_, _, cx| {
                    stores::chats(cx).update(cx, |c, cx| c.toggle_group_member(jid.clone(), cx));
                })
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(avatar)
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
                                .child(name),
                        )
                        .when_some(sub, |el, s| {
                            el.child(
                                div()
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics.text_small())
                                    .text_color(theme.muted_foreground)
                                    .child(s),
                            )
                        }),
                )
                .when(checked, |el| {
                    el.child(
                        svg()
                            .path(IconName::Check.path())
                            .size(icon_sm)
                            .text_color(theme.primary),
                    )
                }),
        );
    }

    div()
        .id("subpage-group-members")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "ngm-hdr",
            IconName::X,
            crate::tr!(AddGroupMembers),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .when(!selected_chips.is_empty(), |el| {
            el.child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .pb(metrics.space_sm())
                    .flex()
                    .flex_wrap()
                    .gap(metrics.space_xs())
                    .children(selected_chips.into_iter().map(|(jid, name)| {
                        div()
                            .id(SharedString::from(format!("ngm-chip-{jid}")))
                            .pl(metrics.space_xs())
                            .pr(metrics.space_sm())
                            .py(metrics.space_xxs())
                            .rounded_full()
                            .bg(theme.inset)
                            .border_1()
                            .border_color(theme.border_subtle)
                            .cursor_pointer()
                            .hover(|s| s.border_color(theme.border_hover))
                            .on_click(move |_, _, cx| {
                                stores::chats(cx)
                                    .update(cx, |c, cx| c.remove_group_member(&jid, cx));
                            })
                            .flex()
                            .items_center()
                            .gap(metrics.space_xs())
                            .child(
                                div()
                                    .text_size(metrics.text_small())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .child(name),
                            )
                            .child(
                                svg()
                                    .path(IconName::X.path())
                                    .size(Pixels::from(f32::from(metrics.icon_micro()).round()))
                                    .text_color(theme.muted_foreground),
                            )
                    })),
            )
        })
        .child(
            div()
                .w_full()
                .px(metrics.space_lg())
                .pb(metrics.space_sm())
                .child(
                    TextInput::new("ngm-search", search_input)
                        .kind(crate::widgets::InputKind::Search)
                        .underline(),
                ),
        )
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(list)
                .child(CustomScrollbar::vertical("ngm-scrollbar", scroll_handle)),
        )
        .child(
            div().w_full().p(metrics.space_lg()).child(
                Button::new("ngm-next", crate::tr!(Next))
                    .primary()
                    .full_width()
                    .disabled(!has_selection)
                    .on_click(|_, cx| {
                        stores::chats(cx).update(cx, |c, cx| {
                            c.push_sub_page(ChatListSubPage::NewGroupDetails, cx);
                        });
                    }),
            ),
        )
}

#[allow(clippy::too_many_arguments)]
pub fn render_group_details_subpage(
    subject_input: Entity<TextInputState>,
    disappearing: DisappearingOption,
    disappearing_modal_open: bool,
    icon_menu_anchor: Option<(Point<Pixels>, u64)>,
    on_open_icon_menu: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    on_close_icon_menu: Rc<dyn Fn(&mut Window, &mut App)>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let hover_bg = theme.list_hover;

    let settings_row = |id: &'static str,
                        title: &'static str,
                        subtitle: Option<&'static str>,
                        on_click: Rc<dyn Fn(&mut Window, &mut App)>| {
        div()
            .id(id)
            .w_full()
            .px(metrics.space_lg())
            .py(metrics.space_md())
            .rounded(theme.radius_md)
            .cursor_pointer()
            .hover(move |s| s.bg(hover_bg))
            .on_click(move |_, w, cx| on_click(w, cx))
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xxs())
                    .child(
                        Text::new(title)
                            .scale(TextScale::Body)
                            .semibold()
                            .relevancy(Relevancy::Primary),
                    )
                    .when_some(subtitle, |el, sub| {
                        el.child(
                            Text::new(sub)
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        )
                    }),
            )
            .child(
                svg()
                    .path(IconName::ChevronRight.path())
                    .size(icon_sm)
                    .text_color(theme.muted_foreground),
            )
    };

    let disappearing_modal = disappearing_modal_open.then(|| {
        deferred(
            div()
                .id("disappearing-backdrop")
                .absolute()
                .inset_0()
                .size_full()
                .bg(theme.scrim)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics.space_xl())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    stores::chats(cx).update(cx, |c, cx| c.set_disappearing_modal_open(false, cx));
                })
                .child(
                    div()
                        .id("disappearing-panel")
                        .w(metrics.call_card_width())
                        .max_w_full()
                        .max_h_full()
                        .overflow_y_scroll()
                        .p(metrics.space_xl())
                        .rounded(metrics.radius_xl())
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .child(Heading::subtitle(crate::tr!(DisappearingMessages)))
                        .child(
                            Text::new(crate::tr!(DisappearingSubtitle))
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        )
                        .child(div().flex().flex_col().gap(metrics.space_xs()).children(
                            DisappearingOption::ALL.into_iter().map(|opt| {
                                let active = opt == disappearing;
                                div()
                                    .id(SharedString::from(format!("disp-{opt:?}")))
                                    .py(metrics.space_sm())
                                    .px(metrics.space_xs())
                                    .rounded(theme.radius_sm)
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_click(move |_, _, cx| {
                                        stores::chats(cx).update(cx, |c, cx| {
                                            c.set_group_disappearing(opt, cx);
                                        });
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .child(
                                        div()
                                            .size(metrics.checkbox_size())
                                            .rounded_full()
                                            .border_2()
                                            .border_color(if active {
                                                theme.primary
                                            } else {
                                                theme.muted_foreground
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(active, |el| {
                                                el.child(
                                                    div()
                                                        .size(metrics.radio_dot())
                                                        .rounded_full()
                                                        .bg(theme.primary),
                                                )
                                            }),
                                    )
                                    .child(
                                        Text::new(opt.label())
                                            .scale(TextScale::Body)
                                            .relevancy(Relevancy::Primary),
                                    )
                            }),
                        ))
                        .child(
                            div()
                                .pt(metrics.space_sm())
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(metrics.space_sm())
                                .child(
                                    Button::new("disp-cancel", crate::tr!(Cancel))
                                        .ghost()
                                        .on_click(|_, cx| {
                                            stores::chats(cx).update(cx, |c, cx| {
                                                c.set_disappearing_modal_open(false, cx);
                                            });
                                        }),
                                )
                                .child(Button::new("disp-ok", crate::tr!(Ok)).primary().on_click(
                                    |_, cx| {
                                        stores::chats(cx).update(cx, |c, cx| {
                                            c.set_disappearing_modal_open(false, cx);
                                        });
                                    },
                                )),
                        ),
                ),
        )
        .with_priority(24)
    });

    let icon_overlay = icon_menu_anchor
        .map(|(anchor, seq)| photo_menu_overlay(anchor, seq, on_close_icon_menu, window, cx));

    div()
        .id("subpage-group-details")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "ngd-hdr",
            IconName::ArrowLeft,
            crate::tr!(NewGroup),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_lg())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_xl())
                .child(
                    div()
                        .id("ngd-icon-btn")
                        .size(metrics.avatar_call() + metrics.space_xxl())
                        .rounded_full()
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .cursor_pointer()
                        .hover(|s| s.border_color(theme.border_hover))
                        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                            cx.stop_propagation();
                            on_open_icon_menu(ev.position, w, cx);
                        })
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_xxs())
                        .child(
                            svg()
                                .path(IconName::Image.path())
                                .size(metrics.icon_media())
                                .text_color(theme.foreground),
                        )
                        .child(
                            Text::new(crate::tr!(AddGroupIcon))
                                .scale(TextScale::Micro)
                                .relevancy(Relevancy::Secondary)
                                .centered(),
                        ),
                )
                .child(
                    TextInput::new("ngd-subject", subject_input)
                        .underline()
                        .trailing_icon(IconName::Smile),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(settings_row(
                            "ngd-disappearing",
                            crate::tr!(DisappearingMessages),
                            Some(disappearing.label()),
                            Rc::new(|_, cx| {
                                stores::chats(cx).update(cx, |c, cx| {
                                    c.set_disappearing_modal_open(true, cx);
                                });
                            }),
                        ))
                        .child(settings_row(
                            "ngd-permissions",
                            crate::tr!(GroupPermissions),
                            None,
                            Rc::new(|_, cx| {
                                stores::chats(cx).update(cx, |c, cx| {
                                    c.push_sub_page(ChatListSubPage::NewGroupPermissions, cx);
                                });
                            }),
                        )),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .id("ngd-confirm")
                        .size(metrics.media_control())
                        .rounded_full()
                        .bg(theme.primary)
                        .cursor_pointer()
                        .hover(|s| s.opacity(0.9))
                        .on_click(|_, _, cx| {
                            stores::chats(cx).update(cx, |c, cx| {
                                c.clear_group_draft(cx);
                                c.reset_sub_pages(cx);
                            });
                        })
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::Check.path())
                                .size(metrics.icon_media())
                                .text_color(theme.primary_foreground),
                        ),
                ),
        )
        .when_some(disappearing_modal, |el, modal| el.child(modal))
        .when_some(icon_overlay, |el, menu| el.child(menu))
}

pub fn render_group_permissions_subpage(
    perms: GroupPermissions,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.space_xl()).round());

    let perm_row = |id: &'static str,
                    icon: IconName,
                    title: &'static str,
                    desc: Option<&'static str>,
                    checked: bool,
                    field: GroupPermissionField| {
        div()
            .w_full()
            .py(metrics.space_md())
            .flex()
            .items_start()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_start()
                    .gap(metrics.space_md())
                    .child(
                        svg()
                            .path(icon.path())
                            .size(icon_sm)
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .gap(metrics.space_xxs())
                            .child(
                                Text::new(title)
                                    .scale(TextScale::Body)
                                    .semibold()
                                    .relevancy(Relevancy::Primary),
                            )
                            .when_some(desc, |el, d| {
                                el.child(
                                    Text::new(d)
                                        .scale(TextScale::Meta)
                                        .relevancy(Relevancy::Muted),
                                )
                            }),
                    ),
            )
            .child(Switch::new(id, checked).on_toggle(move |_, _, cx| {
                stores::chats(cx).update(cx, |c, cx| c.toggle_group_permission(field, cx));
            }))
    };

    div()
        .id("subpage-group-permissions")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "ngp-hdr",
            IconName::ArrowLeft,
            crate::tr!(GroupPermissions),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .px(metrics.space_lg())
                .py(metrics.space_sm())
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .child(
                    Text::new(crate::tr!(MembersCan))
                        .scale(TextScale::Meta)
                        .semibold()
                        .relevancy(Relevancy::Muted),
                )
                .child(perm_row(
                    "perm-edit",
                    IconName::Edit,
                    crate::tr!(EditGroupSettings),
                    Some(crate::tr!(EditGroupSettingsDesc)),
                    perms.edit_settings,
                    GroupPermissionField::EditSettings,
                ))
                .child(perm_row(
                    "perm-send",
                    IconName::MessageSquare,
                    crate::tr!(SendNewMessages),
                    None,
                    perms.send_messages,
                    GroupPermissionField::SendMessages,
                ))
                .child(perm_row(
                    "perm-add",
                    IconName::UserPlus,
                    crate::tr!(AddOtherMembers),
                    None,
                    perms.add_members,
                    GroupPermissionField::AddMembers,
                ))
                .child(perm_row(
                    "perm-link",
                    IconName::Link,
                    crate::tr!(InviteViaLink),
                    None,
                    perms.invite_link,
                    GroupPermissionField::InviteLink,
                ))
                .child(div().py(metrics.space_sm()).child(Divider::new()))
                .child(
                    Text::new(crate::tr!(AdminsCan))
                        .scale(TextScale::Meta)
                        .semibold()
                        .relevancy(Relevancy::Muted),
                )
                .child(perm_row(
                    "perm-approve",
                    IconName::UserCheck,
                    crate::tr!(ApproveNewMembers),
                    Some(crate::tr!(ApproveNewMembersDesc)),
                    perms.approve_new_members,
                    GroupPermissionField::ApproveNewMembers,
                )),
        )
}

pub fn render_new_contact_subpage(
    first_input: Entity<TextInputState>,
    last_input: Entity<TextInputState>,
    phone_input: Entity<TextInputState>,
    username_input: Entity<TextInputState>,
    show_phone: bool,
    show_username: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());

    let pill_toggle = |id: &'static str,
                       icon: IconName,
                       label: &'static str,
                       on_click: Rc<dyn Fn(&mut Window, &mut App)>| {
        div()
            .id(id)
            .w_full()
            .py(metrics.space_md())
            .px(metrics.space_lg())
            .rounded_full()
            .border_1()
            .border_color(theme.border_subtle)
            .cursor_pointer()
            .hover(|s| s.bg(theme.list_hover))
            .on_click(move |_, w, cx| on_click(w, cx))
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_sm())
            .child(
                svg()
                    .path(icon.path())
                    .size(icon_sm)
                    .text_color(theme.primary),
            )
            .child(
                Text::new(label)
                    .scale(TextScale::Body)
                    .semibold()
                    .relevancy(Relevancy::Accent),
            )
    };

    div()
        .id("subpage-new-contact")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "nco-hdr",
            IconName::ArrowLeft,
            crate::tr!(NewContact),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_lg())
                .child(
                    TextInput::new("nco-first", first_input)
                        .underline()
                        .leading_icon(IconName::User),
                )
                .child(TextInput::new("nco-last", last_input).underline())
                .when(show_phone, |el| {
                    el.child(
                        TextInput::new("nco-phone", phone_input)
                            .underline()
                            .leading_icon(IconName::Phone),
                    )
                })
                .when(show_username, |el| {
                    el.child(
                        TextInput::new("nco-user", username_input)
                            .underline()
                            .leading_icon(IconName::AtSign),
                    )
                })
                .child(pill_toggle(
                    "nco-toggle-phone",
                    IconName::Phone,
                    crate::tr!(AddPhoneNumber),
                    Rc::new(|_, cx| {
                        stores::chats(cx).update(cx, |c, cx| c.toggle_contact_phone(cx));
                    }),
                ))
                .child(pill_toggle(
                    "nco-toggle-username",
                    IconName::AtSign,
                    crate::tr!(AddUsername),
                    Rc::new(|_, cx| {
                        stores::chats(cx).update(cx, |c, cx| c.toggle_contact_username(cx));
                    }),
                )),
        )
}

pub fn render_community_intro_subpage(cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    div()
        .id("subpage-community-intro")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "nci-hdr",
            IconName::ArrowLeft,
            crate::tr!(NewCommunity),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_xxl())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics.space_lg())
                .child(
                    div()
                        .size(metrics.avatar_call() + metrics.space_xxl())
                        .rounded(metrics.radius_xl())
                        .bg(theme.primary_soft)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            svg()
                                .path(IconName::NavCommunities.path())
                                .size(metrics.icon_media_large())
                                .text_color(theme.primary),
                        ),
                )
                .child(Heading::title(crate::tr!(CreateNewCommunity)).centered())
                .child(
                    Text::new(crate::tr!(CreateCommunityDesc))
                        .scale(TextScale::Body)
                        .relevancy(Relevancy::Muted)
                        .centered(),
                )
                .child(
                    Text::new(crate::tr!(SeeExampleCommunities))
                        .scale(TextScale::Body)
                        .semibold()
                        .relevancy(Relevancy::Accent)
                        .centered(),
                ),
        )
        .child(
            div().p(metrics.space_xl()).child(
                Button::new("nci-start", crate::tr!(GetStarted))
                    .primary()
                    .full_width()
                    .on_click(|_, cx| {
                        stores::chats(cx).update(cx, |c, cx| {
                            c.push_sub_page(ChatListSubPage::NewCommunityForm, cx);
                        });
                    }),
            ),
        )
}

pub fn render_community_form_subpage(
    name_input: Entity<TextInputState>,
    desc_input: Entity<TextInputState>,
    icon_menu_anchor: Option<(Point<Pixels>, u64)>,
    on_open_icon_menu: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    on_close_icon_menu: Rc<dyn Fn(&mut Window, &mut App)>,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let create_name = name_input.clone();
    let create_desc = desc_input.clone();
    let icon_overlay = icon_menu_anchor
        .map(|(anchor, seq)| photo_menu_overlay(anchor, seq, on_close_icon_menu, window, cx));

    div()
        .id("subpage-community-form")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "ncf-hdr",
            IconName::ArrowLeft,
            crate::tr!(NewCommunity),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .flex_1()
                .p(metrics.space_lg())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_lg())
                .child(
                    div()
                        .w_full()
                        .p(metrics.space_md())
                        .rounded(theme.radius_lg)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .child(
                            svg()
                                .path(IconName::Lightbulb.path())
                                .size(metrics.icon_media())
                                .flex_shrink_0()
                                .text_color(theme.muted_foreground),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_secondary())
                                .text_color(theme.foreground)
                                .child(format!(
                                    "{} {}",
                                    crate::tr!(CommunityExamplesTip),
                                    crate::tr!(LearnMore)
                                )),
                        ),
                )
                .child(
                    div()
                        .relative()
                        .id("ncf-icon-btn")
                        .size(metrics.avatar_call() + metrics.space_xxl())
                        .rounded(metrics.radius_xl())
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .cursor_pointer()
                        .hover(|s| s.border_color(theme.border_hover))
                        .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                            cx.stop_propagation();
                            on_open_icon_menu(ev.position, w, cx);
                        })
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_xxs())
                        .child(
                            svg()
                                .path(IconName::Image.path())
                                .size(metrics.icon_media())
                                .text_color(theme.foreground),
                        )
                        .child(
                            Text::new(crate::tr!(AddCommunityIcon))
                                .scale(TextScale::Micro)
                                .relevancy(Relevancy::Secondary)
                                .centered(),
                        )
                        .child(
                            div()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .bg(theme.primary)
                                .border_1()
                                .border_color(theme.surface)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::Refresh.path())
                                        .size(metrics.icon_small())
                                        .text_color(theme.primary_foreground),
                                ),
                        ),
                )
                .child(
                    TextInput::new("ncf-name", name_input)
                        .underline()
                        .trailing_icon(IconName::Smile),
                )
                .child(
                    div()
                        .w_full()
                        .p(metrics.space_md())
                        .rounded(theme.radius_md)
                        .bg(theme.inset)
                        .border_1()
                        .border_color(theme.border_subtle)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(
                            Text::new(crate::tr!(CommunityDescription))
                                .scale(TextScale::Micro)
                                .relevancy(Relevancy::Muted),
                        )
                        .child(TextInput::new("ncf-desc", desc_input).underline()),
                )
                .child(div().flex_1())
                .child(
                    Button::new("ncf-create", crate::tr!(Create))
                        .primary()
                        .full_width()
                        .on_click(move |_, cx| {
                            let name = create_name.read(cx).value().to_string();
                            let desc = create_desc.read(cx).value().trim().to_string();
                            let desc_opt = (!desc.is_empty()).then_some(desc);
                            crate::hooks::create_community(name, desc_opt, cx);
                        }),
                ),
        )
        .when_some(icon_overlay, |el, menu| el.child(menu))
}

fn password_is_valid(pw: &str) -> bool {
    let len = pw.chars().count();
    (6..=128).contains(&len) && pw.chars().all(|c| c.is_ascii_graphic())
}

#[allow(clippy::too_many_arguments)]
pub fn render_app_lock_subpage(
    app_lock_enabled: bool,
    set_password_modal_open: bool,
    pw_input: Entity<TextInputState>,
    confirm_input: Entity<TextInputState>,
    scroll_handle: ScrollHandle,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;

    let pw_val = pw_input.read(cx).value().to_string();
    let confirm_val = confirm_input.read(cx).value().to_string();
    let pw_ok = password_is_valid(&pw_val);
    let matches = pw_val == confirm_val;
    let can_submit = pw_ok && matches;

    let validation_msg: Option<&'static str> = if pw_val.is_empty() && confirm_val.is_empty() {
        None
    } else if !pw_ok {
        Some(crate::tr!(PasswordInvalidLength))
    } else if !confirm_val.is_empty() && !matches {
        Some(crate::tr!(PasswordsDoNotMatch))
    } else {
        None
    };

    let pw_clear_cancel = pw_input.clone();
    let confirm_clear_cancel = confirm_input.clone();
    let pw_clear_ok = pw_input.clone();
    let confirm_clear_ok = confirm_input.clone();

    let modal = set_password_modal_open.then(|| {
        deferred(
            div()
                .id("app-lock-pw-backdrop")
                .absolute()
                .inset_0()
                .size_full()
                .bg(theme.scrim)
                .occlude()
                .flex()
                .items_center()
                .justify_center()
                .p(metrics.space_xl())
                .on_mouse_down(MouseButton::Left, |_, _, cx| {
                    stores::chats(cx).update(cx, |c, cx| c.set_password_modal_open(false, cx));
                })
                .child(
                    div()
                        .id("app-lock-pw-panel")
                        .w(metrics.call_card_width_wide())
                        .max_w_full()
                        .max_h_full()
                        .overflow_y_scroll()
                        .p(metrics.space_xl())
                        .rounded(metrics.radius_xl())
                        .bg(theme.elevated)
                        .border_1()
                        .border_color(theme.border)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_lg())
                        .child(Heading::subtitle(crate::tr!(SetPassword)))
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(metrics.space_md())
                                .child(TextInput::new("al-pw-1", pw_input).underline().masked())
                                .child(
                                    TextInput::new("al-pw-2", confirm_input)
                                        .underline()
                                        .masked(),
                                ),
                        )
                        .child(
                            Text::new(
                                validation_msg.unwrap_or_else(|| crate::tr!(PasswordRuleHint)),
                            )
                            .scale(TextScale::Meta)
                            .relevancy(if validation_msg.is_some() {
                                Relevancy::Danger
                            } else {
                                Relevancy::Muted
                            }),
                        )
                        .child(
                            div()
                                .pt(metrics.space_xs())
                                .flex()
                                .items_center()
                                .justify_end()
                                .gap(metrics.space_sm())
                                .child(
                                    Button::new("al-pw-cancel", crate::tr!(Cancel))
                                        .ghost()
                                        .on_click(move |_, cx| {
                                            pw_clear_cancel.update(cx, |i, cx| i.clear(cx));
                                            confirm_clear_cancel.update(cx, |i, cx| i.clear(cx));
                                            stores::chats(cx).update(cx, |c, cx| {
                                                c.set_password_modal_open(false, cx);
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("al-pw-ok", crate::tr!(Ok))
                                        .primary()
                                        .disabled(!can_submit)
                                        .on_click(move |_, cx| {
                                            let pw = pw_clear_ok.read(cx).value().to_string();
                                            let confirm =
                                                confirm_clear_ok.read(cx).value().to_string();
                                            if password_is_valid(&pw) && pw == confirm {
                                                stores::ui(cx).update(cx, |u, cx| {
                                                    u.enable_app_lock(pw, cx);
                                                });
                                                pw_clear_ok.update(cx, |i, cx| i.clear(cx));
                                                confirm_clear_ok.update(cx, |i, cx| i.clear(cx));
                                                stores::chats(cx).update(cx, |c, cx| {
                                                    c.set_password_modal_open(false, cx);
                                                });
                                            }
                                        }),
                                ),
                        ),
                ),
        )
        .with_priority(24)
    });

    div()
        .id("subpage-app-lock")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(header_bar(
            "al-hdr",
            IconName::ArrowLeft,
            crate::tr!(AppLock),
            |_, cx| {
                stores::chats(cx).update(cx, |c, cx| {
                    c.set_password_modal_open(false, cx);
                    c.pop_sub_page(cx);
                });
            },
            cx,
        ))
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .w_full()
                .child(
                    div()
                        .id("al-scroll")
                        .size_full()
                        .overflow_y_scroll()
                        .track_scroll(&scroll_handle)
                        .px(metrics.space_xl())
                        .py(metrics.space_lg())
                        .flex()
                        .flex_col()
                        .gap(metrics.space_lg())
                        .child(
                            div()
                                .w_full()
                                .py(metrics.space_lg())
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    div()
                                        .relative()
                                        .flex()
                                        .items_center()
                                        .child(
                                            div()
                                                .size(metrics.avatar_call())
                                                .rounded_full()
                                                .bg(theme.primary_soft)
                                                .border_2()
                                                .border_color(theme.primary)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    svg()
                                                        .path(IconName::NavChats.path())
                                                        .size(metrics.icon_media_large())
                                                        .text_color(theme.primary),
                                                ),
                                        )
                                        .child(
                                            div()
                                                .ml(-metrics.space_lg())
                                                .mt(metrics.space_lg())
                                                .size(metrics.avatar_row())
                                                .rounded(theme.radius_md)
                                                .bg(theme.primary)
                                                .border_2()
                                                .border_color(theme.surface)
                                                .flex()
                                                .items_center()
                                                .justify_center()
                                                .child(
                                                    svg()
                                                        .path(IconName::Lock.path())
                                                        .size(metrics.icon_media())
                                                        .text_color(theme.primary_foreground),
                                                ),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_col()
                                .gap(metrics.space_sm())
                                .child(Heading::title(crate::tr!(LockWithPassword)))
                                .child(
                                    Text::new(crate::tr!(AppLockIntro))
                                        .scale(TextScale::Body)
                                        .relevancy(Relevancy::Muted),
                                )
                                .child(
                                    Text::new(crate::tr!(LearnMore))
                                        .scale(TextScale::Body)
                                        .semibold()
                                        .relevancy(Relevancy::Accent),
                                ),
                        )
                        .child(Divider::new())
                        .child(
                            div()
                                .w_full()
                                .py(metrics.space_sm())
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap(metrics.space_md())
                                .child(
                                    Text::new(crate::tr!(EnableAppLock))
                                        .scale(TextScale::Body)
                                        .semibold()
                                        .relevancy(Relevancy::Primary),
                                )
                                .child(
                                    Switch::new("al-enable-switch", app_lock_enabled).on_toggle(
                                        |next, _, cx| {
                                            if next {
                                                stores::chats(cx).update(cx, |c, cx| {
                                                    c.set_password_modal_open(true, cx);
                                                });
                                            } else {
                                                stores::ui(cx).update(cx, |u, cx| {
                                                    u.disable_app_lock(cx);
                                                });
                                            }
                                        },
                                    ),
                                ),
                        )
                        .child(Divider::new())
                        .child(
                            Text::new(crate::tr!(AppLockMenuNote))
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        )
                        .child(
                            Text::new(crate::tr!(AppLockNotifNote))
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted),
                        ),
                )
                .child(CustomScrollbar::vertical("al-scrollbar", scroll_handle)),
        )
        .when_some(modal, |el, m| el.child(m))
}
