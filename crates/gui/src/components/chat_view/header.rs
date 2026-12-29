//! Conversation header (avatar, name, live group roster summary, video/search/more)
//! plus the collapsible in-chat search strip and active pinned-message banner.

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, Entity, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, Point, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, anchored, deferred, div, point, prelude::FluentBuilder as _, svg,
};
use oxidezap_core::{ChannelRole, Chat, PinnedMessage};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{Avatar, Divider, IconButton, IconName, Text, TextInputState, TextScale};

pub struct ChatHeaderCallbacks {
    pub on_back: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_info: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_channel_settings: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_open_channel_link: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_follow_channel: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_channel_mute: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_channel_more: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_toggle_channel_status: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_toggle_chat_more: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_toggle_community_switcher: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_toggle_search: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_cycle_pin: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_toggle_pin_menu: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)>,
    pub on_close_pin_menu: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_unpin_active: Rc<dyn Fn(&mut Window, &mut App)>,
    pub on_go_to_pin: Rc<dyn Fn(String, &mut Window, &mut App)>,
}

#[allow(clippy::too_many_arguments)]
pub fn render_chat_header(
    chat: &Chat,
    is_self: bool,
    show_back: bool,
    display_name: String,
    subtitle: Option<String>,
    search_open: bool,
    _search_input: Entity<TextInputState>,
    active_pin_index: usize,
    pin_menu_anchor: Option<(Point<Pixels>, u64)>,
    cb: ChatHeaderCallbacks,
    window: &Window,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.space_xl()).round());
    let slide_px = f32::from(metrics.motion_page_offset());

    let avatar_key = chat.avatar_cache_key.clone().or_else(|| {
        crate::stores::chats(cx)
            .read(cx)
            .avatar_key_for_sender(&chat.jid)
    });
    let photo = crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);
    let mut avatar = Avatar::user_placeholder().small().photo(photo);
    if chat.is_group && avatar_key.is_none() {
        avatar = avatar.group();
    } else if avatar_key.is_none() {
        avatar = Avatar::from_name(&display_name).small();
    }

    let is_channel = chat.jid.ends_with("@newsletter");
    let is_subgroup = matches!(
        chat.group_hierarchy,
        Some(oxidezap_core::GroupHierarchy::Subgroup { .. })
    );
    let is_announcement = matches!(
        chat.group_hierarchy,
        Some(oxidezap_core::GroupHierarchy::Subgroup {
            kind: oxidezap_core::SubgroupKind::Announcement,
            ..
        })
    );
    let is_channel_admin = is_channel
        && chat
            .channel_info
            .as_ref()
            .is_some_and(|c| matches!(c.role, ChannelRole::Owner | ChannelRole::Admin));
    let is_channel_verified = is_channel && chat.channel_info.as_ref().is_some_and(|c| c.verified);
    let is_channel_following =
        is_channel_admin || (is_channel && chat.channel_info.as_ref().is_some_and(|c| c.following));
    let is_channel_muted =
        is_channel && crate::utils::mute_active(chat.muted_until, oxidezap_core::time::now_utc());
    let on_follow_channel = cb.on_follow_channel.clone();
    let on_toggle_channel_mute = cb.on_toggle_channel_mute.clone();
    let on_open_channel_link = cb.on_open_channel_link.clone();
    let on_toggle_channel_more = cb.on_toggle_channel_more.clone();
    let on_toggle_channel_status = cb.on_toggle_channel_status.clone();
    let on_toggle_chat_more = cb.on_toggle_chat_more.clone();
    let on_toggle_community_switcher = cb.on_toggle_community_switcher.clone();
    let on_back = cb.on_back.clone();
    let on_open_info = cb.on_open_info.clone();
    let on_toggle_search = cb.on_toggle_search.clone();

    let pins = &chat.pinned_messages;
    let pin_count = pins.len();
    let active_pin: Option<&PinnedMessage> = if pin_count > 0 {
        pins.get(active_pin_index % pin_count)
    } else {
        None
    };

    let pin_popover = pin_menu_anchor.zip(active_pin).map(|((anchor, seq), pin)| {
        let on_close = cb.on_close_pin_menu.clone();
        let on_unpin = cb.on_unpin_active.clone();
        let on_goto = cb.on_go_to_pin.clone();
        let target_id = pin.message_id.clone();
        let menu_min_w = metrics.gallery_col_date();
        let hover_bg = theme.list_hover;
        let viewport = window.viewport_size();

        let panel = anchored()
            .position(anchor)
            .snap_to_window_with_margin(metrics.space_md())
            .child(
                div()
                    .id("chat-pin-menu-panel")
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
                    .child(
                        div()
                            .id("pin-menu-unpin")
                            .w_full()
                            .px(metrics.space_md())
                            .py(metrics.space_sm())
                            .rounded(theme.radius_sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, w, cx| on_unpin(w, cx))
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(
                                svg()
                                    .path(IconName::Pin.path())
                                    .size(icon_sm)
                                    .text_color(theme.foreground),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_secondary())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.foreground)
                                    .whitespace_nowrap()
                                    .child(crate::tr!(Unpin)),
                            ),
                    )
                    .child(
                        div()
                            .id("pin-menu-goto")
                            .w_full()
                            .px(metrics.space_md())
                            .py(metrics.space_sm())
                            .rounded(theme.radius_sm)
                            .cursor_pointer()
                            .hover(move |s| s.bg(hover_bg))
                            .on_click(move |_, w, cx| on_goto(target_id.clone(), w, cx))
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .child(
                                svg()
                                    .path(IconName::Forward.path())
                                    .size(icon_sm)
                                    .text_color(theme.foreground),
                            )
                            .child(
                                div()
                                    .text_size(metrics.text_secondary())
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.foreground)
                                    .whitespace_nowrap()
                                    .child(crate::tr!(GoToMessage)),
                            ),
                    )
                    .with_animation(
                        SharedString::from(format!("pin-menu-{seq}")),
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
                                .id("chat-pin-menu-backdrop")
                                .w(viewport.width)
                                .h(viewport.height)
                                .on_mouse_down(MouseButton::Left, move |_, w, cx| on_close(w, cx)),
                        ),
                )
                .with_priority(20),
            )
            .child(deferred(panel).with_priority(22))
    });

    let pin_banner = active_pin.map(|pin| {
        let on_cycle = cb.on_cycle_pin.clone();
        let on_menu = cb.on_toggle_pin_menu.clone();
        let sender = (!is_self)
            .then(|| {
                pin.sender_name
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty() && !s.contains("@lid"))
                    .map(str::to_string)
            })
            .flatten();
        let preview = if pin.preview.trim().is_empty() {
            "Message".to_string()
        } else {
            pin.preview.clone()
        };

        div()
            .id("chat-pinned-banner")
            .w_full()
            .px(metrics.space_lg())
            .py(metrics.space_sm())
            .bg(theme.elevated)
            .border_b_1()
            .border_color(theme.border_subtle)
            .cursor_pointer()
            .on_click(move |_, w, cx| on_cycle(w, cx))
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(div().flex().flex_col().gap(metrics.space_xxs()).children(
                        (0..pin_count.min(3)).map(|i| {
                            let is_cur = i == (active_pin_index % pin_count);
                            div()
                                .w(metrics.bar_thin())
                                .h(metrics.space_sm())
                                .rounded_full()
                                .bg(if is_cur {
                                    theme.foreground
                                } else {
                                    theme.muted_foreground.opacity(0.4)
                                })
                        }),
                    ))
                    .child(
                        svg()
                            .path(IconName::Pin.path())
                            .size(icon_md)
                            .flex_shrink_0()
                            .text_color(theme.muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .flex()
                            .items_center()
                            .gap(metrics.space_xs())
                            .overflow_hidden()
                            .when_some(sender, |el, s| {
                                el.child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(metrics.text_secondary())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme.foreground)
                                        .child(format!("{s}:")),
                                )
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .overflow_hidden()
                                    .text_ellipsis()
                                    .whitespace_nowrap()
                                    .text_size(metrics.text_secondary())
                                    .text_color(theme.muted_foreground)
                                    .child(preview),
                            ),
                    ),
            )
            .child(
                div()
                    .id("chat-pin-banner-menu")
                    .size(metrics.icon_button())
                    .flex_shrink_0()
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                        cx.stop_propagation();
                        on_menu(ev.position, w, cx);
                    })
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::ChevronDown.path())
                            .size(icon_sm)
                            .text_color(theme.muted_foreground),
                    ),
            )
    });

    div()
        .w_full()
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .h(metrics.header_height())
                .px(metrics.space_lg())
                .bg(theme.surface)
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_md())
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .when(show_back, |el| {
                            el.child(
                                IconButton::new("chat-hdr-back", IconName::ArrowLeft)
                                    .circular()
                                    .on_click(move |w, cx| on_back(w, cx)),
                            )
                        })
                        .child(
                            div()
                                .id("chat-hdr-info-trigger")
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .cursor_pointer()
                                .rounded(theme.radius_md)
                                .hover(|s| s.bg(theme.list_hover.opacity(0.6)))
                                .on_click(move |_, w, cx| on_open_info(w, cx))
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
                                                .flex()
                                                .items_center()
                                                .gap(metrics.space_xs())
                                                .min_w(Pixels::ZERO)
                                                .child(
                                                    div()
                                                        .overflow_hidden()
                                                        .text_ellipsis()
                                                        .whitespace_nowrap()
                                                        .text_size(metrics.text_strong())
                                                        .font_weight(FontWeight::SEMIBOLD)
                                                        .text_color(theme.foreground)
                                                        .child(display_name),
                                                )
                                                .when(
                                                    is_channel_verified
                                                        || crate::stores::chats::is_meta_ai_jid(
                                                            &chat.jid,
                                                        ),
                                                    |el| {
                                                        el.child(
                                                            svg()
                                                                .path(
                                                                    IconName::VerifiedBadge.path(),
                                                                )
                                                                .size(icon_sm)
                                                                .flex_shrink_0()
                                                                .text_color(theme.ring),
                                                        )
                                                    },
                                                ),
                                        )
                                        .when_some(subtitle, |el, sub| {
                                            el.child(
                                                div()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .whitespace_nowrap()
                                                    .text_size(metrics.text_small())
                                                    .text_color(theme.muted_foreground)
                                                    .child(sub),
                                            )
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .when(is_subgroup, |el| {
                            let on_comm = on_toggle_community_switcher.clone();
                            el.child(
                                div()
                                    .id("chat-hdr-comm-switcher")
                                    .h(metrics.icon_button())
                                    .px(metrics.space_sm())
                                    .rounded_full()
                                    .bg(theme.primary_soft)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.85))
                                    .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                        cx.stop_propagation();
                                        on_comm(ev.position, w, cx);
                                    })
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_xxs())
                                    .child(
                                        svg()
                                            .path(IconName::NavCommunities.path())
                                            .size(icon_sm)
                                            .text_color(theme.primary),
                                    )
                                    .child(
                                        svg()
                                            .path(IconName::ChevronDown.path())
                                            .size(icon_sm)
                                            .text_color(theme.muted_foreground),
                                    ),
                            )
                        })
                        .when(
                            !is_self
                                && !is_channel
                                && !is_announcement
                                && !crate::stores::chats::is_bot_jid(&chat.jid),
                            |el| {
                                el.child(
                                    div()
                                        .id("chat-hdr-video")
                                        .h(metrics.icon_button())
                                        .px(metrics.space_sm())
                                        .rounded_full()
                                        .cursor_pointer()
                                        .hover(|s| s.bg(theme.list_hover))
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xxs())
                                        .child(
                                            svg()
                                                .path(IconName::Video.path())
                                                .size(icon_md)
                                                .text_color(theme.foreground),
                                        )
                                        .child(
                                            svg()
                                                .path(IconName::ChevronDown.path())
                                                .size(icon_sm)
                                                .text_color(theme.muted_foreground),
                                        ),
                                )
                                .child(
                                    div()
                                        .w(metrics.hairline())
                                        .h(metrics.space_xl())
                                        .bg(theme.border_subtle),
                                )
                            },
                        )
                        .when(is_channel && !is_channel_following, |el| {
                            el.child(
                                div()
                                    .id("chat-hdr-channel-follow")
                                    .h(metrics.icon_button())
                                    .px(metrics.space_lg())
                                    .rounded_full()
                                    .bg(theme.primary)
                                    .cursor_pointer()
                                    .hover(|s| s.opacity(0.9))
                                    .on_click(move |_, w, cx| on_follow_channel(w, cx))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .text_size(metrics.text_secondary())
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.primary_foreground)
                                    .child(crate::tr!(FollowLabel)),
                            )
                        })
                        .when(
                            is_channel && is_channel_following && !is_channel_admin,
                            |el| {
                                el.child(
                                    IconButton::new("chat-hdr-channel-mute", IconName::BellOff)
                                        .circular()
                                        .active(is_channel_muted)
                                        .on_click(move |w, cx| on_toggle_channel_mute(w, cx)),
                                )
                            },
                        )
                        .when(is_channel && is_channel_admin, |el| {
                            el.child(
                                div()
                                    .id("chat-hdr-channel-status")
                                    .size(metrics.icon_button())
                                    .rounded_full()
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                        cx.stop_propagation();
                                        on_toggle_channel_status(ev.position, w, cx);
                                    })
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        svg()
                                            .path(IconName::NavStatus.path())
                                            .size(icon_md)
                                            .text_color(theme.foreground),
                                    ),
                            )
                            .child(
                                IconButton::new("chat-hdr-channel-link", IconName::Link)
                                    .circular()
                                    .on_click(move |w, cx| on_open_channel_link(w, cx)),
                            )
                        })
                        .child(
                            IconButton::new("chat-hdr-search", IconName::Search)
                                .circular()
                                .active(search_open)
                                .on_click(move |w, cx| on_toggle_search(w, cx)),
                        )
                        .child(if is_channel {
                            div()
                                .id("chat-hdr-more")
                                .size(metrics.icon_button())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                    cx.stop_propagation();
                                    on_toggle_channel_more(ev.position, w, cx);
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::MoreVertical.path())
                                        .size(icon_md)
                                        .text_color(theme.foreground),
                                )
                                .into_any_element()
                        } else {
                            div()
                                .id("chat-hdr-more")
                                .size(metrics.icon_button())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .on_mouse_down(MouseButton::Left, move |ev, w, cx| {
                                    cx.stop_propagation();
                                    on_toggle_chat_more(ev.position, w, cx);
                                })
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::MoreVertical.path())
                                        .size(icon_md)
                                        .text_color(theme.foreground),
                                )
                                .into_any_element()
                        }),
                ),
        )
        .child(Divider::new())
        .when_some(pin_banner, |el, banner| el.child(banner))
        .when_some(pin_popover, |el, pop| el.child(pop))
        .when(false, |el| el.child(Text::new("").scale(TextScale::Micro)))
}
