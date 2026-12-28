//! One conversation in the sidebar list, projected via `ui::ListRow` + `ui::AvatarNode`.
//!
//! Virtual-list rows are NEVER wrapped in `Page` or `Detail` transitions, and
//! avatar fade-ins are guarded by `already_revealed` so scrolling never replays
//! animations.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Entity, IntoElement, Pixels, SharedString, div};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::{Icon, IconName};

use crate::state::chat_row::StubTone;
use crate::state::{ChatKind, ChatOpen, ChatRow, Preview, PreviewGlyph, Unread, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    AvatarNode, ListRow, ProductIcon, RadiusRole, ResponsiveLayout, parts, status_ticks,
};
use crate::utils::format_list_time;

#[allow(dead_code)]
pub fn render_chat_item(
    row: ChatRow,
    is_selected: bool,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    media: Option<Arc<dyn crate::session::MediaCache>>,
    cx: &App,
) -> impl IntoElement + use<> {
    render_chat_item_with_reveal(row, is_selected, true, entity, layout, media, cx)
}

pub fn render_chat_item_with_reveal(
    row: ChatRow,
    is_selected: bool,
    avatar_settled: bool,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    _media: Option<Arc<dyn crate::session::MediaCache>>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let jid = row.jid.clone();
    let name: SharedString = row.name.clone().into();
    let has_unread = row.has_unread();
    let toggle_jid = row.jid.clone();
    let toggle_entity = entity.clone();

    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };

    let avatar_source = row
        .avatar_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);

    let mut avatar = AvatarNode::new(row.jid.clone(), &row.name, layout.avatar_size())
        .group(row.is_group)
        .image(avatar_source.clone())
        .on(ground);
    if row.status_count > 0 {
        avatar = avatar.status_ring(row.status_count, row.status_unseen);
    }
    if let Some(key) = &row.avatar_key {
        avatar = avatar.reveal_key(SharedString::from(format!("chat-av-{key}")), avatar_settled);
    }

    let is_subgroup = matches!(
        row.group_hierarchy,
        Some(oxidezap_core::GroupHierarchy::Subgroup { .. })
    );
    let leading_avatar = if is_subgroup {
        let total = layout.avatar_size();
        let parent_sz = total * 0.72;
        let sub_sz = total * 0.68;
        div()
            .relative()
            .size(total)
            .flex_shrink_0()
            .child(
                div()
                    .absolute()
                    .top_0()
                    .left_0()
                    .size(parent_sz)
                    .rounded(metrics.radius_md())
                    .bg(parts::primary_soft(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(ProductIcon::Users)
                            .size(metrics.icon_small() * 0.9)
                            .text_color(cx.theme().primary),
                    ),
            )
            .child(
                div()
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .rounded_full()
                    .border_2()
                    .border_color(ground)
                    .child(
                        AvatarNode::new(row.jid.clone(), &row.name, sub_sz)
                            .group(true)
                            .image(avatar_source)
                            .on(ground),
                    ),
            )
            .into_any_element()
    } else if row.status_count > 0 {
        let status_entity = entity.clone();
        let status_jid = row.jid.clone();
        div()
            .id(SharedString::from(format!("row-status-ring-{status_jid}")))
            .cursor_pointer()
            .rounded_full()
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                status_entity.update(cx, |app, cx| {
                    app.open_author_status(&status_jid, window, cx);
                });
            })
            .child(avatar)
            .into_any_element()
    } else {
        avatar.into_any_element()
    };

    let leading = if row.community_toggle_visible {
        let hover = cx.theme().list_hover;
        div()
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                div()
                    .id(SharedString::from(format!("community-toggle-{}", row.jid)))
                    .w(metrics.icon_small())
                    .h(metrics.icon_small())
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .rounded(metrics.radius_sm())
                    .hover(move |style| style.bg(hover))
                    .child(
                        Icon::new(if row.community_expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .size(metrics.icon_small())
                        .text_color(parts::subtle(cx)),
                    )
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        toggle_entity.update(cx, |this, cx| this.toggle_community(&toggle_jid, cx));
                    }),
            )
            .child(leading_avatar)
            .into_any_element()
    } else {
        leading_avatar
    };

    let ctx_jid = row.jid.clone();
    let ctx_unread = has_unread;
    let ctx_entity = entity.clone();

    div()
        .id(SharedString::from(format!("chat-ctx-{jid}")))
        .w_full()
        .context_menu(move |menu, _window, cx| {
            let (ctx_archived, ctx_muted, ctx_pinned, ctx_fav, ctx_labels) = ctx_entity
                .read(cx)
                .chat_named(&ctx_jid)
                .map_or((false, false, false, false, Vec::new()), |c| {
                    (
                        c.archived,
                        crate::utils::mute_active(c.muted_until, oxidezap_core::time::now_utc()),
                        c.pinned_at.is_some(),
                        c.is_favorite,
                        c.label_ids.clone(),
                    )
                });
            let available_labels = ctx_entity.read(cx).labels().to_vec();
            let is_channel = ctx_jid.ends_with("@newsletter");
            let info_entity = ctx_entity.clone();
            let info_jid = ctx_jid.clone();
            let pin_entity = ctx_entity.clone();
            let pin_jid = ctx_jid.clone();
            let fav_entity = ctx_entity.clone();
            let fav_jid = ctx_jid.clone();
            let arch_entity = ctx_entity.clone();
            let arch_jid = ctx_jid.clone();
            let mute_entity = ctx_entity.clone();
            let mute_jid = ctx_jid.clone();
            let unread_entity = ctx_entity.clone();
            let unread_jid = ctx_jid.clone();
            let copy_entity = ctx_entity.clone();
            let copy_jid = ctx_jid.clone();
            let unfollow_entity = ctx_entity.clone();
            let unfollow_jid = ctx_jid.clone();

            if is_channel {
                let mute_label = if ctx_muted {
                    "Unmute notifications (Muted always)"
                } else {
                    "Mute notifications"
                };
                return menu
                    .item(
                        PopupMenuItem::new("Channel info")
                            .icon(IconName::Info)
                            .on_click(move |_, _window, cx| {
                                info_entity.update(cx, |app, cx| {
                                    app.open_channel_info_for(info_jid.clone(), cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(if ctx_pinned {
                            "Unpin channel"
                        } else {
                            "Pin channel"
                        })
                        .icon(Icon::from(ProductIcon::Pin))
                        .on_click(move |_, _window, cx| {
                            pin_entity.update(cx, |app, cx| {
                                app.toggle_chat_pin(pin_jid.clone(), cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new(mute_label)
                            .icon(if ctx_muted {
                                Icon::from(ProductIcon::BellOff)
                            } else {
                                Icon::new(IconName::Bell)
                            })
                            .on_click(move |_, _window, cx| {
                                mute_entity.update(cx, |app, cx| {
                                    app.toggle_channel_mute(mute_jid.clone(), !ctx_muted, cx);
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(if ctx_unread {
                            "Mark as read"
                        } else {
                            "Mark as unread"
                        })
                        .icon(Icon::from(ProductIcon::MessageSquare))
                        .on_click(move |_, _window, cx| {
                            unread_entity.update(cx, |app, cx| {
                                app.toggle_chat_unread(unread_jid.clone(), cx);
                            });
                        }),
                    )
                    .item(
                        PopupMenuItem::new("Copy link")
                            .icon(IconName::Copy)
                            .on_click(move |_, _window, cx| {
                                copy_entity.update(cx, |app, cx| {
                                    app.copy_channel_link(&copy_jid, cx);
                                });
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

            let mut menu = menu
                .item(
                    PopupMenuItem::new(if ctx_pinned { "Unpin chat" } else { "Pin chat" })
                        .icon(Icon::from(ProductIcon::Pin))
                        .on_click(move |_, _window, cx| {
                            pin_entity.update(cx, |app, cx| {
                                app.toggle_chat_pin(pin_jid.clone(), cx);
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(if ctx_fav {
                        "Remove from Favourites"
                    } else {
                        "Add to Favourites"
                    })
                    .icon(IconName::Heart)
                    .on_click(move |_, _window, cx| {
                        fav_entity.update(cx, |app, cx| {
                            app.toggle_chat_favorite(fav_jid.clone(), cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(if ctx_archived {
                        "Unarchive chat"
                    } else {
                        "Archive chat"
                    })
                    .icon(IconName::Inbox)
                    .on_click(move |_, _window, cx| {
                        arch_entity
                            .update(cx, |app, cx| app.toggle_chat_archive(arch_jid.clone(), cx));
                    }),
                )
                .item(
                    PopupMenuItem::new(if ctx_muted {
                        "Unmute notifications"
                    } else {
                        "Mute notifications"
                    })
                    .icon(IconName::Bell)
                    .on_click(move |_, _window, cx| {
                        mute_entity.update(cx, |app, cx| {
                            app.toggle_channel_mute(mute_jid.clone(), !ctx_muted, cx);
                        });
                    }),
                )
                .item(
                    PopupMenuItem::new(if ctx_unread {
                        "Mark as read"
                    } else {
                        "Mark as unread"
                    })
                    .icon(Icon::from(ProductIcon::MessageSquare))
                    .on_click(move |_, _window, cx| {
                        unread_entity
                            .update(cx, |app, cx| app.toggle_chat_unread(unread_jid.clone(), cx));
                    }),
                );

            if !available_labels.is_empty() {
                menu = menu.separator();
                for label in &available_labels {
                    let is_in_list = ctx_labels.iter().any(|id| id == &label.id);
                    let label_entity = ctx_entity.clone();
                    let label_jid = ctx_jid.clone();
                    let label_id = label.id.clone();
                    let item_text = if is_in_list {
                        format!("Remove from {}", label.name)
                    } else {
                        format!("Add to {}", label.name)
                    };
                    menu = menu.item(PopupMenuItem::new(item_text).on_click(
                        move |_, _window, cx| {
                            label_entity.update(cx, |app, cx| {
                                app.toggle_chat_label(label_jid.clone(), label_id.clone(), cx);
                            });
                        },
                    ));
                }
            }
            menu
        })
        .child(
            ListRow::new(SharedString::from(format!("chat-{jid}")), metrics)
                .debug_selector("chat-row")
                .height(layout.chat_item_height())
                .selected(is_selected)
                .selection_bar(true)
                .radius(RadiusRole::Lg)
                .indent(if row.tree_depth > 0 {
                    metrics.space_xl()
                } else {
                    Pixels::ZERO
                })
                .leading(leading)
                .body(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xs())
                        .child(render_name_row(&row, name, has_unread, metrics, cx))
                        .child(render_preview_row(&row, has_unread, metrics, cx)),
                )
                .on_click(move |_, window, cx| {
                    entity.update(cx, |this, cx| {
                        this.select_chat(jid.clone(), ChatOpen::ToCompose, window, cx)
                    });
                }),
        )
}

fn render_name_row(
    row: &ChatRow,
    name: SharedString,
    has_unread: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_baseline()
        .gap(metrics.space_md())
        .min_w(Pixels::ZERO)
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .min_w(Pixels::ZERO)
                        .overflow_hidden()
                        .text_size(metrics.text_body())
                        .text_color(if row.hierarchy_context {
                            cx.theme().muted_foreground
                        } else {
                            cx.theme().foreground
                        })
                        .font_weight(if has_unread {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .child(crate::emoji::render_inline_text(
                            name.to_string(),
                            metrics.text_body() * 1.25,
                        )),
                )
                .when_some(row.disambiguator.as_ref(), |el, suffix| {
                    el.child(
                        div()
                            .flex_shrink_0()
                            .text_size(metrics.text_micro())
                            .text_color(parts::subtle(cx))
                            .child(suffix.clone()),
                    )
                })
                .when(row.verified, |el| {
                    el.child(crate::ui::VerifiedBadge::new(metrics))
                }),
        )
        .children(
            row.muted_until
                .filter(|until| {
                    row.kind != ChatKind::Channel
                        && crate::utils::mute_active(Some(*until), oxidezap_core::time::now_utc())
                })
                .map(|_| {
                    div()
                        .flex_shrink_0()
                        .text_size(metrics.text_meta())
                        .text_color(parts::subtle(cx))
                        .child(crate::tr!(Muted))
                }),
        )
        .children(row.timestamp.map(|timestamp| {
            div()
                .flex_shrink_0()
                .text_size(metrics.text_meta())
                .text_color(if has_unread {
                    cx.theme().primary
                } else {
                    parts::subtle(cx)
                })
                .child(format_list_time(&timestamp))
        }))
}

fn render_preview_row(
    row: &ChatRow,
    has_unread: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .min_w(Pixels::ZERO)
        .child(render_preview(&row.preview, row.is_group, metrics, cx))
        .when(row.pinned, |el| {
            el.child(
                Icon::new(ProductIcon::Pin)
                    .size(metrics.icon_small() * 0.9)
                    .text_color(parts::subtle(cx)),
            )
        })
        .children(render_unread(
            &row.jid,
            &row.unread,
            has_unread,
            metrics,
            cx,
        ))
}

fn render_preview(preview: &Preview, is_group: bool, metrics: Metrics, cx: &App) -> AnyElement {
    let line = || {
        div()
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .flex_1()
            .min_w(Pixels::ZERO)
            .text_size(metrics.text_secondary())
    };

    match preview {
        Preview::Empty => line()
            .text_color(parts::subtle(cx))
            .italic()
            .child(crate::tr!(NoMessages))
            .into_any_element(),

        Preview::Typing(summary) => line()
            .text_color(cx.theme().primary)
            .child(render_preview_text_with_emoji(
                crate::i18n::Language::current().typing(summary, is_group, true),
                metrics,
            ))
            .into_any_element(),

        Preview::Draft(draft) => line()
            .child(
                div()
                    .flex_shrink_0()
                    .text_color(cx.theme().warning)
                    .child(crate::tr!(Draft)),
            )
            .text_color(cx.theme().muted_foreground)
            .child(render_preview_text_with_emoji(draft.clone(), metrics))
            .into_any_element(),

        Preview::Stub {
            glyph,
            text: body,
            tone,
        } => {
            let (text_color, glyph_color) = match tone {
                StubTone::Active => (cx.theme().primary, cx.theme().primary),
                StubTone::Danger => (cx.theme().danger, cx.theme().danger),
                StubTone::Neutral => (cx.theme().muted_foreground, parts::subtle(cx)),
            };
            line()
                .text_color(text_color)
                .children(glyph.map(|glyph| {
                    icon_for(glyph)
                        .size(metrics.icon_small())
                        .flex_shrink_0()
                        .text_color(glyph_color)
                }))
                .child(render_preview_text_with_emoji(body.clone(), metrics))
                .into_any_element()
        }

        Preview::Message {
            prefix,
            glyph,
            text: body,
            status,
        } => line()
            .text_color(cx.theme().muted_foreground)
            .children(status.map(|status| status_ticks(status, metrics.icon_small(), cx)))
            .children(prefix.as_ref().map(|prefix| {
                div()
                    .flex_shrink_0()
                    .max_w(metrics.sidebar_width() * 0.5)
                    .overflow_hidden()
                    .text_color(parts::subtle(cx))
                    .child(crate::emoji::render_inline_text(
                        format!("{prefix}:"),
                        metrics.text_secondary() * 1.32,
                    ))
            }))
            .children(glyph.map(|glyph| {
                icon_for(glyph)
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(parts::subtle(cx))
            }))
            .child(render_preview_text_with_emoji(body.clone(), metrics))
            .into_any_element(),
    }
}

fn render_unread(
    jid: &str,
    unread: &Unread,
    has_unread: bool,
    metrics: Metrics,
    cx: &App,
) -> Option<AnyElement> {
    if !has_unread {
        return None;
    }
    let product = cx.product();
    let badge_id = format!("unread-{jid}");
    let badge = div()
        .id(SharedString::from(badge_id.clone()))
        .debug_selector(move || badge_id.clone())
        .whitespace_nowrap()
        .flex_shrink_0()
        .rounded_full()
        .bg(product.unread_badge())
        .flex()
        .items_center()
        .justify_center();

    Some(match unread {
        Unread::Count(count) => badge
            .min_w(metrics.space_xxl())
            .min_h(metrics.space_xxl())
            .py(metrics.space_xxs())
            .line_height(gpui::relative(1.0))
            .px(metrics.space_sm())
            .font_family(cx.theme().mono_font_family.clone())
            .text_size(metrics.text_micro())
            .text_color(product.on_unread_badge())
            .child(
                div()
                    .id("unread-label")
                    .debug_selector(|| "unread-label".into())
                    .child(format_count(*count)),
            )
            .into_any_element(),
        Unread::Marked => badge.size(metrics.space_md()).into_any_element(),
        Unread::None => return None,
    })
}

fn format_count(count: u32) -> String {
    if count > 999 {
        "999+".to_string()
    } else {
        count.to_string()
    }
}

fn render_preview_text_with_emoji(content: String, metrics: Metrics) -> impl IntoElement + use<> {
    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .overflow_hidden()
        .child(crate::emoji::render_inline_text(
            content,
            metrics.text_secondary() * 1.42,
        ))
}

fn icon_for(glyph: PreviewGlyph) -> Icon {
    match glyph {
        PreviewGlyph::Image => Icon::new(ProductIcon::Image),
        PreviewGlyph::Video => Icon::new(ProductIcon::Film),
        PreviewGlyph::Audio => Icon::new(ProductIcon::Mic),
        PreviewGlyph::Document => Icon::new(ProductIcon::FileText),
        PreviewGlyph::Sticker => Icon::new(ProductIcon::Sticker),
        PreviewGlyph::Call => Icon::new(ProductIcon::Phone),
        PreviewGlyph::Poll => Icon::new(IconName::ChartPie),
        PreviewGlyph::Contact => Icon::new(ProductIcon::Users),
        PreviewGlyph::Event => Icon::new(IconName::Calendar),
        PreviewGlyph::StickerPack => Icon::new(ProductIcon::Sticker),
    }
}
