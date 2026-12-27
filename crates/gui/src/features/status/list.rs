//! Status sidebar matching WhatsApp Desktop: bold header with overflow menu +
//! circled `+`, `My status` & `Add channel status` rows with green `+` badges,
//! clean `Recent` list with segmented arc status rings, and UI font typography.

use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{App, Entity, FontWeight, IntoElement, Pixels, SharedString, Size, div, size};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::scroll::Scrollbar;
use gpui_component::{Disableable as _, Icon, IconName, Selectable as _};
use gpui_component::{VirtualListScrollHandle, v_virtual_list};
use oxidezap_core::{StatusAuthor, StatusFeed};

use super::status_ring;
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, AvatarNode, EmptyState, PageHeader, Panel, ProductIcon, ResponsiveLayout,
    SpacingScale, SurfaceRole, parts,
};
use crate::utils::format_status_time;

pub struct StatusListProps {
    pub feed: StatusFeed,
    pub author_avatars: std::collections::HashMap<String, String>,
    pub self_avatar_key: Option<String>,
    pub can_load_more: bool,
    pub selected: StatusSelection,
    pub scroll: gpui::ScrollHandle,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum StatusSelection {
    #[default]
    None,
    Mine,
    Author(String),
}

impl StatusSelection {
    #[must_use]
    pub fn of(author: Option<&str>) -> Self {
        match author {
            None => Self::None,
            Some("") => Self::Mine,
            Some(jid) => Self::Author(jid.to_string()),
        }
    }

    fn is(&self, jid: &str) -> bool {
        matches!(self, Self::Author(open) if open == jid)
    }
}

pub fn render_status_list(
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    _cx: &App,
) -> impl IntoElement + use<> {
    StatusList {
        props,
        entity,
        layout,
    }
}

#[derive(IntoElement)]
struct StatusList {
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
}

impl gpui::RenderOnce for StatusList {
    fn render(self, window: &mut gpui::Window, cx: &mut App) -> impl IntoElement {
        let Self {
            props,
            entity,
            layout,
        } = self;
        let focus = window
            .use_keyed_state("status-list-focus", cx, |_, cx| {
                cx.focus_handle().tab_stop(false)
            })
            .read(cx)
            .clone();
        let eager = window.last_input_was_keyboard()
            || window.is_a11y_active()
            || focus.contains_focused(window, cx);
        let metrics = *layout.metrics();
        let scroll = props.scroll.clone();

        let mut panel = Panel::new(metrics).surface(SurfaceRole::Sidebar);
        if !layout.is_mobile() {
            panel = panel.width(layout.sidebar_width()).border_right(true);
        }

        panel.child(
            div()
                .id("status-list-focus")
                .track_focus(&focus)
                .flex()
                .flex_col()
                .size_full()
                .min_h(Pixels::ZERO)
                .child(render_title_bar(entity.clone(), metrics, cx))
                .child(
                    div()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .relative()
                        .child(render_rows(props, entity, layout, eager, cx))
                        .child(
                            div()
                                .absolute()
                                .inset_0()
                                .child(Scrollbar::vertical(&scroll)),
                        ),
                ),
        )
    }
}

fn render_rows(
    props: StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    eager: bool,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = *layout.metrics();
    let authors = props.feed.authors().len();
    let can_load_more = props.can_load_more;
    let footer_slot = usize::from(can_load_more);
    let content_height = layout.chat_item_height() * (authors as f32 + 2.0)
        + metrics.space_sm()
        + metrics.space_lg() * 2.
        + section_height(metrics);
    let long_list =
        authors > 0 && content_height > layout.viewport().height - metrics.sidebar_header_height();
    if eager || !long_list {
        let paging_entity = entity.clone();
        return div()
            .id("status-list")
            .size_full()
            .overflow_y_scroll()
            .track_scroll(&props.scroll)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .px(metrics.space_md())
                    .pb(metrics.space_lg())
                    .child(render_mine(&props, entity.clone(), layout, false, cx))
                    .child(render_add_channel_status(entity.clone(), layout, cx))
                    .children(render_recent(&props, entity, layout, cx))
                    .when(can_load_more, |el| {
                        el.child(render_load_more(paging_entity, metrics))
                    }),
            )
            .into_any_element();
    }
    let total_rows = authors + 3 + footer_slot;
    let sizes = status_row_sizes(authors, can_load_more, layout);
    let scroll = VirtualListScrollHandle::from(props.scroll.clone());
    let rows_entity = entity.clone();
    v_virtual_list(entity, "status-list", sizes, move |_, range, _, cx| {
        range
            .map(|ix| {
                let row = match ix {
                    0 => render_mine(&props, rows_entity.clone(), layout, true, cx)
                        .into_any_element(),
                    1 => render_add_channel_status(rows_entity.clone(), layout, cx)
                        .into_any_element(),
                    2 => section_label(crate::tr!(Recent), metrics, cx).into_any_element(),
                    _ if can_load_more && ix == total_rows - 1 => {
                        render_load_more(rows_entity.clone(), metrics).into_any_element()
                    }
                    _ => {
                        let author = &props.feed.authors()[ix - 3];
                        let avatar_key = props.author_avatars.get(&author.jid).map(String::as_str);
                        render_author_row(
                            author,
                            avatar_key,
                            props.selected.is(&author.jid),
                            None,
                            rows_entity.clone(),
                            layout,
                            cx,
                        )
                        .into_any_element()
                    }
                };
                div()
                    .px(metrics.space_md())
                    .when(ix == total_rows - 1, |el| el.pb(metrics.space_lg()))
                    .child(row)
            })
            .collect()
    })
    .track_scroll(&scroll)
    .size_full()
    .into_any_element()
}

fn render_load_more(entity: Entity<WhatsAppApp>, metrics: Metrics) -> impl IntoElement + use<> {
    div().w_full().py(metrics.space_sm()).child(
        ActionButton::new("status-load-more")
            .ghost()
            .label(crate::tr!(LoadMoreUpdates))
            .on_click(move |_, _, cx| {
                entity.update(cx, |app, cx| app.load_more_status(cx));
            }),
    )
}

fn section_height(metrics: Metrics) -> Pixels {
    metrics.text_secondary() * 1.5 + metrics.space_md()
}

fn status_row_sizes(
    authors: usize,
    can_load_more: bool,
    layout: ResponsiveLayout,
) -> Rc<Vec<Size<Pixels>>> {
    type Cached = (usize, bool, Pixels, Metrics, Rc<Vec<Size<Pixels>>>);
    thread_local! { static SIZES: RefCell<Option<Cached>> = const { RefCell::new(None) }; }
    let width = layout.sidebar_width();
    let metrics = *layout.metrics();
    SIZES.with(|held| {
        let mut held = held.borrow_mut();
        if let Some((count, more, old_width, old_metrics, sizes)) = held.as_ref()
            && *count == authors
            && *more == can_load_more
            && *old_width == width
            && *old_metrics == metrics
        {
            return Rc::clone(sizes);
        }
        let footer = usize::from(can_load_more);
        let mut sizes = vec![size(width, layout.chat_item_height()); authors + 3 + footer];
        sizes[0].height += metrics.space_xs();
        sizes[1].height += metrics.space_sm();
        sizes[2].height = section_height(metrics);
        if can_load_more {
            let last = sizes.len() - 1;
            sizes[last].height = metrics.icon_button() + metrics.space_md();
        }
        let last = sizes.len() - 1;
        sizes[last].height += metrics.space_lg();
        let sizes = Rc::new(sizes);
        *held = Some((authors, can_load_more, width, metrics, Rc::clone(&sizes)));
        sizes
    })
}

fn render_title_bar(
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let can_post = entity.read(cx).can_send();
    let menu_entity = entity.clone();
    let add_entity = entity;

    PageHeader::new(crate::tr!(Status), metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(false)
        .trailing(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xxs())
                .child(
                    parts::icon_button(
                        "status-menu",
                        Icon::new(IconName::EllipsisVertical),
                        crate::tr!(More),
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .dropdown_menu(move |menu, _, _| {
                        let e_status = menu_entity.clone();
                        let e_channel = menu_entity.clone();
                        menu.item(
                            PopupMenuItem::new("Add status")
                                .icon(Icon::from(ProductIcon::CirclePlus))
                                .disabled(!can_post)
                                .on_click(move |_, window, cx| {
                                    e_status
                                        .update(cx, |app, cx| app.begin_status_post(window, cx));
                                }),
                        )
                        .item(
                            PopupMenuItem::new("Add channel status")
                                .icon(Icon::from(ProductIcon::Channels))
                                .disabled(!can_post)
                                .on_click(move |_, window, cx| {
                                    e_channel
                                        .update(cx, |app, cx| app.begin_status_post(window, cx));
                                }),
                        )
                    }),
                )
                .child(
                    parts::icon_button(
                        "status-add",
                        Icon::new(ProductIcon::CirclePlus),
                        crate::tr!(AddStatus),
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .disabled(!can_post)
                    .on_click(move |_, window, cx| {
                        add_entity.update(cx, |app, cx| app.begin_status_post(window, cx));
                    }),
                ),
        )
}

fn render_plus_badge(ground: gpui::Hsla, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let badge_sz = (metrics.icon() * 1.05).max(metrics.checkbox_size_sm());
    div()
        .absolute()
        .bottom(-metrics.hairline())
        .right(-metrics.hairline())
        .size(badge_sz)
        .rounded_full()
        .bg(cx.theme().primary)
        .border_2()
        .border_color(ground)
        .flex()
        .items_center()
        .justify_center()
        .child(
            Icon::new(IconName::Plus)
                .size(badge_sz * 0.62)
                .text_color(cx.theme().primary_foreground),
        )
}

fn render_mine(
    props: &StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    bounded: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let mine = props.feed.mine();
    let is_selected = props.selected == StatusSelection::Mine;
    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };
    let avatar_sz = layout.avatar_size() - metrics.space_xs();
    let subtitle: SharedString = match mine {
        Some(author) => format_status_time(&author.latest).into(),
        None => "Click to add status update".into(),
    };
    let avatar_src = props
        .self_avatar_key
        .as_deref()
        .and_then(crate::session::get_avatar_image);
    let avatar = div()
        .relative()
        .flex_shrink_0()
        .size(avatar_sz)
        .child(match mine {
            Some(author) => status_ring(
                "my-status",
                "Me",
                avatar_sz,
                author.count(),
                author.unseen,
                avatar_src,
                ground,
                cx,
            )
            .into_any_element(),
            None => AvatarNode::new("my-status", "Me", avatar_sz)
                .image(avatar_src)
                .on(ground)
                .into_any_element(),
        })
        .child(render_plus_badge(ground, metrics, cx));

    let open_mine = mine.is_some();
    div().flex_shrink_0().pt(metrics.space_xs()).child(
        Button::new("status-mine")
            .debug_selector(|| {
                if open_mine {
                    "status-".into()
                } else {
                    "status-placeholder".into()
                }
            })
            .ghost()
            .selected(is_selected)
            .when(bounded, |el| el.h(layout.chat_item_height()))
            .w_full()
            .h(layout.chat_item_height())
            .flex()
            .items_center()
            .justify_start()
            .gap(metrics.space_lg())
            .px(metrics.chat_row_padding_x())
            .rounded(metrics.radius_lg())
            .when(is_selected, |el| el.bg(cx.theme().list_active))
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                entity.update(cx, |app, cx| {
                    if open_mine {
                        app.open_status(String::new(), cx);
                    } else {
                        app.begin_status_post(window, cx);
                    }
                });
            })
            .child(avatar)
            .child(
                parts::detail_stack()
                    .gap(metrics.space_xxs())
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("My status"),
                    )
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_secondary())
                            .text_color(parts::subtle(cx))
                            .child(subtitle),
                    ),
            ),
    )
}

fn render_add_channel_status(
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let ground = cx.theme().sidebar;
    let avatar_sz = layout.avatar_size() - metrics.space_xs();

    div().flex_shrink_0().pb(metrics.space_sm()).child(
        Button::new("status-add-channel")
            .ghost()
            .w_full()
            .h(layout.chat_item_height())
            .flex()
            .items_center()
            .justify_start()
            .gap(metrics.space_lg())
            .px(metrics.chat_row_padding_x())
            .rounded(metrics.radius_lg())
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                entity.update(cx, |app, cx| app.begin_status_post(window, cx));
            })
            .child(
                div()
                    .relative()
                    .flex_shrink_0()
                    .size(avatar_sz)
                    .rounded_full()
                    .bg(parts::primary_soft(cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        Icon::new(ProductIcon::Channels)
                            .size(metrics.icon() * 1.1)
                            .text_color(cx.theme().primary),
                    )
                    .child(render_plus_badge(ground, metrics, cx)),
            )
            .child(
                parts::detail_stack()
                    .gap(metrics.space_xxs())
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(cx.theme().foreground)
                            .child("Add channel status"),
                    )
                    .child(
                        parts::one_line()
                            .text_size(metrics.text_secondary())
                            .text_color(parts::subtle(cx))
                            .child("Click to add status update"),
                    ),
            ),
    )
}

fn render_recent(
    props: &StatusListProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> Vec<gpui::AnyElement> {
    let metrics = *layout.metrics();
    let authors = props.feed.authors();

    if authors.is_empty() {
        return vec![
            div()
                .pt(metrics.space_xxxl())
                .flex()
                .justify_center()
                .child(
                    EmptyState::new(crate::tr!(NoStatusUpdates))
                        .icon(ProductIcon::CircleDashed)
                        .description(crate::tr!(UpdatesFromYourContactsShowUpHereFor24Hours)),
                )
                .into_any_element(),
        ];
    }

    let mut rows: Vec<gpui::AnyElement> = Vec::with_capacity(authors.len() + 1);
    rows.push(section_label(crate::tr!(Recent), metrics, cx).into_any_element());
    rows.extend(authors.iter().map(|author| {
        let is_selected = props.selected.is(&author.jid);
        let avatar_key = props.author_avatars.get(&author.jid).map(String::as_str);
        render_author_row(
            author,
            avatar_key,
            is_selected,
            None,
            entity.clone(),
            layout,
            cx,
        )
        .into_any_element()
    }));
    rows
}

fn section_label(label: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .h(section_height(metrics))
        .px(metrics.chat_row_padding_x())
        .pt(metrics.space_md())
        .pb(metrics.space_xs())
        .flex()
        .items_center()
        .text_size(metrics.text_secondary())
        .font_weight(FontWeight::MEDIUM)
        .text_color(parts::subtle(cx))
        .child(label)
}

fn render_author_row(
    author: &StatusAuthor,
    avatar_key: Option<&str>,
    is_selected: bool,
    subtitle: Option<SharedString>,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let jid = author.jid.clone();
    let name: SharedString = if author.jid.is_empty() {
        "My status".into()
    } else {
        author.name.clone().into()
    };
    let subtitle: SharedString =
        subtitle.unwrap_or_else(|| format_status_time(&author.latest).into());
    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };
    let avatar = layout.avatar_size() - metrics.space_xs();

    Button::new(SharedString::from(format!("status-{jid}")))
        .debug_selector(|| format!("status-{jid}"))
        .ghost()
        .selected(is_selected)
        .w_full()
        .h(layout.chat_item_height())
        .flex()
        .items_center()
        .justify_start()
        .gap(metrics.space_lg())
        .px(metrics.chat_row_padding_x())
        .rounded(metrics.radius_lg())
        .when(is_selected, |el| el.bg(cx.theme().list_active))
        .cursor_pointer()
        .on_click(move |_, _window, cx| {
            entity.update(cx, |app, cx| app.open_status(jid.clone(), cx));
        })
        .child(status_ring(
            &author.jid,
            &author.name,
            avatar,
            author.count(),
            author.unseen,
            avatar_key.and_then(crate::session::get_avatar_image),
            ground,
            cx,
        ))
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_body())
                        .text_color(cx.theme().foreground)
                        .font_weight(if author.has_unseen() {
                            FontWeight::SEMIBOLD
                        } else {
                            FontWeight::MEDIUM
                        })
                        .child(name),
                )
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(parts::subtle(cx))
                        .child(subtitle),
                ),
        )
}
