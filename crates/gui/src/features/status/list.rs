//! Status sidebar: mine at the top, recent contacts below.

use std::{cell::RefCell, rc::Rc};

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, Size, div, size};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::scroll::Scrollbar;
use gpui_component::{IconName, Selectable as _};
use gpui_component::{VirtualListScrollHandle, v_virtual_list};
use oxidezap_core::{StatusAuthor, StatusFeed};

use super::status_ring;
use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, EmptyState, PageHeader, Panel, ProductIcon, ResponsiveLayout, SpacingScale,
    SurfaceRole, parts,
};
use crate::utils::format_status_time;

pub struct StatusListProps {
    pub feed: StatusFeed,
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
        let can_load_more = props.can_load_more;
        let paging_entity = entity.clone();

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
                )
                .when(can_load_more, |el| {
                    el.child(
                        ActionButton::new("status-load-more")
                            .ghost()
                            .label(crate::tr!(LoadMoreUpdates))
                            .on_click(move |_, _, cx| {
                                paging_entity.update(cx, |app, cx| app.load_more_status(cx));
                            }),
                    )
                }),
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
    let content_height = layout.chat_item_height() * (authors as f32 + 1.)
        + metrics.space_sm()
        + metrics.space_lg() * 2.
        + section_height(metrics);
    let long_list =
        authors > 0 && content_height > layout.viewport().height - metrics.sidebar_header_height();
    if eager || !long_list {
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
                    .child(render_mine(&props, entity.clone(), layout, long_list, cx))
                    .children(render_recent(&props, entity, layout, cx)),
            )
            .into_any_element();
    }
    let sizes = status_row_sizes(props.feed.authors().len(), layout);
    let scroll = VirtualListScrollHandle::from(props.scroll.clone());
    let rows_entity = entity.clone();
    v_virtual_list(entity, "status-list", sizes, move |_, range, _, cx| {
        range
            .map(|ix| {
                let row = match ix {
                    0 => render_mine(&props, rows_entity.clone(), layout, true, cx)
                        .into_any_element(),
                    1 => section_label(crate::tr!(Recent), metrics, cx).into_any_element(),
                    _ => {
                        let author = &props.feed.authors()[ix - 2];
                        render_author_row(
                            author,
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
                    .when(ix == props.feed.authors().len() + 1, |el| {
                        el.pb(metrics.space_lg())
                    })
                    .child(row)
            })
            .collect()
    })
    .track_scroll(&scroll)
    .size_full()
    .into_any_element()
}

fn section_height(metrics: Metrics) -> Pixels {
    metrics.text_meta() * 1.5 + metrics.space_sm()
}

fn status_row_sizes(authors: usize, layout: ResponsiveLayout) -> Rc<Vec<Size<Pixels>>> {
    type Cached = (usize, Pixels, Metrics, Rc<Vec<Size<Pixels>>>);
    thread_local! { static SIZES: RefCell<Option<Cached>> = const { RefCell::new(None) }; }
    let width = layout.sidebar_width();
    let metrics = *layout.metrics();
    SIZES.with(|held| {
        let mut held = held.borrow_mut();
        if let Some((count, old_width, old_metrics, sizes)) = held.as_ref()
            && *count == authors
            && *old_width == width
            && *old_metrics == metrics
        {
            return Rc::clone(sizes);
        }
        let mut sizes = vec![size(width, layout.chat_item_height()); authors + 2];
        sizes[0].height += metrics.space_sm() + metrics.space_lg();
        sizes[1].height = section_height(metrics);
        sizes[authors + 1].height += metrics.space_lg();
        let sizes = Rc::new(sizes);
        *held = Some((authors, width, metrics, Rc::clone(&sizes)));
        sizes
    })
}

fn render_title_bar(
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let can_post = entity.read(cx).can_send();

    PageHeader::new(crate::tr!(Status), metrics)
        .surface(SurfaceRole::Sidebar)
        .height(metrics.sidebar_header_height())
        .padding_x(SpacingScale::Xl)
        .bordered(true)
        .trailing(
            ActionButton::new("status-add")
                .ghost()
                .icon(IconName::Plus)
                .tooltip(crate::tr!(AddStatus))
                .disabled(!can_post)
                .on_click(move |_, window, cx| {
                    entity.update(cx, |app, cx| app.begin_status_post(window, cx));
                }),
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
    let subtitle: SharedString = match mine {
        Some(author) => format!(
            "{} · {}",
            update_count(author.count()),
            format_status_time(&author.latest)
        )
        .into(),
        None => crate::tr!(NoStatusUpdates).into(),
    };

    div()
        .flex_shrink_0()
        .pt(metrics.space_sm())
        .pb(metrics.space_lg())
        .child(match mine {
            Some(author) => render_author_row(
                author,
                props.selected == StatusSelection::Mine,
                Some(subtitle.clone()),
                entity,
                layout,
                cx,
            )
            .into_any_element(),
            None => render_placeholder_row(
                subtitle,
                metrics,
                bounded.then(|| layout.chat_item_height()),
                cx,
            )
            .into_any_element(),
        })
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
        render_author_row(author, is_selected, None, entity.clone(), layout, cx).into_any_element()
    }));
    rows
}

fn section_label(label: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .h(section_height(metrics))
        .line_height(metrics.text_meta() * 1.5)
        .px(metrics.space_md())
        .pb(metrics.space_sm())
        .text_size(metrics.text_meta())
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(parts::subtle(cx))
        .child(label)
}

fn render_author_row(
    author: &StatusAuthor,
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
    let subtitle: SharedString = subtitle.unwrap_or_else(|| {
        format!(
            "{} · {}",
            update_count(author.count()),
            format_status_time(&author.latest)
        )
        .into()
    });
    let ground = if is_selected {
        cx.theme().list_active
    } else {
        cx.theme().sidebar
    };
    let avatar = layout.avatar_size() - metrics.space_sm();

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
            ground,
            cx,
        ))
        .child(
            parts::detail_stack()
                .gap(metrics.space_xs())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_body())
                        .text_color(cx.theme().foreground)
                        .font_weight(if author.has_unseen() {
                            gpui::FontWeight::SEMIBOLD
                        } else {
                            gpui::FontWeight::MEDIUM
                        })
                        .child(name),
                )
                .child(
                    parts::one_line()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .text_color(if author.has_unseen() {
                            cx.theme().primary
                        } else {
                            parts::subtle(cx)
                        })
                        .child(subtitle),
                ),
        )
}

fn render_placeholder_row(
    subtitle: SharedString,
    metrics: Metrics,
    row_height: Option<Pixels>,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .debug_selector(|| "status-placeholder".into())
        .when_some(row_height, |el, height| el.h(height).overflow_hidden())
        .w_full()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.chat_row_padding_x())
        .py(metrics.space_md())
        .child(
            parts::detail_stack()
                .gap(metrics.space_xs())
                .child(
                    div()
                        .when(row_height.is_some(), |el| {
                            el.whitespace_nowrap().overflow_hidden().text_ellipsis()
                        })
                        .text_size(metrics.text_body())
                        .text_color(cx.theme().foreground)
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .child("My status"),
                )
                .child(
                    div()
                        .when(row_height.is_some(), |el| {
                            el.whitespace_nowrap().overflow_hidden().text_ellipsis()
                        })
                        .text_size(metrics.text_small())
                        .text_color(parts::subtle(cx))
                        .child(subtitle),
                ),
        )
}

fn update_count(count: usize) -> String {
    if count == 1 {
        "1 update".to_string()
    } else {
        format!("{count} updates")
    }
}
