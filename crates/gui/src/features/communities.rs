//! Neatly arranged Communities sidebar, "New community" onboarding panel,
//! and Communities empty stage matching WhatsApp Desktop.

use std::sync::Arc;

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, div};
use gpui_component::ActiveTheme as _;
use gpui_component::input::Input;
use gpui_component::{Icon, IconName};
use oxidezap_core::{Chat, GroupHierarchy};

use crate::state::{ChatOpen, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, AvatarNode, CenteredStage, EmptyState, ListRow, PageHeader, Panel, ProductIcon,
    RadiusRole, ResponsiveLayout, ScrollPane, SpacingScale, SurfaceRole, TransitionKind,
    animate_layer, parts,
};
use crate::utils::format_list_time;

/// A community parent paired with its child subgroups for grouped rendering.
struct CommunityGroup<'a> {
    parent: Option<&'a Arc<Chat>>,
    parent_jid: String,
    parent_name: String,
    subgroups: Vec<&'a Arc<Chat>>,
}

/// Neatly arranged Communities sidebar:
/// - "New community" row (or "← New community" onboarding sub-view)
/// - Grouped Community sections separated by dividers, with rounded-square
///   community avatars, indented Announcements + subgroups, and "View all".
pub fn render_communities_sidebar(
    app: &WhatsAppApp,
    selected_jid: Option<&str>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let mut panel = Panel::new(metrics).surface(SurfaceRole::Sidebar);
    if !layout.is_mobile() {
        panel = panel.width(layout.sidebar_width()).border_right(true);
    }

    if app.is_new_community_open() {
        return panel.child(animate_layer(
            "communities-new-panel",
            TransitionKind::DrillDown {
                from_trailing: true,
            },
            metrics,
            render_new_community_view(app, entity, layout, metrics, cx),
        ));
    }

    let groups = group_communities(app);
    let new_btn_entity = entity.clone();
    let new_row_entity = entity.clone();
    let theme = cx.theme();

    panel.child(
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                PageHeader::new(crate::tr!(Communities), metrics)
                    .surface(SurfaceRole::Sidebar)
                    .height(metrics.sidebar_header_height())
                    .padding_x(SpacingScale::Xl)
                    .bordered(false)
                    .trailing(
                        ActionButton::new("new-community-header")
                            .ghost()
                            .small(true)
                            .icon(Icon::from(ProductIcon::CirclePlus))
                            .tooltip("New community")
                            .on_click(move |_, window, cx| {
                                new_btn_entity
                                    .update(cx, |app, cx| app.open_new_community(window, cx));
                            }),
                    ),
            )
            .child(
                ScrollPane::new("communities-scroll", metrics)
                    .surface(SurfaceRole::Sidebar)
                    .padding(SpacingScale::Zero)
                    .gap(SpacingScale::Zero)
                    .child(
                        div()
                            .w_full()
                            .px(metrics.space_md())
                            .py(metrics.space_sm())
                            .flex()
                            .flex_col()
                            .gap(metrics.space_sm())
                            // "New community" top action row
                            .child(
                                div()
                                    .id("new-community-row")
                                    .w_full()
                                    .px(metrics.space_sm())
                                    .py(metrics.space_sm())
                                    .rounded(metrics.radius_lg())
                                    .cursor_pointer()
                                    .hover(|s| s.bg(theme.list_hover))
                                    .flex()
                                    .items_center()
                                    .gap(metrics.space_md())
                                    .on_click(move |_, window, cx| {
                                        new_row_entity.update(cx, |app, cx| {
                                            app.open_new_community(window, cx)
                                        });
                                    })
                                    .child(
                                        div()
                                            .size(layout.avatar_size())
                                            .rounded(metrics.radius_lg())
                                            .bg(theme.primary)
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .flex_shrink_0()
                                            .child(
                                                Icon::new(ProductIcon::Users)
                                                    .size(metrics.icon())
                                                    .text_color(theme.primary_foreground),
                                            ),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_body())
                                            .font_weight(gpui::FontWeight::MEDIUM)
                                            .text_color(theme.foreground)
                                            .child("New community"),
                                    ),
                            )
                            // Grouped community sections
                            .children(groups.into_iter().map(|group| {
                                render_community_section(
                                    app,
                                    group,
                                    selected_jid,
                                    entity.clone(),
                                    layout,
                                    metrics,
                                    cx,
                                )
                            })),
                    ),
            ),
    )
}

fn render_community_section(
    app: &WhatsAppApp,
    group: CommunityGroup<'_>,
    selected_jid: Option<&str>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let expanded = app.is_community_expanded(&group.parent_jid);
    let total_subs = group.subgroups.len();
    let visible_limit = if expanded { total_subs } else { 3 };
    let has_more = total_subs > 3;

    let parent_avatar_source = group
        .parent
        .and_then(|p| p.avatar_cache_key.as_deref())
        .and_then(crate::session::get_avatar_image);

    let toggle_jid = group.parent_jid.clone();
    let toggle_entity = entity.clone();
    let view_all_jid = group.parent_jid.clone();
    let view_all_entity = entity.clone();

    div()
        .w_full()
        .pt(metrics.space_md())
        .border_t_1()
        .border_color(parts::border_subtle(cx))
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        // Community parent header row (rounded-square icon + bold name)
        .child(
            div()
                .id(SharedString::from(format!("comm-hdr-{}", group.parent_jid)))
                .w_full()
                .px(metrics.space_sm())
                .py(metrics.space_xs())
                .rounded(metrics.radius_lg())
                .cursor_pointer()
                .hover(|s| s.bg(theme.list_hover))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .on_click(move |_, _window, cx| {
                    toggle_entity.update(cx, |app, cx| app.toggle_community(&toggle_jid, cx));
                })
                .child(
                    div()
                        .size(layout.avatar_size())
                        .rounded(metrics.radius_lg())
                        .overflow_hidden()
                        .bg(parts::primary_soft(cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .flex_shrink_0()
                        .child(if let Some(src) = parent_avatar_source {
                            gpui::img(src)
                                .size_full()
                                .object_fit(gpui::ObjectFit::Cover)
                                .into_any_element()
                        } else {
                            Icon::new(ProductIcon::Users)
                                .size(metrics.icon())
                                .text_color(theme.primary)
                                .into_any_element()
                        }),
                )
                .child(
                    parts::one_line()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .text_size(metrics.text_body())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child(group.parent_name),
                ),
        )
        // Indented subgroup rows
        .children(group.subgroups.into_iter().take(visible_limit).map(|chat| {
            render_subgroup_row(
                chat,
                selected_jid == Some(chat.jid.as_str()),
                entity.clone(),
                layout,
                metrics,
                cx,
            )
        }))
        // "View all" / "Show less" green action row
        .when(has_more, |el| {
            el.child(
                div()
                    .id(SharedString::from(format!(
                        "comm-viewall-{}",
                        group.parent_jid
                    )))
                    .w_full()
                    .pl(layout.avatar_size() + metrics.space_lg())
                    .py(metrics.space_xs())
                    .cursor_pointer()
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.primary)
                    .child(if expanded { "Show less" } else { "View all" })
                    .on_click(move |_, _window, cx| {
                        view_all_entity
                            .update(cx, |app, cx| app.toggle_community(&view_all_jid, cx));
                    }),
            )
        })
}

fn render_subgroup_row(
    chat: &Arc<Chat>,
    is_selected: bool,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let jid = chat.jid.clone();
    let is_announcements = chat.name.eq_ignore_ascii_case("Announcements");
    let avatar_source = chat
        .avatar_cache_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);
    let time = chat
        .last_message_time
        .as_ref()
        .map(format_list_time)
        .unwrap_or_default();
    let preview = chat
        .last_message
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("You were added")
        .to_string();

    let ground = if is_selected {
        theme.list_active
    } else {
        theme.sidebar
    };
    let sub_avatar_size = layout.avatar_size() * 0.88;

    let leading = if is_announcements && avatar_source.is_none() {
        div()
            .size(sub_avatar_size)
            .rounded(metrics.radius_lg())
            .bg(parts::primary_soft(cx))
            .flex()
            .items_center()
            .justify_center()
            .flex_shrink_0()
            .child(
                Icon::new(ProductIcon::Channels)
                    .size(metrics.icon_small())
                    .text_color(theme.primary),
            )
            .into_any_element()
    } else {
        AvatarNode::new(chat.jid.clone(), &chat.name, sub_avatar_size)
            .group(true)
            .image(avatar_source)
            .on(ground)
            .into_any_element()
    };

    ListRow::new(
        SharedString::from(format!("comm-sub-{}", chat.jid)),
        metrics,
    )
    .height(layout.chat_item_height() * 0.92)
    .selected(is_selected)
    .selection_bar(true)
    .radius(RadiusRole::Lg)
    .indent(metrics.space_lg())
    .leading(leading)
    .body(
        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .child(
                div()
                    .w_full()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(metrics.space_xs())
                    .child(
                        parts::one_line()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .text_size(metrics.text_body())
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .text_color(theme.foreground)
                            .child(chat.name.clone()),
                    )
                    .when(!time.is_empty(), |el| {
                        el.child(
                            div()
                                .flex_shrink_0()
                                .text_size(metrics.text_micro())
                                .text_color(parts::subtle(cx))
                                .child(time),
                        )
                    }),
            )
            .child(
                parts::one_line()
                    .text_size(metrics.text_small())
                    .text_color(parts::subtle(cx))
                    .child(preview),
            ),
    )
    .on_click(move |_, window, cx| {
        entity.update(cx, |app, cx| {
            app.select_chat(jid.clone(), ChatOpen::ToCompose, window, cx);
        });
    })
}

fn render_new_community_view(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let back_entity = entity.clone();
    let submit_entity = entity.clone();
    let busy = app.is_new_community_busy();
    let name_input = app.new_community_name_input().cloned();
    let desc_input = app.new_community_desc_input().cloned();
    let can_submit = !busy
        && name_input
            .as_ref()
            .is_some_and(|input| !input.read(cx).value().trim().is_empty());

    div()
        .size_full()
        .flex()
        .flex_col()
        .bg(theme.sidebar)
        .child(
            div()
                .h(metrics.sidebar_header_height())
                .w_full()
                .px(metrics.space_lg())
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .border_b_1()
                .border_color(parts::border_subtle(cx))
                .child(
                    parts::icon_button(
                        "new-community-back",
                        Icon::new(IconName::ArrowLeft),
                        "Back",
                        layout.icon_button_size(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_new_community(cx));
                    }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("New community"),
                ),
        )
        .child(
            div()
                .flex_1()
                .px(metrics.space_xxl())
                .py(metrics.space_xxxl())
                .flex()
                .flex_col()
                .items_center()
                .justify_between()
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_lg())
                        .text_center()
                        .child(
                            div()
                                .size(metrics.icon_button() * 2.4)
                                .rounded_full()
                                .bg(parts::primary_soft(cx))
                                .border_1()
                                .border_color(theme.primary)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(ProductIcon::Users)
                                        .size(metrics.icon() * 2.0)
                                        .text_color(theme.primary),
                                ),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_heading())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.foreground)
                                .child("Create a new community"),
                        )
                        .child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .child(
                                    "Bring together a neighborhood, school or more. Create topic-based groups for members and easily send them admin announcements.",
                                ),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .children(
                            name_input.map(|input| Input::new(&input).w_full().disabled(busy)),
                        )
                        .children(
                            desc_input.map(|input| Input::new(&input).w_full().disabled(busy)),
                        )
                        .child(
                            ActionButton::new("new-community-create")
                                .primary()
                                .label(if busy { "Creating…" } else { "Create community" })
                                .disabled(!can_submit)
                                .on_click(move |_, _window, cx| {
                                    submit_entity
                                        .update(cx, |app, cx| app.submit_new_community(cx));
                                }),
                        ),
                ),
        )
}

/// Empty stage shown when `Destination::Communities` is active and no subgroup is selected.
pub fn render_communities_empty_stage(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .flex()
        .flex_col()
        .bg(cx.theme().background)
        .child(
            CenteredStage::new(metrics)
                .id("communities-empty-stage")
                .surface(SurfaceRole::Background)
                .padding(SpacingScale::Xxxl)
                .gap(SpacingScale::Xl)
                .child(
                    EmptyState::new("Create communities")
                        .icon(ProductIcon::Users)
                        .description(
                            "Bring members together in topic-based groups and easily send them admin announcements.",
                        ),
                ),
        )
        .child(
            div()
                .w_full()
                .pb(metrics.space_xl())
                .flex()
                .items_center()
                .justify_center()
                .gap(metrics.space_xs())
                .child(
                    Icon::new(ProductIcon::Lock)
                        .size(metrics.icon_small())
                        .text_color(parts::subtle(cx)),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child("Your personal messages in communities are end-to-end encrypted"),
                ),
        )
}

fn group_communities(app: &WhatsAppApp) -> Vec<CommunityGroup<'_>> {
    use std::collections::HashMap;

    let mut parents: HashMap<&str, &Arc<Chat>> = HashMap::new();
    let mut subgroups_by_parent: HashMap<String, Vec<&Arc<Chat>>> = HashMap::new();
    let mut parent_order: Vec<String> = Vec::new();

    for chat in app.all_chats() {
        match &chat.group_hierarchy {
            Some(GroupHierarchy::Community) => {
                parents.insert(chat.jid.as_str(), chat);
                if !subgroups_by_parent.contains_key(&chat.jid) {
                    subgroups_by_parent.insert(chat.jid.clone(), Vec::new());
                    parent_order.push(chat.jid.clone());
                }
            }
            Some(GroupHierarchy::Subgroup { parent_jid, .. }) => {
                let entry = subgroups_by_parent
                    .entry(parent_jid.clone())
                    .or_insert_with(|| {
                        parent_order.push(parent_jid.clone());
                        Vec::new()
                    });
                entry.push(chat);
            }
            None | Some(GroupHierarchy::Standalone) => {}
        }
    }

    parent_order
        .into_iter()
        .map(|parent_jid| {
            let parent = parents.get(parent_jid.as_str()).copied();
            let parent_name = parent
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "Community".to_string());
            let mut subgroups = subgroups_by_parent.remove(&parent_jid).unwrap_or_default();
            // Put Announcements first, then sort by most recent message time.
            subgroups.sort_by(|a, b| {
                let a_ann = a.name.eq_ignore_ascii_case("Announcements");
                let b_ann = b.name.eq_ignore_ascii_case("Announcements");
                b_ann
                    .cmp(&a_ann)
                    .then_with(|| b.last_message_time.cmp(&a.last_message_time))
            });
            CommunityGroup {
                parent,
                parent_jid,
                parent_name,
                subgroups,
            }
        })
        .collect()
}
