//! Pure GPUI reusable floating overlay searchable dropdown (`DropdownState` + `Dropdown`).
//!
//! Renders its menu inside [`gpui::deferred`] with `.absolute().occlude()` so:
//! - Elements behind it are naturally hidden beneath an opaque elevated panel.
//! - Opening the dropdown never shifts layout or makes its parent scrollable.
//! - Scrolling stays bounded inside the dropdown's own country list.

use std::sync::Arc;

use gpui::{
    App, AppContext as _, BoxShadow, Context, Entity, FontWeight, InteractiveElement as _,
    IntoElement, MouseButton, ParentElement as _, Pixels, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, deferred, div, point,
};

use super::content::{Icon, IconName};
use super::hierarchy::{ContentElement, Relevancy, SurfaceDepth, surface_bg};
use super::input::{TextInput, TextInputState};
use super::motion::Motion;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

/// Single selectable row inside a [`Dropdown`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DropdownItem {
    pub key: SharedString,
    pub label: SharedString,
    pub badge: SharedString,
    pub search_text: String,
}

/// Stateful controller for a reusable floating searchable [`Dropdown`].
pub struct DropdownState {
    open: bool,
    selected_key: SharedString,
    search: Entity<TextInputState>,
    scroll: ScrollHandle,
    open_seq: u64,
}

impl DropdownState {
    pub fn new(
        initial_key: impl Into<SharedString>,
        search_placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| TextInputState::new(search_placeholder, cx));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        Self {
            open: false,
            selected_key: initial_key.into(),
            search,
            scroll: ScrollHandle::new(),
            open_seq: 0,
        }
    }

    #[allow(dead_code)]
    pub fn is_open(&self) -> bool {
        self.open
    }

    pub fn selected_key(&self) -> &SharedString {
        &self.selected_key
    }

    pub fn set_search_placeholder(
        &mut self,
        placeholder: impl Into<SharedString>,
        cx: &mut Context<Self>,
    ) {
        self.search.update(cx, |s, cx| {
            s.set_placeholder(placeholder, cx);
        });
    }

    pub fn toggle(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open = !self.open;
        if self.open {
            self.open_seq = self.open_seq.saturating_add(1);
            self.search.update(cx, |s, cx| {
                s.clear(cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    pub fn select(&mut self, key: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.selected_key = key.into();
        self.open = false;
        self.search.update(cx, |s, cx| s.clear(cx));
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if self.open {
            self.open = false;
            cx.notify();
        }
    }

    pub fn query(&self, cx: &App) -> String {
        self.search.read(cx).value().trim().to_ascii_lowercase()
    }
}

type SelectFn = Box<dyn Fn(SharedString, &mut Window, &mut App) + 'static>;

/// Reusable Tier-4 floating overlay searchable dropdown element.
#[derive(IntoElement)]
pub struct Dropdown {
    id: SharedString,
    state: Entity<DropdownState>,
    items: Arc<[DropdownItem]>,
    leading_icon: Option<IconName>,
    on_select: Option<SelectFn>,
}

impl Dropdown {
    pub fn new(
        id: impl Into<SharedString>,
        state: Entity<DropdownState>,
        items: Arc<[DropdownItem]>,
    ) -> Self {
        Self {
            id: id.into(),
            state,
            items,
            leading_icon: None,
            on_select: None,
        }
    }

    pub fn leading_icon(mut self, icon: IconName) -> Self {
        self.leading_icon = Some(icon);
        self
    }

    #[allow(dead_code)]
    pub fn on_select(
        mut self,
        handler: impl Fn(SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_select = Some(Box::new(handler));
        self
    }
}

impl ContentElement for Dropdown {}

impl RenderOnce for Dropdown {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let (is_open, selected_key, search_entity, scroll, open_seq, query) = {
            let s = self.state.read(cx);
            (
                s.open,
                s.selected_key.clone(),
                s.search.clone(),
                s.scroll.clone(),
                s.open_seq,
                s.query(cx),
            )
        };

        let selected_item = self
            .items
            .iter()
            .find(|item| item.key == selected_key)
            .or_else(|| self.items.first());
        let trigger_label = selected_item
            .map(|i| i.label.clone())
            .unwrap_or_else(|| "".into());
        let trigger_badge = selected_item
            .map(|i| i.badge.clone())
            .unwrap_or_else(|| "".into());

        let toggle_state = self.state.clone();
        let item_state = self.state.clone();
        let close_state = self.state;
        let on_select = self.on_select.map(std::rc::Rc::new);

        let bg = surface_bg(SurfaceDepth::Base, cx);
        let panel_bg = theme.elevated;
        let border = if is_open {
            theme.ring
        } else {
            theme.border_subtle
        };
        let border_hover = theme.border_hover;
        let panel_border = theme.border;
        let hover_bg = theme.list_hover;
        let active_bg = theme.primary_soft;
        let fg = theme.foreground;
        let muted = theme.muted_foreground;
        let accent = theme.primary;
        let mono_family = theme.mono_font_family.clone();
        let list_max_h = metrics.space_xxxl() * 5.2;
        let is_dark = theme.mode.is_dark();
        let pop_shadow_key = theme.scrim.opacity(if is_dark { 0.65 } else { 0.14 });
        let pop_shadow_ambient = theme.scrim.opacity(if is_dark { 0.40 } else { 0.06 });

        let trigger = div()
            .id(self.id.clone())
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .px(metrics.space_lg())
            .py(metrics.space_sm())
            .rounded(theme.radius_md)
            .bg(bg)
            .border_1()
            .border_color(border)
            .cursor_pointer()
            .hover(move |s| s.border_color(border_hover).bg(hover_bg))
            .on_mouse_down(MouseButton::Left, |_, _, cx| {
                cx.stop_propagation();
            })
            .on_click(move |_, window, cx| {
                toggle_state.update(cx, |s, cx| s.toggle(window, cx));
            })
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .children(
                        self.leading_icon
                            .map(|icon| Icon::new(icon).relevancy(Relevancy::Muted)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .text_size(metrics.text_body())
                            .text_color(fg)
                            .font_weight(FontWeight::MEDIUM)
                            .truncate()
                            .child(trigger_label),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        div()
                            .font_family(mono_family.clone())
                            .text_size(metrics.text_meta())
                            .text_color(muted)
                            .child(trigger_badge),
                    )
                    .child(
                        Icon::new(if is_open {
                            IconName::ChevronUp
                        } else {
                            IconName::ChevronDown
                        })
                        .relevancy(Relevancy::Muted),
                    ),
            );

        let overlay = is_open.then(|| {
            let filtered: Vec<DropdownItem> = self
                .items
                .iter()
                .filter(|item| query.is_empty() || item.search_text.contains(&query))
                .cloned()
                .collect();

            let list = div()
                .id(SharedString::from(format!("{}-list", self.id)))
                .w_full()
                .max_h(list_max_h)
                .overflow_y_scroll()
                .track_scroll(&scroll)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .children(filtered.into_iter().enumerate().map(|(ix, item)| {
                    let is_selected = item.key == selected_key;
                    let key = item.key.clone();
                    let s_ref = item_state.clone();
                    let cb = on_select.clone();
                    let row_fg = if is_selected { accent } else { fg };
                    let row_bg = if is_selected {
                        active_bg
                    } else {
                        panel_bg.opacity(0.0)
                    };

                    div()
                        .id(SharedString::from(format!("{}-opt-{ix}", self.id)))
                        .w_full()
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_sm)
                        .bg(row_bg)
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_md())
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(move |_, window, cx| {
                            s_ref.update(cx, |s, cx| s.select(key.clone(), cx));
                            if let Some(handler) = &cb {
                                handler(key.clone(), window, cx);
                            }
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_secondary())
                                .font_weight(if is_selected {
                                    FontWeight::SEMIBOLD
                                } else {
                                    FontWeight::NORMAL
                                })
                                .text_color(row_fg)
                                .truncate()
                                .child(item.label),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .font_family(mono_family.clone())
                                .text_size(metrics.text_meta())
                                .text_color(muted)
                                .child(item.badge),
                        )
                }));

            let panel = div()
                .w_full()
                .p(metrics.space_sm())
                .rounded(theme.radius_md)
                .bg(panel_bg)
                .border_1()
                .border_color(panel_border)
                .shadow(vec![
                    BoxShadow {
                        color: pop_shadow_key,
                        offset: point(Pixels::ZERO, metrics.space_sm()),
                        blur_radius: metrics.space_xl(),
                        spread_radius: -metrics.space_xxs(),
                        inset: false,
                    },
                    BoxShadow {
                        color: pop_shadow_ambient,
                        offset: point(Pixels::ZERO, Pixels::ZERO),
                        blur_radius: metrics.space_sm(),
                        spread_radius: Pixels::ZERO,
                        inset: false,
                    },
                ])
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .occlude()
                .on_mouse_down_out(move |_, _, cx| {
                    close_state.update(cx, |s, cx| s.close(cx));
                })
                .child(
                    TextInput::new(
                        SharedString::from(format!("{}-search", self.id)),
                        search_entity,
                    )
                    .kind(crate::widgets::InputKind::Search),
                )
                .child(list);

            deferred(
                div()
                    .absolute()
                    .top_full()
                    .left_0()
                    .right_0()
                    .pt(metrics.space_xs())
                    .child(
                        Motion::pop(
                            SharedString::from(format!("{}-panel-{open_seq}", self.id)),
                            panel,
                        )
                        .full_width(),
                    ),
            )
            .with_priority(10)
        });

        let mut root = div().relative().w_full().child(trigger);
        if let Some(overlay) = overlay {
            root = root.child(overlay);
        }
        root
    }
}
