//! Detailed Contact Info page matching WhatsApp Desktop's layout.
//!
//! Opened by clicking a 1:1 contact's header or a sender's name/avatar in a
//! group message bubble.

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, div, img};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName};
use oxidezap_core::{Chat, MediaType};

use crate::state::{ChatOpen, ContactInfoState, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{
    AvatarNode, DrawerLayer, IconButton, PageHeader, ProductIcon, ResponsiveLayout, ScrollPane,
    SpacingScale, SurfaceRole, parts,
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
    let el_id: SharedString = id.into();
    div()
        .id(el_id)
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

fn circle_action_tile(
    id: &'static str,
    icon: Icon,
    label: &'static str,
    metrics: Metrics,
    cx: &App,
    on_click: Box<dyn Fn(&mut gpui::Window, &mut App) + 'static>,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let tile_size = metrics.icon_button() * 1.25;
    div()
        .id(id)
        .cursor_pointer()
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_xs())
        .on_click(move |_, window, cx| on_click(window, cx))
        .child(
            div()
                .size(tile_size)
                .rounded_full()
                .bg(theme.secondary)
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .justify_center()
                .child(icon.size(metrics.icon()).text_color(theme.foreground)),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child(label),
        )
}

pub fn render_contact_info(
    state: &ContactInfoState,
    chat: Option<&Chat>,
    avatar_key: Option<&str>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let jid = state.jid.clone();
    let name = state.name.clone();
    let phone = state.phone.clone();
    let about = state
        .info
        .as_ref()
        .and_then(|i| i.about.clone())
        .filter(|s| !s.trim().is_empty());
    let is_business = state.info.as_ref().is_some_and(|i| i.is_business);
    let common_groups = state
        .info
        .as_ref()
        .map(|i| i.common_groups.clone())
        .unwrap_or_default();
    let is_muted = chat.is_some_and(|c| c.muted_until.is_some());
    let is_favorite = chat.is_some_and(|c| c.is_favorite);
    // The loaded chat row tracks later updates (including turning
    // expiration off); the LoadChatInfo snapshot does not, so it only
    // speaks when there is no row.
    let ephemeral = match chat {
        Some(chat) => chat.ephemeral_expiration,
        None => state.info.as_ref().and_then(|i| i.ephemeral_expiration),
    };
    // Build only the four thumbnails shown — and only from image
    // bytes: a full video
    // in `media.data` is not a preview and copying it per render is
    // pure waste. Video previews arrive as image-mime data.
    let mut media_items: Vec<(String, Option<gpui::Image>)> = Vec::new();
    if let Some(chat) = chat {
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
    }

    let avatar_source = avatar_key.and_then(crate::session::get_avatar_image);
    let hero_avatar = AvatarNode::new(jid.clone(), &name, metrics.icon_button() * 3.1)
        .image(avatar_source)
        .on(theme.background);

    let close_entity = entity.clone();
    let header = PageHeader::new("Contact info", metrics)
        .surface(SurfaceRole::Background)
        .height(metrics.header_height())
        .padding_x(SpacingScale::Lg)
        .leading(
            IconButton::new(
                "contact-info-back",
                Icon::new(IconName::ArrowLeft)
                    .size(metrics.icon())
                    .text_color(theme.foreground),
                metrics,
            )
            .tooltip("Back")
            .on_click(move |_, _window, cx| {
                close_entity.update(cx, |app, cx| app.close_contact_info(cx));
            }),
        );

    let voice_entity = entity.clone();
    let voice_jid = jid.clone();
    let video_entity = entity.clone();
    let video_jid = jid.clone();
    let search_entity = entity.clone();
    let search_jid = jid.clone();
    let search_name = name.clone();
    let copy_entity = entity.clone();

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
        .child(hero_avatar)
        .child(
            div()
                .mt(metrics.space_xs())
                .flex()
                .items_center()
                .justify_center()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::NORMAL)
                .text_color(theme.foreground)
                .child(crate::emoji::render_inline_text(
                    name.clone(),
                    metrics.text_title() * 1.15,
                )),
        )
        .when_some(phone, |el, num| {
            let click_num = num.clone();
            let click_entity = copy_entity.clone();
            el.child(
                div()
                    .id("contact-info-phone")
                    .cursor_pointer()
                    .text_size(metrics.text_body())
                    .text_color(parts::subtle(cx))
                    .hover(|s| s.underline().text_color(theme.foreground))
                    .tooltip(|window, cx| parts::smart_tooltip("Click to copy number", window, cx))
                    .on_click(move |_, _window, cx| {
                        click_entity.update(cx, |app, cx| app.copy_phone_number(&click_num, cx));
                    })
                    .child(num),
            )
        })
        .when(is_business, |el| {
            el.child(
                div()
                    .px(metrics.space_md())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(parts::primary_soft(cx))
                    .text_size(metrics.text_micro())
                    .text_color(theme.primary)
                    .child("Business account"),
            )
        })
        .child(
            div()
                .mt(metrics.space_md())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xxl())
                .child(circle_action_tile(
                    "ci-voice-call",
                    Icon::new(ProductIcon::Phone),
                    "Voice",
                    metrics,
                    cx,
                    Box::new(move |_, cx| {
                        let target = voice_jid.clone();
                        voice_entity.update(cx, |app, cx| app.start_call(target, false, cx));
                    }),
                ))
                .child(circle_action_tile(
                    "ci-video-call",
                    Icon::new(ProductIcon::Video),
                    "Video",
                    metrics,
                    cx,
                    Box::new(move |_, cx| {
                        let target = video_jid.clone();
                        video_entity.update(cx, |app, cx| app.start_call(target, true, cx));
                    }),
                ))
                .child(circle_action_tile(
                    "ci-search",
                    Icon::new(IconName::Search),
                    "Search",
                    metrics,
                    cx,
                    Box::new(move |window, cx| {
                        search_entity.update(cx, |app, cx| {
                            app.open_chat_with_contact(
                                search_jid.clone(),
                                search_name.clone(),
                                window,
                                cx,
                            );
                            app.toggle_conversation_search(window, cx);
                        });
                    }),
                )),
        );

    let media_hub_entity = entity.clone();
    let media_hub_jid = jid.clone();
    let media_section = div()
        .w_full()
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(info_row(
            "ci-media-row",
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
                media_hub_entity.update(cx, |app, cx| {
                    app.open_media_hub_for_chat(media_hub_jid.clone(), window, cx)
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
                            .id(SharedString::from(format!("ci-thumb-{msg_id}")))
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

    let about_section = about.map(|about_text| {
        div()
            .w_full()
            .px(metrics.space_xl())
            .py(metrics.space_lg())
            .border_b_1()
            .border_color(parts::border_subtle(cx))
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(parts::subtle(cx))
                    .child("About"),
            )
            .child(
                div()
                    .text_size(metrics.text_body())
                    .text_color(theme.foreground)
                    .child(crate::emoji::render_inline_text(
                        about_text,
                        metrics.text_body() * 1.2,
                    )),
            )
    });

    let mute_entity = entity.clone();
    let mute_jid = jid.clone();
    let starred_entity = entity.clone();
    let starred_jid = jid.clone();
    let starred_name = name.clone();
    let settings_section = div()
        .w_full()
        .py(metrics.space_xs())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .child(info_row(
            "ci-starred",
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
            "ci-notifications",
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
            "ci-disappearing",
            Icon::new(ProductIcon::Clock),
            "Disappearing messages",
            Some(SharedString::from(format_disappearing(ephemeral))),
            None,
            false,
            metrics,
            cx,
            None,
        ))
        .child(info_row(
            "ci-encryption",
            Icon::new(ProductIcon::Lock),
            "Encryption",
            Some("Messages are end-to-end encrypted.".into()),
            None,
            false,
            metrics,
            cx,
            None,
        ));

    let groups_section = (!common_groups.is_empty()).then(|| {
        let count = common_groups.len();
        let heading = if count == 1 {
            "1 group in common".to_string()
        } else {
            format!("{count} groups in common")
        };
        div()
            .w_full()
            .px(metrics.space_xl())
            .py(metrics.space_lg())
            .border_b_1()
            .border_color(parts::border_subtle(cx))
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(parts::subtle(cx))
                    .child(heading),
            )
            .children(common_groups.into_iter().map(|group| {
                let open_entity = entity.clone();
                let group_jid = group.jid.clone();
                let group_name = group.name.clone();
                let member_text = group.participant_count.map(|n| format!("{n} members"));
                div()
                    .id(SharedString::from(format!("ci-group-{group_jid}")))
                    .w_full()
                    .px(metrics.space_sm())
                    .py(metrics.space_xs())
                    .rounded(metrics.radius_md())
                    .cursor_pointer()
                    .hover(|s| s.bg(theme.list_hover))
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .on_click(move |_, window, cx| {
                        open_entity.update(cx, |app, cx| {
                            app.close_contact_info(cx);
                            app.select_chat(group_jid.clone(), ChatOpen::ToCompose, window, cx);
                        });
                    })
                    .child(
                        AvatarNode::new(group.jid, &group_name, metrics.avatar_header())
                            .group(true)
                            .on(theme.background),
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
                                    .text_size(metrics.text_body())
                                    .text_color(theme.foreground)
                                    .child(crate::emoji::render_inline_text(
                                        group_name,
                                        metrics.text_body() * 1.2,
                                    )),
                            )
                            .when_some(member_text, |el, sub| {
                                el.child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child(sub),
                                )
                            }),
                    )
            }))
    });

    let fav_entity = entity.clone();
    let fav_jid = jid.clone();
    let clear_entity = entity.clone();
    let clear_jid = jid.clone();
    let clear_name = name.clone();
    let delete_entity = entity.clone();
    let delete_jid = jid;
    let delete_name = name.clone();
    let actions_section = div()
        .w_full()
        .py(metrics.space_xs())
        .child(info_row(
            "ci-favorite",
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
            "ci-clear-chat",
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
            "ci-delete-chat",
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
        ));

    DrawerLayer::new(metrics)
        .id("contact-info-drawer")
        .fill(true)
        .surface(SurfaceRole::Background)
        .header(header)
        .child(
            ScrollPane::new("contact-info-scroll", metrics)
                .surface(SurfaceRole::Background)
                .padding(SpacingScale::Zero)
                .gap(SpacingScale::Zero)
                .child(hero)
                .children(about_section)
                .child(media_section)
                .child(settings_section)
                .children(groups_section)
                .child(actions_section),
        )
}
