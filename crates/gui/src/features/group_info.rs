//! Detailed Group Info page and searchable Manage Members modal matching
//! WhatsApp Desktop's layout.

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, div, img};
use gpui_component::ActiveTheme as _;
use gpui_component::input::Input;
use gpui_component::{Icon, IconName};
use oxidezap_core::{Chat, GroupRoster, MediaType};

use crate::state::{GroupInfoState, WhatsAppApp, format_jid_phone};
use crate::theme::Metrics;
use crate::ui::{
    AvatarNode, DrawerLayer, IconButton, ModalDialog, PageHeader, ProductIcon, ResponsiveLayout,
    ScrollPane, SpacingScale, SurfaceRole, parts,
};

fn format_disappearing(secs: Option<u32>) -> &'static str {
    match secs {
        Some(86_400) => "24 hours",
        Some(604_800) => "7 days",
        Some(7_776_000) => "90 days",
        Some(s) if s > 0 => "On",
        _ => "Off",
    }
}

#[allow(clippy::too_many_arguments)]
fn info_row(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    subtitle: Option<SharedString>,
    trailing: Option<SharedString>,
    danger: bool,
    metrics: Metrics,
    cx: &App,
    on_click: Option<Box<dyn Fn(&mut gpui::Window, &mut App) + 'static>>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let fg = if danger {
        theme.danger
    } else {
        theme.foreground
    };
    let icon_color = if danger {
        theme.danger
    } else {
        parts::subtle(cx)
    };
    div()
        .id(id)
        .w_full()
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .when(on_click.is_some(), |el| {
            el.cursor_pointer().hover(|s| s.bg(theme.list_hover))
        })
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .child(icon.size(metrics.icon()).text_color(icon_color))
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(fg)
                        .child(label),
                )
                .when_some(subtitle, |el, sub| {
                    el.child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(parts::subtle(cx))
                            .child(sub),
                    )
                }),
        )
        .when_some(trailing, |el, t| {
            el.child(
                div()
                    .flex_shrink_0()
                    .text_size(metrics.text_small())
                    .text_color(parts::subtle(cx))
                    .child(t),
            )
        })
        .when_some(on_click, |el, cb| {
            el.on_click(move |_, window, cx| cb(window, cx))
        })
}

pub fn render_group_info(
    state: &GroupInfoState,
    chat: &Chat,
    roster: Option<&GroupRoster>,
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let jid = chat.jid.clone();
    let name = chat.name.clone();
    let is_muted = chat.muted_until.is_some();
    let is_favorite = chat.is_favorite;
    let member_count = roster
        .map(GroupRoster::size)
        .or_else(|| state.info.as_ref().and_then(|i| i.participant_count))
        .unwrap_or(0);
    let description = state
        .info
        .as_ref()
        .and_then(|i| i.description.as_deref())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned);
    // The chat row tracks later expiration changes; the LoadChatInfo
    // snapshot only fills in before a row exists (here it always does).
    let ephemeral = chat.ephemeral_expiration;
    let avatar_source = chat
        .avatar_cache_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);

    // Build only the four thumbnails shown, and only from image
    // bytes: full-video `media.data` cannot
    // render as a JPEG and copying it every render is pure waste.
    let mut media_items: Vec<(String, Option<gpui::Image>)> = Vec::new();
    for message in chat.messages.iter().rev() {
        let Some(media) = message.media.as_ref() else {
            continue;
        };
        if !matches!(media.media_type, MediaType::Image | MediaType::Video) {
            continue;
        }
        if media_items.len() < 4 {
            let img = crate::utils::mime_to_image_format(&media.mime_type)
                .filter(|_| !media.data.is_empty())
                .map(|format| gpui::Image::from_bytes(format, media.data.as_ref().clone()));
            media_items.push((message.id.clone(), img));
            if media_items.len() == 4 {
                break;
            }
        }
    }

    let close_entity = entity.clone();
    let header = PageHeader::new("Group info", metrics)
        .surface(SurfaceRole::Background)
        .height(metrics.header_height())
        .padding_x(SpacingScale::Lg)
        .leading(
            IconButton::new(
                "group-info-back",
                Icon::new(IconName::ArrowLeft)
                    .size(metrics.icon())
                    .text_color(theme.foreground),
                metrics,
            )
            .tooltip("Back")
            .on_click(move |_, _window, cx| {
                close_entity.update(cx, |app, cx| app.close_group_info(cx));
            }),
        );

    let search_entity = entity.clone();
    let tile_size = metrics.icon_button() * 1.25;
    let hero = div()
        .w_full()
        .py(metrics.space_xxl())
        .px(metrics.space_xl())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_sm())
        .child(
            AvatarNode::new(jid.clone(), &name, metrics.icon_button() * 3.1)
                .group(true)
                .image(avatar_source)
                .on(theme.background),
        )
        .child(
            div()
                .mt(metrics.space_xs())
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::NORMAL)
                .text_color(theme.foreground)
                .child(crate::emoji::render_inline_text(
                    name,
                    metrics.text_title() * 1.15,
                )),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .text_size(metrics.text_small())
                .child(div().text_color(parts::subtle(cx)).child("Group ·"))
                .child(
                    div()
                        .text_color(theme.primary)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child(format!("{member_count} members")),
                ),
        )
        .child(
            div()
                .mt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xxl())
                .child(
                    div()
                        .id("gi-search-btn")
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xs())
                        .on_click(move |_, window, cx| {
                            search_entity.update(cx, |app, cx| {
                                app.close_group_info(cx);
                                app.toggle_conversation_search(window, cx);
                            });
                        })
                        .child(
                            div()
                                .size(tile_size)
                                .rounded_full()
                                .bg(theme.secondary)
                                .hover(|s| s.bg(theme.list_hover))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Search)
                                        .size(metrics.icon())
                                        .text_color(theme.foreground),
                                ),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child("Search"),
                        ),
                ),
        );

    let desc_section = description.map(|desc| {
        let toggle_entity = entity.clone();
        let needs_truncate = desc.chars().count() > 140;
        let shown = if needs_truncate && !state.desc_expanded {
            let cut: String = desc.chars().take(132).collect();
            format!("{}…", cut.trim_end())
        } else {
            desc
        };
        div()
            .w_full()
            .px(metrics.space_xl())
            .py(metrics.space_lg())
            .border_b_1()
            .border_color(parts::border_subtle(cx))
            .flex()
            .flex_col()
            .gap(metrics.space_xs())
            .child(
                div()
                    .text_size(metrics.text_body())
                    .text_color(theme.foreground)
                    .child(shown),
            )
            .when(needs_truncate, |el| {
                let expanded = state.desc_expanded;
                el.child(
                    div()
                        .id("gi-desc-toggle")
                        .cursor_pointer()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.primary)
                        .on_click(move |_, _window, cx| {
                            toggle_entity.update(cx, |app, cx| app.toggle_group_info_desc(cx));
                        })
                        .child(if expanded { "Show less" } else { "Read more" }),
                )
            })
    });

    let media_entity = entity.clone();
    let media_jid = jid.clone();
    let media_section = div()
        .w_full()
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(info_row(
            "gi-media-row",
            Icon::new(ProductIcon::NavMedia),
            "Media, links and docs",
            None,
            // No count: only the loaded page is known here, and it
            // covers images/videos only, not docs and links.
            None,
            false,
            metrics,
            cx,
            Some(Box::new(move |window, cx| {
                media_entity.update(cx, |app, cx| {
                    app.open_media_hub_for_chat(media_jid.clone(), window, cx)
                });
            })),
        ))
        .when(!media_items.is_empty(), |el| {
            let open_entity = entity.clone();
            el.child(
                div()
                    .w_full()
                    .px(metrics.space_xl())
                    .pb(metrics.space_lg())
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .children(media_items.into_iter().map(|(msg_id, thumb)| {
                        let e = open_entity.clone();
                        let thumb_jid = jid.clone();
                        let thumb_msg = msg_id.clone();
                        div()
                            .id(SharedString::from(format!("gi-thumb-{msg_id}")))
                            .size(metrics.thumb_lg())
                            .rounded(metrics.radius_md())
                            .overflow_hidden()
                            .bg(theme.secondary)
                            .cursor_pointer()
                            .flex()
                            .items_center()
                            .justify_center()
                            .on_click(move |_, window, cx| {
                                e.update(cx, |app, cx| {
                                    app.open_media_viewer_in_chat(
                                        thumb_jid.clone(),
                                        &thumb_msg,
                                        window,
                                        cx,
                                    )
                                });
                            })
                            .child(match thumb {
                                Some(image) => img(std::sync::Arc::new(image))
                                    .size_full()
                                    .object_fit(gpui::ObjectFit::Cover)
                                    .into_any_element(),
                                None => Icon::new(ProductIcon::Image)
                                    .size(metrics.icon())
                                    .text_color(parts::subtle(cx))
                                    .into_any_element(),
                            })
                    })),
            )
        });

    let mute_entity = entity.clone();
    let mute_jid = jid.clone();
    let starred_entity = entity.clone();
    let starred_jid = jid.clone();
    let starred_name = chat.name.clone();
    let settings_section = div()
        .w_full()
        .py(metrics.space_xs())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(info_row(
            "gi-starred",
            Icon::new(IconName::Star),
            "Starred messages",
            None,
            None,
            false,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                starred_entity.update(cx, |app, cx| {
                    app.open_starred_messages(starred_jid.clone(), starred_name.clone(), cx)
                });
            })),
        ))
        .child(info_row(
            "gi-notifications",
            if is_muted {
                Icon::new(ProductIcon::BellOff)
            } else {
                Icon::new(IconName::Bell)
            },
            "Notification settings",
            None,
            Some(SharedString::from(if is_muted { "Muted" } else { "On" })),
            false,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                mute_entity.update(cx, |app, cx| {
                    app.toggle_channel_mute(mute_jid.clone(), !is_muted, cx);
                });
            })),
        ))
        .child(info_row(
            "gi-encryption",
            Icon::new(ProductIcon::Lock),
            "Encryption",
            Some("Messages are end-to-end encrypted.".into()),
            None,
            false,
            metrics,
            cx,
            None,
        ))
        .child(info_row(
            "gi-disappearing",
            Icon::new(ProductIcon::Clock),
            "Disappearing messages",
            Some(SharedString::from(format_disappearing(ephemeral))),
            None,
            false,
            metrics,
            cx,
            None,
        ));

    let preview_members: Vec<_> = roster
        .map(|r| r.members.iter().take(10).cloned().collect())
        .unwrap_or_default();
    let remaining_members = member_count.saturating_sub(preview_members.len());
    let manage_entity = entity.clone();
    let members_section = div()
        .w_full()
        .py(metrics.space_md())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .flex()
        .flex_col()
        .child(
            div()
                .px(metrics.space_xl())
                .py(metrics.space_xs())
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child(format!("{member_count} members")),
                )
                .child(
                    IconButton::new(
                        "gi-members-search-btn",
                        Icon::new(IconName::Search)
                            .size(metrics.icon_small())
                            .text_color(parts::subtle(cx)),
                        metrics,
                    )
                    .tooltip("Search members")
                    .on_click(move |_, window, cx| {
                        manage_entity.update(cx, |app, cx| {
                            app.open_group_members_modal(window, cx);
                        });
                    }),
                ),
        )
        .children(preview_members.into_iter().map(|member| {
            let member_label = if member.is_self {
                crate::tr!(You).to_string()
            } else {
                member
                    .name
                    .clone()
                    .or_else(|| format_jid_phone(&member.jid))
                    .unwrap_or_else(|| "Member".to_string())
            };
            let phone = (!member.is_self)
                .then(|| format_jid_phone(&member.jid))
                .flatten();
            let av_key = app.sender_avatar_key_for(&member.jid);
            let av_src = av_key.and_then(crate::session::get_avatar_image);
            let click_entity = entity.clone();
            let m_jid = member.jid.clone();
            let m_name = member_label.clone();
            div()
                .id(SharedString::from(format!("gi-member-{m_jid}")))
                .w_full()
                .px(metrics.space_xl())
                .py(metrics.space_sm())
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .on_click(move |_, _window, cx| {
                    if !member.is_self {
                        click_entity.update(cx, |app, cx| {
                            app.open_contact_info(m_jid.clone(), m_name.clone(), cx);
                        });
                    }
                })
                .child(
                    AvatarNode::new(member.jid, &member_label, metrics.avatar_header())
                        .image(av_src)
                        .on(theme.background),
                )
                .child(
                    div().flex_1().min_w(Pixels::ZERO).child(
                        div()
                            .text_size(metrics.text_body())
                            .text_color(theme.foreground)
                            .child(crate::emoji::render_inline_text(
                                member_label,
                                metrics.text_body() * 1.2,
                            )),
                    ),
                )
                .when_some(phone, |el, num| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(metrics.text_micro())
                            .text_color(parts::subtle(cx))
                            .child(num),
                    )
                })
        }))
        .when(remaining_members > 0, |el| {
            let e = entity.clone();
            el.child(
                div()
                    .id("gi-manage-all")
                    .w_full()
                    .px(metrics.space_xl())
                    .py(metrics.space_md())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.primary)
                    .on_click(move |_, window, cx| {
                        e.update(cx, |app, cx| app.open_group_members_modal(window, cx));
                    })
                    .child(format!("Manage all ({remaining_members} more)")),
            )
        });

    let fav_entity = entity.clone();
    let fav_jid = jid.clone();
    let exit_entity = entity.clone();
    let exit_jid = jid.clone();
    let exit_name = chat.name.clone();
    let clear_entity = entity.clone();
    let clear_jid = jid.clone();
    let clear_name = chat.name.clone();
    let delete_entity = entity.clone();
    let delete_jid = jid.clone();
    let delete_name = chat.name.clone();
    let actions_section = div()
        .w_full()
        .py(metrics.space_xs())
        .child(info_row(
            "gi-favorite",
            Icon::new(IconName::Heart),
            if is_favorite {
                "Remove from favourites"
            } else {
                "Add to favourites"
            },
            None,
            None,
            false,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                fav_entity.update(cx, |app, cx| {
                    app.toggle_chat_favorite(fav_jid.clone(), cx);
                });
            })),
        ))
        .child(info_row(
            "gi-clear-chat",
            Icon::new(ProductIcon::Trash),
            "Clear chat",
            None,
            None,
            true,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                clear_entity.update(cx, |app, cx| {
                    app.request_clear_chat(clear_jid.clone(), clear_name.clone(), cx)
                });
            })),
        ))
        .child(info_row(
            "gi-delete-chat",
            Icon::new(ProductIcon::Trash),
            "Delete chat",
            None,
            None,
            true,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                delete_entity.update(cx, |app, cx| {
                    app.request_delete_chat(delete_jid.clone(), delete_name.clone(), cx)
                });
            })),
        ))
        .child(info_row(
            "gi-exit-group",
            Icon::new(ProductIcon::Unfollow),
            "Exit group",
            None,
            None,
            true,
            metrics,
            cx,
            Some(Box::new(move |_, cx| {
                exit_entity.update(cx, |app, cx| {
                    app.request_leave_group(exit_jid.clone(), exit_name.clone(), cx)
                });
            })),
        ));

    DrawerLayer::new(metrics)
        .id("group-info-drawer")
        .fill(true)
        .surface(SurfaceRole::Background)
        .header(header)
        .child(
            ScrollPane::new("group-info-scroll", metrics)
                .surface(SurfaceRole::Background)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(hero)
                .children(desc_section)
                .child(media_section)
                .child(settings_section)
                .child(members_section)
                .child(actions_section),
        )
}

pub fn render_manage_members_modal(
    state: &GroupInfoState,
    group_name: &str,
    roster: Option<&GroupRoster>,
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let total = roster.map(GroupRoster::size).unwrap_or(0);
    let query = state
        .members_search
        .as_ref()
        .map(|i| i.read(cx).value().trim().to_lowercase())
        .unwrap_or_default();

    let filtered: Vec<_> = roster
        .map(|r| {
            r.members
                .iter()
                .filter(|m| {
                    if query.is_empty() {
                        return true;
                    }
                    let label = if m.is_self {
                        "you".to_string()
                    } else {
                        m.name.clone().unwrap_or_default().to_lowercase()
                    };
                    let phone = format_jid_phone(&m.jid).unwrap_or_default().to_lowercase();
                    label.contains(&query) || phone.contains(&query)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default();

    let card_w = (viewport.width - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_max_width())
        .max(metrics.modal_min_width());
    let card_h = (viewport.height - metrics.space_xxxl() * 2.0)
        .min(metrics.modal_max_height())
        .max(metrics.modal_min_height());

    let close_entity = entity.clone();
    let dismiss_entity = entity.clone();

    ModalDialog::new("manage-members-modal", metrics)
        .width(card_w)
        .height(card_h)
        .on_dismiss(move |_, _, cx| {
            dismiss_entity.update(cx, |app, cx| app.close_group_members_modal(cx));
        })
        .header(
            div()
                .w_full()
                .px(metrics.space_xl())
                .py(metrics.space_lg())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .child(
                            div()
                                .text_size(metrics.text_title())
                                .font_weight(gpui::FontWeight::NORMAL)
                                .text_color(theme.foreground)
                                .child("Manage members"),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child(format!("{group_name} · {total} members")),
                        ),
                )
                .child(
                    IconButton::new(
                        "manage-members-close",
                        Icon::new(IconName::Close)
                            .size(metrics.icon())
                            .text_color(theme.foreground),
                        metrics,
                    )
                    .tooltip("Close")
                    .on_click(move |_, _window, cx| {
                        close_entity.update(cx, |app, cx| app.close_group_members_modal(cx));
                    }),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .flex()
                .flex_col()
                .children(state.members_search.as_ref().map(|input| {
                    div()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .border_b_1()
                        .border_color(parts::border_subtle(cx))
                        .child(Input::new(input).w_full())
                }))
                .child(
                    ScrollPane::new("manage-members-scroll", metrics)
                        .surface(SurfaceRole::Elevated)
                        .padding(SpacingScale::Zero)
                        .gap(SpacingScale::Zero)
                        .children(filtered.into_iter().map(|member| {
                            let label = if member.is_self {
                                crate::tr!(You).to_string()
                            } else {
                                member
                                    .name
                                    .clone()
                                    .or_else(|| format_jid_phone(&member.jid))
                                    .unwrap_or_else(|| "Member".to_string())
                            };
                            let phone = (!member.is_self)
                                .then(|| format_jid_phone(&member.jid))
                                .flatten();
                            let av_src = app
                                .sender_avatar_key_for(&member.jid)
                                .and_then(crate::session::get_avatar_image);
                            let click_entity = entity.clone();
                            let m_jid = member.jid.clone();
                            let m_name = label.clone();
                            div()
                                .id(SharedString::from(format!("mm-row-{m_jid}")))
                                .w_full()
                                .px(metrics.space_xl())
                                .py(metrics.space_sm())
                                .border_b_1()
                                .border_color(parts::border_subtle(cx))
                                .cursor_pointer()
                                .hover(|s| s.bg(theme.list_hover))
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .on_click(move |_, _window, cx| {
                                    if !member.is_self {
                                        click_entity.update(cx, |app, cx| {
                                            app.close_group_members_modal(cx);
                                            app.open_contact_info(
                                                m_jid.clone(),
                                                m_name.clone(),
                                                cx,
                                            );
                                        });
                                    }
                                })
                                .child(
                                    AvatarNode::new(member.jid, &label, metrics.avatar_header())
                                        .image(av_src)
                                        .on(theme.popover),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            div()
                                                .text_size(metrics.text_body())
                                                .text_color(theme.foreground)
                                                .child(crate::emoji::render_inline_text(
                                                    label,
                                                    metrics.text_body() * 1.2,
                                                )),
                                        )
                                        .when_some(phone, |el, num| {
                                            el.child(
                                                div()
                                                    .text_size(metrics.text_meta())
                                                    .text_color(parts::subtle(cx))
                                                    .child(num),
                                            )
                                        }),
                                )
                                .child(
                                    div()
                                        .flex_shrink_0()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child("Member"),
                                )
                        })),
                ),
        )
}
