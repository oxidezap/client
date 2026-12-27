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

use crate::state::{ChatOpen, ChatRow, Preview, PreviewGlyph, Unread, WhatsAppApp};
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
            let (ctx_archived, ctx_muted) = ctx_entity
                .read(cx)
                .chat_named(&ctx_jid)
                .map_or((false, false), |c| (c.archived, c.muted_until.is_some()));
            let arch_entity = ctx_entity.clone();
            let arch_jid = ctx_jid.clone();
            let mute_entity = ctx_entity.clone();
            let mute_jid = ctx_jid.clone();
            let unread_entity = ctx_entity.clone();
            let unread_jid = ctx_jid.clone();

            menu.item(
                PopupMenuItem::new(if ctx_archived {
                    "Unarchive chat"
                } else {
                    "Archive chat"
                })
                .icon(IconName::Inbox)
                .on_click(move |_, _window, cx| {
                    arch_entity.update(cx, |app, cx| app.toggle_chat_archive(arch_jid.clone(), cx));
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
            )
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
            parts::one_line()
                .flex_1()
                .min_w(Pixels::ZERO)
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
                .children(row.disambiguator.as_ref().map(|ordinal| {
                    div()
                        .flex_shrink_0()
                        .text_color(cx.theme().primary)
                        .child(format!("#{ordinal}"))
                }))
                .child(name),
        )
        .children(
            row.muted_until
                .filter(|until| *until > oxidezap_core::time::now_utc())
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
                .font_family(cx.theme().mono_font_family.clone())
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
    let text = |content: String| {
        parts::one_line()
            .flex_1()
            .min_w(Pixels::ZERO)
            .child(content)
    };

    match preview {
        Preview::Empty => line()
            .text_color(parts::subtle(cx))
            .italic()
            .child(crate::tr!(NoMessages))
            .into_any_element(),

        Preview::Typing(summary) => line()
            .text_color(cx.theme().primary)
            .child(text(
                crate::i18n::Language::current().typing(summary, is_group, true),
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
            .child(text(draft.clone()))
            .into_any_element(),

        Preview::Message {
            prefix,
            glyph,
            text: body,
            status,
        } => line()
            .text_color(cx.theme().muted_foreground)
            .children(status.map(|status| status_ticks(status, metrics.icon_small(), cx)))
            .children(prefix.as_ref().map(|prefix| {
                parts::one_line()
                    .min_w(Pixels::ZERO)
                    .text_color(parts::subtle(cx))
                    .child(format!("{prefix}:"))
            }))
            .children(glyph.map(|glyph| {
                Icon::new(icon_for(glyph))
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(parts::subtle(cx))
            }))
            .child(text(body.clone()))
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

fn icon_for(glyph: PreviewGlyph) -> ProductIcon {
    match glyph {
        PreviewGlyph::Image => ProductIcon::Image,
        PreviewGlyph::Video => ProductIcon::Film,
        PreviewGlyph::Audio => ProductIcon::Mic,
        PreviewGlyph::Document => ProductIcon::FileText,
        PreviewGlyph::Sticker => ProductIcon::Sticker,
    }
}
