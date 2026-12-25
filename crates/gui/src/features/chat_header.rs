//! Conversation `PageHeader` with `AvatarNode`, typing/roster subtitle, plugin slot, and actions.

use std::sync::Arc;

use gpui::{
    App, Entity, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName};
use oxidezap_core::{Availability, Chat, GroupRoster, TypingSummary};

use crate::state::{WhatsAppApp, display_name};
use crate::theme::Metrics;
use crate::ui::{AvatarNode, Presence, ProductIcon, ResponsiveLayout, SurfaceRole, parts};

fn is_callable_user(jid: &str) -> bool {
    jid.parse::<wacore_binary::jid::Jid>()
        .map(|j| j.is_pn() || j.is_lid())
        .unwrap_or(false)
}

fn phone_number_from_jid(jid: &str) -> Option<String> {
    let parsed = jid.parse::<wacore_binary::jid::Jid>().ok()?;
    if parsed.is_pn() && !parsed.user.is_empty() {
        Some(format!("+{}", parsed.user))
    } else {
        None
    }
}

const NAMES_IN_A_GROUP_LINE: usize = 6;

fn members_line(roster: &GroupRoster) -> Option<String> {
    let total = roster.size();
    if total == 0 {
        return None;
    }
    let named: Vec<&str> = roster
        .members
        .iter()
        .filter(|member| member.is_self)
        .map(|_| crate::tr!(You))
        .chain(
            roster
                .members
                .iter()
                .filter_map(|member| member.name.as_deref().filter(|_| !member.is_self)),
        )
        .take(NAMES_IN_A_GROUP_LINE)
        .collect();

    if named.is_empty() {
        return Some(count_of("member", total));
    }
    let line = named.join(", ");
    match total - named.len() {
        0 => Some(line),
        rest => Some(crate::tr!(others, line, count_of("other", rest))),
    }
}

fn count_of(thing: &str, n: usize) -> String {
    if crate::i18n::Language::current() == crate::i18n::Language::Portuguese {
        let noun = match (thing, n == 1) {
            ("member", true) => "membro",
            ("member", false) => "membros",
            ("other", true) => "outro",
            ("other", false) => "outros",
            _ => thing,
        };
        return format!("{n} {noun}");
    }
    if n == 1 {
        format!("{n} {thing}")
    } else {
        format!("{n} {thing}s")
    }
}

fn subtitle(
    chat: &Chat,
    typing: Option<&TypingSummary>,
    availability: Option<&Availability>,
    members: Option<&GroupRoster>,
) -> Option<(String, bool)> {
    if let Some(summary) = typing {
        return Some((
            crate::i18n::Language::current().typing(summary, chat.is_group, true),
            true,
        ));
    }
    if chat.is_group {
        return members.and_then(members_line).map(|line| (line, false));
    }
    match availability {
        Some(Availability::Online) => Some((crate::tr!(Online).to_string(), false)),
        Some(Availability::LastSeen(at)) => Some((
            crate::tr!(last_seen, crate::utils::format_list_time(at)),
            false,
        )),
        Some(Availability::Unknown) | None => None,
    }
}

#[expect(clippy::too_many_arguments, reason = "header state from frame")]
pub fn render_chat_header(
    chat: &Chat,
    typing: Option<&TypingSummary>,
    availability: Option<&Availability>,
    members: Option<&GroupRoster>,
    is_own_number: bool,
    can_send: bool,
    entity: Entity<WhatsAppApp>,
    plugin_actions: Vec<gpui::AnyElement>,
    layout: ResponsiveLayout,
    _media: Option<Arc<dyn crate::session::MediaCache>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let name: SharedString = display_name(&chat.name, is_own_number).into();
    let sub = subtitle(chat, typing, availability, members);
    let presence = if chat.is_group {
        None
    } else {
        match availability {
            Some(Availability::Online) => Some(Presence::Online),
            Some(Availability::LastSeen(_)) => Some(Presence::Away),
            Some(Availability::Unknown) | None => None,
        }
    };

    let avatar_source = chat
        .avatar_cache_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);

    let back_entity = entity.clone();
    let leading = div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .when(layout.show_back_button(), |el| {
            el.child(
                parts::icon_button(
                    "back",
                    Icon::new(IconName::ArrowLeft),
                    crate::tr!(BackToChats),
                    layout.icon_button_size(),
                )
                .rounded_full()
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    back_entity.update(cx, |app, cx| app.navigate_back(cx));
                }),
            )
        })
        .child(
            AvatarNode::new(chat.jid.clone(), &chat.name, metrics.avatar_header())
                .group(chat.is_group)
                .image(avatar_source)
                .presence(presence)
                .on(cx.theme().sidebar),
        );

    let title_col = parts::detail_stack()
        .gap(metrics.space_xxs())
        .child(
            parts::one_line()
                .text_size(if sub.is_none() {
                    metrics.text_title()
                } else {
                    metrics.text_strong()
                })
                .line_height(if sub.is_none() {
                    metrics.line_height_title()
                } else {
                    metrics.line_height_heading()
                })
                .font_weight(if sub.is_none() {
                    gpui::FontWeight::BOLD
                } else {
                    gpui::FontWeight::SEMIBOLD
                })
                .text_color(cx.theme().foreground)
                .child(name),
        )
        .when_some(sub, |el, (text, is_typing)| {
            el.child(
                parts::one_line()
                    .text_size(metrics.text_small())
                    .text_color(if is_typing {
                        cx.theme().primary
                    } else {
                        cx.theme().muted_foreground
                    })
                    .when(is_typing, |el| el.font_weight(gpui::FontWeight::MEDIUM))
                    .child(text),
            )
        });

    div()
        .flex_shrink_0()
        .w_full()
        .h(layout.header_height())
        .px(metrics.space_lg())
        .bg(SurfaceRole::Sidebar.bg(cx))
        .text_color(SurfaceRole::Sidebar.fg(cx))
        .border_b_1()
        .border_color(parts::border_subtle(cx))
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
                .child(leading)
                .child(title_col),
        )
        .child(render_actions(
            chat,
            can_send,
            plugin_actions,
            entity,
            layout,
            metrics,
        ))
}

fn render_actions(
    chat: &Chat,
    can_send: bool,
    plugin_actions: Vec<gpui::AnyElement>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let callable = is_callable_user(&chat.jid) && can_send;
    let call_jid = chat.jid.clone();
    let video_jid = chat.jid.clone();
    let overflow_jid = chat.jid.clone();
    let call_entity = entity.clone();
    let video_entity = entity.clone();
    let overflow_entity = entity.clone();
    let search_entity = entity;

    div()
        .flex()
        .min_w(Pixels::ZERO)
        .items_center()
        .gap(metrics.space_xxs())
        .child(
            div()
                .flex()
                .min_w(Pixels::ZERO)
                .items_center()
                .gap(metrics.space_xxs())
                .overflow_hidden()
                .children(plugin_actions),
        )
        .when(layout.show_call_buttons(), |el| {
            el.child(
                parts::icon_button(
                    "search-in-chat",
                    Icon::new(IconName::Search),
                    crate::tr!(SearchInConversation),
                    layout.icon_button_size(),
                )
                .rounded_full()
                .cursor_pointer()
                .on_click(move |_, window, cx| {
                    search_entity.update(cx, |app, cx| app.toggle_conversation_search(window, cx));
                }),
            )
        })
        .when(callable && layout.show_call_buttons(), |el| {
            el.child(
                parts::icon_button(
                    "voice-call",
                    Icon::new(ProductIcon::Phone),
                    crate::tr!(VoiceCall),
                    layout.icon_button_size(),
                )
                .rounded_full()
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    call_entity.update(cx, |app, cx| app.start_call(call_jid.clone(), false, cx));
                }),
            )
            .child(
                parts::icon_button(
                    "video-call",
                    Icon::new(ProductIcon::Video),
                    crate::tr!(VideoCall),
                    layout.icon_button_size(),
                )
                .rounded_full()
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    video_entity.update(cx, |app, cx| app.start_call(video_jid.clone(), true, cx));
                }),
            )
        })
        .child(render_overflow_menu(
            callable,
            overflow_jid,
            overflow_entity,
            layout,
        ))
}

fn render_overflow_menu(
    callable: bool,
    jid: String,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
) -> impl IntoElement + use<> {
    let search_entity = entity.clone();
    let video_entity = entity.clone();
    let call_entity = entity;

    parts::icon_button(
        "chat-menu",
        Icon::new(IconName::EllipsisVertical),
        crate::tr!(More),
        layout.icon_button_size(),
    )
    .rounded_full()
    .cursor_pointer()
    .dropdown_menu(move |menu, _window, _cx| {
        let search_entity = search_entity.clone();
        let call_entity = call_entity.clone();
        let video_entity = video_entity.clone();
        let video_jid = jid.clone();
        let jid = jid.clone();

        let mut menu = menu.item(
            PopupMenuItem::new(crate::tr!(SearchInConversation))
                .icon(IconName::Search)
                .on_click(move |_, window, cx| {
                    search_entity.update(cx, |app, cx| app.toggle_conversation_search(window, cx));
                }),
        );

        if let Some(phone) = phone_number_from_jid(&jid) {
            let copy_phone = phone.clone();
            menu = menu.item(
                PopupMenuItem::new(phone)
                    .icon(Icon::from(ProductIcon::Phone))
                    .on_click(move |_, _window, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_phone.clone()));
                    }),
            );
        }

        if !callable {
            return menu;
        }
        menu.separator()
            .item(
                PopupMenuItem::new(crate::tr!(VoiceCall))
                    .icon(Icon::from(ProductIcon::Phone))
                    .on_click(move |_, _window, cx| {
                        call_entity.update(cx, |app, cx| app.start_call(jid.clone(), false, cx));
                    }),
            )
            .item(
                PopupMenuItem::new(crate::tr!(VideoCall))
                    .icon(Icon::from(ProductIcon::Video))
                    .on_click(move |_, _window, cx| {
                        video_entity
                            .update(cx, |app, cx| app.start_call(video_jid.clone(), true, cx));
                    }),
            )
    })
}
