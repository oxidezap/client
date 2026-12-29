//! Universal navigation primitives (`PageHeader`, `FilterBar`, `filter_chip`,
//! `UnderlineTabBar`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Icon, IconName, Selectable as _};

use crate::theme::Metrics;

use super::controls::IconButton;
use crate::ui::layers::{LayerNode, LayerTier};
use crate::ui::modifiers::{SpacingScale, SurfaceRole};
use crate::ui::parts;

type ClickFn = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Structured page/pane header with leading slot, title/subtitle stack,
/// optional center slot, and trailing action elements (`ParentElement`).
#[derive(IntoElement)]
pub struct PageHeader {
    metrics: Metrics,
    title: SharedString,
    subtitle: Option<SharedString>,
    leading: Option<AnyElement>,
    center: Option<AnyElement>,
    trailing: Vec<AnyElement>,
    bordered: bool,
    surface: SurfaceRole,
    height: Option<Pixels>,
    padding_x: SpacingScale,
}

impl LayerNode for PageHeader {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl PageHeader {
    pub fn new(title: impl Into<SharedString>, metrics: Metrics) -> Self {
        Self {
            metrics,
            title: title.into(),
            subtitle: None,
            leading: None,
            center: None,
            trailing: Vec::new(),
            bordered: false,
            surface: SurfaceRole::Sidebar,
            height: None,
            padding_x: SpacingScale::Lg,
        }
    }

    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    /// Install a canonical circular back arrow button in the leading slot.
    pub fn back_button(
        self,
        id: impl Into<ElementId>,
        tooltip: impl Into<SharedString>,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        let metrics = self.metrics;
        let btn = IconButton::new(
            id,
            Icon::new(IconName::ArrowLeft).size(metrics.icon()),
            metrics,
        )
        .tooltip(tooltip)
        .on_click(on_click);
        self.leading(btn)
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn center(mut self, center: impl IntoElement) -> Self {
        self.center = Some(center.into_any_element());
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self
    }

    pub fn bordered(mut self, enabled: bool) -> Self {
        self.bordered = enabled;
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height.max(Pixels::ZERO));
        self
    }

    pub fn padding_x(mut self, padding_x: SpacingScale) -> Self {
        self.padding_x = padding_x;
        self
    }
}

impl ParentElement for PageHeader {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.trailing.extend(elements);
    }
}

impl RenderOnce for PageHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let px_val = self.padding_x.resolve(&metrics);
        let is_standalone = self.subtitle.is_none();
        let has_center = self.center.is_some();

        let title_col = parts::detail_stack()
            .gap(metrics.space_xxs())
            .child(
                parts::one_line()
                    .text_size(if is_standalone {
                        metrics.text_title()
                    } else {
                        metrics.text_strong()
                    })
                    .line_height(if is_standalone {
                        metrics.line_height_title()
                    } else {
                        metrics.line_height_heading()
                    })
                    .font_weight(if is_standalone {
                        FontWeight::NORMAL
                    } else {
                        FontWeight::SEMIBOLD
                    })
                    .text_color(theme.foreground)
                    .child(self.title),
            )
            .when_some(self.subtitle, |el, sub| {
                el.child(
                    parts::one_line()
                        .text_size(metrics.text_small())
                        .text_color(theme.muted_foreground)
                        .child(sub),
                )
            });

        let left = div()
            .when(has_center, |el| el.flex_shrink_0())
            .when(!has_center, |el| el.flex_1().min_w(Pixels::ZERO))
            .flex()
            .items_center()
            .gap(metrics.space_md())
            .children(self.leading)
            .child(title_col);

        div()
            .flex_shrink_0()
            .w_full()
            .when_some(self.height, |el, h| el.h(h))
            .when(self.height.is_none(), |el| el.py(metrics.space_md()))
            .px(px_val)
            .bg(self.surface.bg(cx))
            .when(self.bordered, |el| {
                el.border_b_1().border_color(parts::border_subtle(cx))
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(left)
            .when_some(self.center, |el, center| {
                el.child(
                    div()
                        .flex_1()
                        .h_full()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(center),
                )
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

/// Wrapping horizontal bar for filter chips (`ParentElement`).
#[derive(IntoElement)]
pub struct FilterBar {
    metrics: Metrics,
    gap: SpacingScale,
    padding_x: SpacingScale,
    padding_bottom: SpacingScale,
    children: Vec<AnyElement>,
}

impl LayerNode for FilterBar {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl FilterBar {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            gap: SpacingScale::Sm,
            padding_x: SpacingScale::Lg,
            padding_bottom: SpacingScale::Md,
            children: Vec::new(),
        }
    }

    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn padding_x(mut self, padding_x: SpacingScale) -> Self {
        self.padding_x = padding_x;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn padding_bottom(mut self, padding_bottom: SpacingScale) -> Self {
        self.padding_bottom = padding_bottom;
        self
    }
}

impl ParentElement for FilterBar {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for FilterBar {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        div()
            .w_full()
            .flex_shrink_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(self.gap.resolve(&self.metrics))
            .px(self.padding_x.resolve(&self.metrics))
            .pb(self.padding_bottom.resolve(&self.metrics))
            .children(self.children)
    }
}

/// Pill filter button with keyboard focus & optional counter.
pub fn filter_chip<I, L, F>(
    id: I,
    label: L,
    count: Option<usize>,
    selected: bool,
    metrics: Metrics,
    on_click: F,
    cx: &App,
) -> impl IntoElement + use<I, L, F>
where
    I: Into<ElementId>,
    L: Into<SharedString>,
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let theme = cx.theme();
    let primary = theme.primary;

    Button::new(id)
        .ghost()
        .selected(selected)
        .h(metrics.filter_chip_height())
        .px(metrics.space_lg())
        .rounded_full()
        .border_1()
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .flex_shrink_0()
        .text_size(metrics.text_small())
        .map(|el| {
            if selected {
                el.bg(parts::primary_soft(cx))
                    .border_color(primary.opacity(0.50))
                    .text_color(primary)
                    .font_weight(FontWeight::SEMIBOLD)
            } else {
                el.bg(theme.secondary)
                    .border_color(parts::border_subtle(cx))
                    .text_color(theme.muted_foreground)
                    .font_weight(FontWeight::MEDIUM)
            }
        })
        .child(label.into())
        .children(count.filter(|c| *c > 0).map(|count| {
            div()
                .font_family(theme.mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(if selected { primary } else { parts::subtle(cx) })
                .child(count.to_string())
        }))
        .cursor_pointer()
        .on_click(on_click)
}

struct UnderlineTab {
    id: ElementId,
    label: SharedString,
    active: bool,
    on_click: ClickFn,
}

/// Horizontal underline tab strip with consistent active indicator and typography.
#[derive(IntoElement)]
pub struct UnderlineTabBar {
    metrics: Metrics,
    gap: SpacingScale,
    full_height: bool,
    tabs: Vec<UnderlineTab>,
}

impl LayerNode for UnderlineTabBar {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl UnderlineTabBar {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            gap: SpacingScale::Lg,
            full_height: true,
            tabs: Vec::new(),
        }
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn full_height(mut self, full_height: bool) -> Self {
        self.full_height = full_height;
        self
    }

    pub fn tab(
        mut self,
        id: impl Into<ElementId>,
        label: impl Into<SharedString>,
        active: bool,
        on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.tabs.push(UnderlineTab {
            id: id.into(),
            label: label.into(),
            active,
            on_click: Rc::new(on_click),
        });
        self
    }
}

impl RenderOnce for UnderlineTabBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let full_height = self.full_height;

        div()
            .flex()
            .items_center()
            .when(full_height, |el| el.h_full())
            .gap(self.gap.resolve(&metrics))
            .children(self.tabs.into_iter().map(|tab| {
                let on_click = tab.on_click;
                div()
                    .id(tab.id)
                    .relative()
                    .when(full_height, |el| el.h_full())
                    .px(metrics.space_sm())
                    .py(metrics.space_xs())
                    .flex()
                    .items_center()
                    .justify_center()
                    .cursor_pointer()
                    .text_size(metrics.text_small())
                    .font_weight(if tab.active {
                        FontWeight::SEMIBOLD
                    } else {
                        FontWeight::MEDIUM
                    })
                    .text_color(if tab.active {
                        theme.foreground
                    } else {
                        parts::subtle(cx)
                    })
                    .hover(|s| s.text_color(theme.foreground))
                    .on_click(move |ev, window, cx| on_click(ev, window, cx))
                    .child(tab.label)
                    .when(tab.active, |el| {
                        el.child(
                            div()
                                .absolute()
                                .bottom_0()
                                .left_0()
                                .right_0()
                                .h(metrics.bar_thin())
                                .rounded_full()
                                .bg(theme.primary),
                        )
                    })
            }))
    }
}
