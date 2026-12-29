//! Universal Content control primitives (`ListRow`, `ActionButton`,
//! `IconButton`, `SearchField`, `SelectionCheckbox`, `ToggleRow`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Entity, Focusable as _, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::input::{Input, InputState};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
};

use crate::theme::{ActiveProductTheme as _, Metrics};

use crate::ui::layers::{LayerNode, LayerTier};
use crate::ui::modifiers::{RadiusRole, SurfaceRole};
use crate::ui::motion::toggle_switch;
use crate::ui::parts;

type ClickFn = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Interactive list row (`ParentElement + RenderOnce`) with leading selection bar,
/// leading media/avatar slot, `DetailStack` body, trailing metadata/action slot,
/// and theme hover/active states. Never wrapped in `Page` or `Detail` transitions.
#[derive(IntoElement)]
pub struct ListRow {
    id: ElementId,
    metrics: Metrics,
    height: Option<Pixels>,
    min_height: Option<Pixels>,
    selected: bool,
    selection_bar: bool,
    leading: Option<AnyElement>,
    body: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    indent: Pixels,
    padding_x: Option<Pixels>,
    radius: RadiusRole,
    surface: Option<SurfaceRole>,
    disabled: bool,
    on_click: Option<ClickFn>,
    selector: Option<SharedString>,
}

impl LayerNode for ListRow {
    const TIER: LayerTier = LayerTier::Content;
}

impl ListRow {
    pub fn new(id: impl Into<ElementId>, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            metrics,
            height: None,
            min_height: None,
            selected: false,
            selection_bar: true,
            leading: None,
            body: None,
            trailing: Vec::new(),
            indent: Pixels::ZERO,
            padding_x: None,
            radius: RadiusRole::Lg,
            surface: None,
            disabled: false,
            on_click: None,
            selector: None,
        }
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height.max(Pixels::ZERO));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn min_height(mut self, min_height: Pixels) -> Self {
        self.min_height = Some(min_height.max(Pixels::ZERO));
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn selection_bar(mut self, enabled: bool) -> Self {
        self.selection_bar = enabled;
        self
    }

    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self
    }

    pub fn indent(mut self, indent: Pixels) -> Self {
        self.indent = indent.max(Pixels::ZERO);
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn padding_x(mut self, padding_x: Pixels) -> Self {
        self.padding_x = Some(padding_x.max(Pixels::ZERO));
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = Some(surface);
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }

    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn is_selected(&self) -> bool {
        self.selected
    }
}

impl ParentElement for ListRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for ListRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let pad_x = self
            .padding_x
            .unwrap_or_else(|| metrics.chat_row_padding_x());
        let hover = theme.list_hover;
        let selector = self.selector;

        div()
            .id(self.id)
            .when_some(selector, |el, s| el.debug_selector(move || s.to_string()))
            .w_full()
            .when_some(self.height, |el, h| el.h(h))
            .when_some(self.min_height, |el, h| el.min_h(h))
            .flex()
            .items_center()
            .gap(metrics.space_lg())
            .px(pad_x)
            .when(self.indent > Pixels::ZERO, |el| el.pl(pad_x + self.indent))
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&metrics)),
            })
            .relative()
            .when(self.selected, |el| el.bg(theme.list_active))
            .when(!self.selected, |el| {
                el.when_some(self.surface, |el, s| el.bg(s.bg(cx)))
                    .when(!self.disabled, |el| el.hover(move |s| s.bg(hover)))
            })
            .when(self.disabled, |el| el.opacity(0.5))
            .when(self.selected && self.selection_bar, |el| {
                el.child(
                    div()
                        .absolute()
                        .left_0()
                        .top(metrics.space_lg())
                        .bottom(metrics.space_lg())
                        .w(metrics.selection_bar_width())
                        .rounded_r(metrics.selection_bar_width())
                        .bg(theme.primary),
                )
            })
            .when(!self.disabled, |el| {
                el.when_some(self.on_click, |el, cb| {
                    el.cursor_pointer()
                        .on_click(move |ev, window, cx| cb(ev, window, cx))
                })
            })
            .children(self.leading)
            .when_some(self.body, |el, body| {
                el.child(parts::detail_stack().child(body))
            })
            .when(!self.trailing.is_empty(), |el| {
                el.child(
                    div()
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .children(self.trailing),
                )
            })
    }
}

/// Visual tone for [`ActionButton`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonTone {
    #[default]
    Ghost,
    Primary,
    Secondary,
    Outline,
    Danger,
}

/// Universal action button wrapping `gpui_component::Button` with theme variants,
/// cursor-anchored [`parts::smart_tooltip`], and `ParentElement` support.
#[derive(IntoElement)]
pub struct ActionButton {
    id: ElementId,
    tone: ButtonTone,
    icon: Option<Icon>,
    label: Option<SharedString>,
    tooltip: Option<SharedString>,
    disabled: bool,
    selected: bool,
    small: bool,
    size: Option<Pixels>,
    on_click: Option<ClickFn>,
    children: Vec<AnyElement>,
}

impl LayerNode for ActionButton {
    const TIER: LayerTier = LayerTier::Content;
}

impl ActionButton {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            tone: ButtonTone::Ghost,
            icon: None,
            label: None,
            tooltip: None,
            disabled: false,
            selected: false,
            small: false,
            size: None,
            on_click: None,
            children: Vec::new(),
        }
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn tone(mut self, tone: ButtonTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn primary(mut self) -> Self {
        self.tone = ButtonTone::Primary;
        self
    }

    pub fn secondary(mut self) -> Self {
        self.tone = ButtonTone::Secondary;
        self
    }

    pub fn outline(mut self) -> Self {
        self.tone = ButtonTone::Outline;
        self
    }

    pub fn danger(mut self) -> Self {
        self.tone = ButtonTone::Danger;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.tone = ButtonTone::Ghost;
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn small(mut self, small: bool) -> Self {
        self.small = small;
        self
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = Some(size.max(Pixels::ZERO));
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl ParentElement for ActionButton {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ActionButton {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let tip_id = SharedString::from(format!("{}-tip", self.id));
        let btn = Button::new(self.id);
        let btn = match self.tone {
            ButtonTone::Ghost => btn.ghost(),
            ButtonTone::Primary => btn.primary(),
            ButtonTone::Secondary => btn,
            ButtonTone::Outline => btn.outline(),
            ButtonTone::Danger => btn.danger(),
        };
        let btn = btn
            .when_some(self.icon, |b, icon| b.icon(icon))
            .when_some(self.label, |b, label| b.label(label))
            .when(self.small, |b| b.small())
            .when_some(self.size, |b, s| b.w(s).h(s))
            .selected(self.selected)
            .disabled(self.disabled)
            .when(!self.disabled, |b| {
                b.cursor_pointer().when_some(self.on_click, |b, cb| {
                    b.on_click(move |ev, window, cx| cb(ev, window, cx))
                })
            })
            .children(self.children);

        match self.tooltip {
            Some(tip) => div()
                .id(tip_id)
                .flex_shrink_0()
                .tooltip(move |window, cx| parts::smart_tooltip(tip.clone(), window, cx))
                .child(btn)
                .into_any_element(),
            None => btn.into_any_element(),
        }
    }
}

/// Canonical circular/rounded icon button with uniform hover, active state,
/// `Metrics` sizing, and cursor-anchored [`parts::smart_tooltip`].
#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    content: AnyElement,
    size: Pixels,
    radius: RadiusRole,
    active: bool,
    disabled: bool,
    tooltip: Option<SharedString>,
    stop_propagation: bool,
    selector: Option<SharedString>,
    on_click: Option<ClickFn>,
}

impl LayerNode for IconButton {
    const TIER: LayerTier = LayerTier::Content;
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: impl IntoElement, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            content: icon.into_any_element(),
            size: metrics.icon_button(),
            radius: RadiusRole::Full,
            active: false,
            disabled: false,
            tooltip: None,
            stop_propagation: false,
            selector: None,
            on_click: None,
        }
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size.max(Pixels::ZERO);
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn tooltip(mut self, tooltip: impl Into<SharedString>) -> Self {
        self.tooltip = Some(tooltip.into());
        self
    }

    pub fn stop_propagation(mut self, enabled: bool) -> Self {
        self.stop_propagation = enabled;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let hover_bg = theme.list_hover;
        let active_bg = theme.list_hover;
        let stop = self.stop_propagation;
        let selector = self.selector;

        div()
            .id(self.id)
            .when_some(selector, |el, s| el.debug_selector(move || s.to_string()))
            .flex_shrink_0()
            .size(self.size)
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&metrics)),
            })
            .flex()
            .items_center()
            .justify_center()
            .when(self.active, |el| el.bg(active_bg))
            .when(self.disabled, |el| el.opacity(0.45))
            .when(!self.disabled, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .when_some(self.on_click, |el, cb| {
                        el.on_click(move |ev, window, cx| {
                            if stop {
                                cx.stop_propagation();
                            }
                            cb(ev, window, cx);
                        })
                    })
            })
            .when_some(self.tooltip, |el, tip| {
                el.tooltip(move |window, cx| parts::smart_tooltip(tip.clone(), window, cx))
            })
            .child(self.content)
    }
}

/// Canonical pill search input with focus-aware ring, leading search icon, and
/// optional clean/clear control.
#[derive(IntoElement)]
pub struct SearchField {
    input: Entity<InputState>,
    metrics: Metrics,
    cleanable: bool,
    primary_focus: bool,
    max_width: Option<Pixels>,
    clear_id: Option<ElementId>,
    on_clear: Option<ClickFn>,
    trailing: Option<AnyElement>,
}

impl LayerNode for SearchField {
    const TIER: LayerTier = LayerTier::Content;
}

impl SearchField {
    pub fn new(input: Entity<InputState>, metrics: Metrics) -> Self {
        Self {
            input,
            metrics,
            cleanable: true,
            primary_focus: false,
            max_width: None,
            clear_id: None,
            on_clear: None,
            trailing: None,
        }
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn cleanable(mut self, cleanable: bool) -> Self {
        self.cleanable = cleanable;
        self
    }

    pub fn primary_focus(mut self, enabled: bool) -> Self {
        self.primary_focus = enabled;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width.max(Pixels::ZERO));
        self
    }

    pub fn on_clear(
        mut self,
        id: impl Into<ElementId>,
        f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.clear_id = Some(id.into());
        self.on_clear = Some(Rc::new(f));
        self.cleanable = false;
        self
    }
}

impl RenderOnce for SearchField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let theme = cx.theme();
        let metrics = self.metrics;
        let focus_color = theme.primary;

        div()
            .h(metrics.search_field_height())
            .w_full()
            .when_some(self.max_width, |el, w| el.max_w(w))
            .px(metrics.space_md())
            .rounded_full()
            .bg(cx.product().input())
            .when(self.primary_focus && is_focused, |el| {
                el.border_2().border_color(focus_color)
            })
            .when(!(self.primary_focus && is_focused), |el| {
                el.border_1().border_color(if is_focused {
                    focus_color
                } else {
                    parts::border_subtle(cx)
                })
            })
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                Icon::new(IconName::Search)
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(if is_focused {
                        theme.primary
                    } else {
                        parts::subtle(cx)
                    }),
            )
            .child(
                div().flex_1().min_w(Pixels::ZERO).child(
                    Input::new(&self.input)
                        .appearance(false)
                        .cleanable(self.cleanable),
                ),
            )
            .when_some(self.on_clear.zip(self.clear_id), |el, (on_clear, cid)| {
                el.child(
                    div()
                        .id(cid)
                        .flex_shrink_0()
                        .cursor_pointer()
                        .p(metrics.space_xxs())
                        .rounded_full()
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |ev, window, cx| on_clear(ev, window, cx))
                        .child(
                            Icon::new(IconName::Close)
                                .size(metrics.icon_small())
                                .text_color(parts::subtle(cx)),
                        ),
                )
            })
            .children(self.trailing)
    }
}

/// Universal multi-select checkbox sized from [`Metrics`].
#[derive(IntoElement)]
pub struct SelectionCheckbox {
    id: Option<ElementId>,
    checked: bool,
    size: Pixels,
    metrics: Metrics,
    on_scrim: bool,
    on_click: Option<ClickFn>,
}

impl LayerNode for SelectionCheckbox {
    const TIER: LayerTier = LayerTier::Content;
}

impl SelectionCheckbox {
    #[allow(dead_code, reason = "universal builder API")]
    pub fn new(id: impl Into<ElementId>, checked: bool, metrics: Metrics) -> Self {
        Self {
            id: Some(id.into()),
            checked,
            size: metrics.checkbox_size(),
            metrics,
            on_scrim: false,
            on_click: None,
        }
    }

    pub fn indicator(checked: bool, metrics: Metrics) -> Self {
        Self {
            id: None,
            checked,
            size: metrics.checkbox_size(),
            metrics,
            on_scrim: false,
            on_click: None,
        }
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size.max(Pixels::ZERO);
        self
    }

    pub fn on_scrim(mut self, on_scrim: bool) -> Self {
        self.on_scrim = on_scrim;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn on_click(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(f));
        self
    }
}

impl RenderOnce for SelectionCheckbox {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let check_size = (self.size * 0.66).max(metrics.icon_micro());
        let unchecked_border = if self.on_scrim {
            parts::on_scrim(cx).opacity(0.9)
        } else {
            parts::subtle(cx)
        };
        let unchecked_bg = if self.on_scrim {
            parts::scrim(cx).opacity(0.42)
        } else {
            theme.background.opacity(0.0)
        };

        let box_el = div()
            .flex_shrink_0()
            .size(self.size)
            .rounded(metrics.radius_bubble_tail())
            .border_1()
            .flex()
            .items_center()
            .justify_center()
            .map(|el| {
                if self.checked {
                    el.bg(theme.primary).border_color(theme.primary).child(
                        Icon::new(IconName::Check)
                            .size(check_size)
                            .text_color(theme.primary_foreground),
                    )
                } else {
                    el.bg(unchecked_bg).border_color(unchecked_border)
                }
            });

        match (self.id, self.on_click) {
            (Some(id), Some(cb)) => box_el
                .id(id)
                .cursor_pointer()
                .on_click(move |ev, window, cx| cb(ev, window, cx))
                .into_any_element(),
            (Some(id), None) => box_el.id(id).into_any_element(),
            _ => box_el.into_any_element(),
        }
    }
}

/// Label + optional description paired with the universal `120ms` toggle switch.
#[derive(IntoElement)]
pub struct ToggleRow {
    id: ElementId,
    label: SharedString,
    description: Option<SharedString>,
    checked: bool,
    disabled: bool,
    metrics: Metrics,
    on_toggle: Option<ClickFn>,
    extra: Vec<AnyElement>,
}

impl LayerNode for ToggleRow {
    const TIER: LayerTier = LayerTier::Content;
}

impl ToggleRow {
    pub fn new(
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        checked: bool,
        metrics: Metrics,
    ) -> Self {
        Self {
            id: id.into(),
            label: label.into(),
            description: None,
            checked,
            disabled: false,
            metrics,
            on_toggle: None,
            extra: Vec::new(),
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_toggle(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_toggle = Some(Rc::new(f));
        self
    }
}

impl ParentElement for ToggleRow {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra.extend(elements);
    }
}

impl RenderOnce for ToggleRow {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let on_toggle = self.on_toggle;

        div()
            .w_full()
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_lg())
            .py(metrics.space_sm())
            .child(
                parts::detail_stack()
                    .gap(metrics.space_xxs())
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .text_color(theme.foreground)
                            .child(self.label),
                    )
                    .when_some(self.description, |el, desc| {
                        el.child(
                            div()
                                .text_size(metrics.text_small())
                                .text_color(theme.muted_foreground)
                                .child(desc),
                        )
                    }),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .children(self.extra)
                    .child(toggle_switch(
                        self.id,
                        self.checked,
                        self.disabled,
                        metrics,
                        move |ev, window, cx| {
                            if let Some(cb) = &on_toggle {
                                cb(ev, window, cx);
                            }
                        },
                        cx,
                    )),
            )
    }
}
