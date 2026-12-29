//! Conversation `PageHeader` with `AvatarNode`, typing/roster subtitle, plugin slot, and actions.

use std::sync::Arc;

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName};
use oxidezap_core::{Availability, Chat, GroupRoster, TypingSummary};

use crate::state::{WhatsAppApp, display_name};
use crate::theme::Metrics;
use crate::ui::{
    AvatarNode, IconButton, Presence, ProductIcon, ResponsiveLayout, SurfaceRole, parts,
};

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
    let language = crate::i18n::Language::current();
    if language == crate::i18n::Language::Spanish {
        let noun = match (thing, n == 1) {
            ("member", true) => "miembro",
            ("member", false) => "miembros",
            ("other", true) => "otro",
            ("other", false) => "otros",
            _ => thing,
        };
        return format!("{n} {noun}");
    }
    if language == crate::i18n::Language::Portuguese {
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
        if matches!(
            chat.group_hierarchy,
            Some(oxidezap_core::GroupHierarchy::Subgroup {
                kind: oxidezap_core::SubgroupKind::Announcement,
                ..
            })
        ) {
            return Some((crate::tr!(Announcement).to_string(), false));
        }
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
    status_ring: (usize, usize),
    is_own_number: bool,
    can_send: bool,
    follow_pending: bool,
    entity: Entity<WhatsAppApp>,
    plugin_actions: Vec<gpui::AnyElement>,
    layout: ResponsiveLayout,
    _media: Option<Arc<dyn crate::session::MediaCache>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let is_meta_ai = matches!(
        chat.jid.as_str(),
        "13135550002@s.whatsapp.net" | "13135550002@bot" | "867051314767696@bot"
    );
    let name: SharedString = if is_meta_ai {
        "Meta AI".into()
    } else {
        display_name(&chat.name, is_own_number).into()
    };
    let is_channel = chat.jid.ends_with("@newsletter");
    let channel_verified = chat.channel_info.as_ref().is_some_and(|i| i.verified) || is_meta_ai;
    let sub = if is_channel {
        let followers = chat
            .channel_info
            .as_ref()
            .map_or(0, |info| info.subscriber_count);
        Some((
            crate::features::channel_info::format_followers_compact(followers),
            false,
        ))
    } else {
        subtitle(chat, typing, availability, members)
            .or_else(|| is_own_number.then(|| ("Message yourself".to_string(), false)))
    };
    let presence = if chat.is_group || is_channel {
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
    let info_entity = entity.clone();
    let leading = div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .when(layout.show_back_button(), |el| {
            el.child(
                IconButton::new(
                    "back",
                    Icon::new(IconName::ArrowLeft)
                        .size(metrics.icon())
                        .text_color(cx.theme().foreground),
                    metrics,
                )
                .size(layout.icon_button_size())
                .tooltip(crate::tr!(BackToChats))
                .on_click(move |_, _window, cx| {
                    back_entity.update(cx, |app, cx| app.navigate_back(cx));
                }),
            )
        })
        .child({
            let mut av = AvatarNode::new(chat.jid.clone(), &chat.name, metrics.avatar_header())
                .group(chat.is_group)
                .image(avatar_source)
                .presence(presence)
                .on(cx.theme().sidebar);
            if status_ring.0 > 0 {
                av = av.status_ring(status_ring.0, status_ring.1);
                let status_entity = info_entity.clone();
                let status_jid = chat.jid.clone();
                div()
                    .id("chat-header-status-ring")
                    .cursor_pointer()
                    .rounded_full()
                    .on_click(move |_, window, cx| {
                        cx.stop_propagation();
                        status_entity.update(cx, |app, cx| {
                            app.open_author_status(&status_jid, window, cx);
                        });
                    })
                    .child(av)
                    .into_any_element()
            } else {
                av.into_any_element()
            }
        });

    let header_jid = chat.jid.clone();
    let header_name = name.to_string();
    let title_col = parts::detail_stack()
        .id("chat-header-title")
        .gap(metrics.space_xxs())
        .when(is_channel, |el| {
            let channel_entity = info_entity.clone();
            el.cursor_pointer().on_click(move |_, _window, cx| {
                channel_entity.update(cx, |app, cx| app.open_channel_info(cx));
            })
        })
        .when(chat.is_group && !is_channel, |el| {
            let group_entity = info_entity.clone();
            let group_jid = header_jid.clone();
            el.cursor_pointer().on_click(move |_, _window, cx| {
                group_entity.update(cx, |app, cx| {
                    app.open_group_info(group_jid.clone(), cx);
                });
            })
        })
        .when(!is_channel && !chat.is_group, |el| {
            let contact_entity = info_entity.clone();
            el.cursor_pointer().on_click(move |_, _window, cx| {
                contact_entity.update(cx, |app, cx| {
                    app.open_contact_info(header_jid.clone(), header_name.clone(), cx);
                });
            })
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .min_w(Pixels::ZERO)
                        .overflow_hidden()
                        .text_size(metrics.text_strong())
                        .line_height(metrics.line_height_heading())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(cx.theme().foreground)
                        .child(crate::emoji::render_inline_text(
                            name.to_string(),
                            metrics.text_strong() * 1.22,
                        )),
                )
                .when(channel_verified, |el| {
                    el.child(crate::ui::VerifiedBadge::new(metrics))
                }),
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
            ActionState {
                can_send,
                follow_pending,
            },
            plugin_actions,
            entity,
            layout,
            metrics,
            cx,
        ))
}

/// What the header actions may offer this frame.
struct ActionState {
    can_send: bool,
    follow_pending: bool,
}

fn render_actions(
    chat: &Chat,
    state: ActionState,
    plugin_actions: Vec<gpui::AnyElement>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let ActionState {
        can_send,
        follow_pending,
    } = state;
    let is_meta_ai = matches!(
        chat.jid.as_str(),
        "13135550002@s.whatsapp.net" | "13135550002@bot" | "867051314767696@bot"
    );
    let callable = is_callable_user(&chat.jid) && can_send && !is_meta_ai;
    let is_channel = chat.jid.ends_with("@newsletter");
    let is_channel_admin = is_channel
        && matches!(
            chat.channel_info.as_ref().map(|i| i.role),
            Some(oxidezap_core::ChannelRole::Owner | oxidezap_core::ChannelRole::Admin)
        );
    let is_unfollowed_channel =
        is_channel && !is_channel_admin && !chat.channel_info.as_ref().is_some_and(|i| i.following);
    let follow_chat = is_unfollowed_channel.then(|| chat.clone());
    let follow_entity = entity.clone();
    let channel_muted = crate::utils::mute_active(chat.muted_until, oxidezap_core::time::now_utc());
    let mute_jid = chat.jid.clone();
    let link_jid = chat.jid.clone();
    let call_jid = chat.jid.clone();
    let video_jid = chat.jid.clone();
    let overflow_jid = chat.jid.clone();
    let mute_entity = entity.clone();
    let link_entity = entity.clone();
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
        .when_some(follow_chat, |el, ch| {
            el.child(
                div()
                    .id("channel-header-follow")
                    .px(metrics.space_lg())
                    .py(metrics.space_xs())
                    .mr(metrics.space_xs())
                    .rounded_full()
                    .cursor_pointer()
                    .bg(cx.theme().primary)
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(cx.theme().primary_foreground)
                    .on_click(move |_, _window, cx| {
                        follow_entity.update(cx, |app, cx| {
                            app.follow_channel(ch.clone(), cx);
                        });
                    })
                    .child(if follow_pending {
                        "Following…"
                    } else {
                        "Follow"
                    }),
            )
        })
        .when(
            is_channel && !is_channel_admin && !is_unfollowed_channel,
            |el| {
                let icon = if channel_muted {
                    Icon::new(ProductIcon::BellOff)
                } else {
                    Icon::new(IconName::Bell)
                };
                let tooltip = if channel_muted {
                    crate::tr!(UnmuteChannel)
                } else {
                    crate::tr!(MuteChannel)
                };
                el.child(
                    IconButton::new(
                        "channel-mute-toggle",
                        icon.size(metrics.icon()).text_color(cx.theme().foreground),
                        metrics,
                    )
                    .size(layout.icon_button_size())
                    .tooltip(tooltip)
                    .on_click(move |_, _window, cx| {
                        mute_entity.update(cx, |app, cx| {
                            app.toggle_channel_mute(mute_jid.clone(), !channel_muted, cx);
                        });
                    }),
                )
            },
        )
        .when(is_channel_admin, |el| {
            el.child(
                IconButton::new(
                    "channel-copy-link",
                    Icon::new(IconName::Copy)
                        .size(metrics.icon())
                        .text_color(cx.theme().foreground),
                    metrics,
                )
                .size(layout.icon_button_size())
                .tooltip("Copy channel link")
                .on_click(move |_, _window, cx| {
                    link_entity.update(cx, |app, cx| {
                        app.copy_channel_link(&link_jid, cx);
                    });
                }),
            )
        })
        .when(is_channel || layout.show_call_buttons(), |el| {
            el.child(
                IconButton::new(
                    "search-in-chat",
                    Icon::new(IconName::Search)
                        .size(metrics.icon())
                        .text_color(cx.theme().foreground),
                    metrics,
                )
                .size(layout.icon_button_size())
                .tooltip(crate::tr!(SearchInConversation))
                .on_click(move |_, window, cx| {
                    search_entity.update(cx, |app, cx| app.toggle_conversation_search(window, cx));
                }),
            )
        })
        .when(callable && layout.show_call_buttons(), |el| {
            el.child(
                IconButton::new(
                    "voice-call",
                    Icon::new(ProductIcon::Phone)
                        .size(metrics.icon())
                        .text_color(cx.theme().foreground),
                    metrics,
                )
                .size(layout.icon_button_size())
                .tooltip(crate::tr!(VoiceCall))
                .on_click(move |_, _window, cx| {
                    call_entity.update(cx, |app, cx| app.start_call(call_jid.clone(), false, cx));
                }),
            )
            .child(
                IconButton::new(
                    "video-call",
                    Icon::new(ProductIcon::Video)
                        .size(metrics.icon())
                        .text_color(cx.theme().foreground),
                    metrics,
                )
                .size(layout.icon_button_size())
                .tooltip(crate::tr!(VideoCall))
                .on_click(move |_, _window, cx| {
                    video_entity.update(cx, |app, cx| app.start_call(video_jid.clone(), true, cx));
                }),
            )
        })
        .child(render_overflow_menu(
            callable,
            is_channel,
            overflow_jid,
            overflow_entity,
            layout,
        ))
}

fn render_overflow_menu(
    callable: bool,
    is_channel: bool,
    jid: String,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
) -> impl IntoElement + use<> {
    let info_entity = entity.clone();
    let search_entity = entity.clone();
    let close_entity = entity.clone();
    let unfollow_entity = entity.clone();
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
        let info_entity = info_entity.clone();
        let search_entity = search_entity.clone();
        let close_entity = close_entity.clone();
        let unfollow_entity = unfollow_entity.clone();
        let call_entity = call_entity.clone();
        let video_entity = video_entity.clone();
        let unfollow_jid = jid.clone();
        let video_jid = jid.clone();
        let jid = jid.clone();

        if is_channel {
            return menu
                .item(
                    PopupMenuItem::new("Channel info")
                        .icon(IconName::Info)
                        .on_click(move |_, _window, cx| {
                            info_entity.update(cx, |app, cx| app.open_channel_info(cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(crate::tr!(Search))
                        .icon(IconName::Search)
                        .on_click(move |_, window, cx| {
                            search_entity
                                .update(cx, |app, cx| app.toggle_conversation_search(window, cx));
                        }),
                )
                .item(
                    PopupMenuItem::new("Close channel")
                        .icon(IconName::Close)
                        .on_click(move |_, _window, cx| {
                            close_entity.update(cx, |app, cx| app.close_selected_chat(cx));
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new("Unfollow")
                        .icon(Icon::from(ProductIcon::Unfollow))
                        .on_click(move |_, _window, cx| {
                            unfollow_entity.update(cx, |app, cx| {
                                app.unfollow_channel(unfollow_jid.clone(), cx);
                            });
                        }),
                );
        }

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
