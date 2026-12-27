#![allow(dead_code)]
//! Universal customizable SubChild containers and Content(Parent) primitives.
//!
//! Every component resolves dimensions from [`Metrics`] (`Pixels::ZERO`,
//! `metrics.hairline()`) and colours from `cx.theme()` / `cx.product()`.
//! Containers implement `IntoElement + RenderOnce + ParentElement` so views
//! compose cleanly through `Parent -> Child -> SubChild -> Content(Parent)`.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, Hsla, ImageSource, InteractiveElement as _,
    IntoElement, ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, img, linear_color_stop, linear_gradient, prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{
    ActiveTheme as _, Disableable as _, Icon, IconName, Selectable as _, Sizable as _,
};
use oxidezap_core::MessageStatus;

use crate::theme::{ActiveProductTheme as _, Metrics};

use super::layers::{LayerNode, LayerTier};
use super::modifiers::{RadiusRole, SpacingScale, SurfaceRole};
use super::motion::{media_reveal, toggle_switch};
use super::parts;
use super::rich_text::{BubbleText, RichTextTone, render_message_segment_with_tone};
use super::rich_text_selection::MessageSelection;
use super::status_ticks::{bubble_status_ticks, status_ticks};

type ClickFn = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;
type DismissFn = Rc<dyn Fn(u64, &mut App)>;
type ActionFn = Rc<dyn Fn(&mut Window, &mut App)>;

// ============================================================================
// Tier 3 (SubChild) — Composite Containers
// ============================================================================

/// Bordered surface panel container (`ParentElement + RenderOnce`).
#[derive(IntoElement)]
pub struct Panel {
    metrics: Metrics,
    surface: SurfaceRole,
    width: Option<Pixels>,
    padding: SpacingScale,
    gap: SpacingScale,
    radius: RadiusRole,
    border_top: bool,
    border_right: bool,
    border_bottom: bool,
    border_left: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for Panel {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl Panel {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            surface: SurfaceRole::Sidebar,
            width: None,
            padding: SpacingScale::Zero,
            gap: SpacingScale::Zero,
            radius: RadiusRole::None,
            border_top: false,
            border_right: false,
            border_bottom: false,
            border_left: false,
            children: Vec::new(),
        }
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width.max(Pixels::ZERO));
        self
    }

    pub fn padding(mut self, padding: SpacingScale) -> Self {
        self.padding = padding;
        self
    }

    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn border_top(mut self, enabled: bool) -> Self {
        self.border_top = enabled;
        self
    }

    pub fn border_right(mut self, enabled: bool) -> Self {
        self.border_right = enabled;
        self
    }

    pub fn border_bottom(mut self, enabled: bool) -> Self {
        self.border_bottom = enabled;
        self
    }

    pub fn border_left(mut self, enabled: bool) -> Self {
        self.border_left = enabled;
        self
    }
}

impl ParentElement for Panel {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Panel {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let pad = self.padding.resolve(&self.metrics);
        let gap = self.gap.resolve(&self.metrics);
        let base = div()
            .h_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(pad > Pixels::ZERO, |el| el.p(pad))
            .when(gap > Pixels::ZERO, |el| el.gap(gap))
            .when(self.radius != RadiusRole::None, |el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .when(self.border_top, |el| {
                el.border_t_1().border_color(theme.border)
            })
            .when(self.border_right, |el| {
                el.border_r_1().border_color(theme.border)
            })
            .when(self.border_bottom, |el| {
                el.border_b_1().border_color(theme.border)
            })
            .when(self.border_left, |el| {
                el.border_l_1().border_color(theme.border)
            });

        let sized = match self.width {
            Some(w) => base.w(w).flex_shrink_0(),
            None => base.flex_1(),
        };
        sized.children(self.children)
    }
}

/// Structured page/pane header with leading slot, title/subtitle stack, and
/// trailing action elements (`ParentElement`).
#[derive(IntoElement)]
pub struct PageHeader {
    metrics: Metrics,
    title: SharedString,
    subtitle: Option<SharedString>,
    leading: Option<AnyElement>,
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

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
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
                        gpui::FontWeight::BOLD
                    } else {
                        gpui::FontWeight::SEMIBOLD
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
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .children(self.leading)
                    .child(title_col),
            )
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

/// Titled section container (`ParentElement`) with optional subtitle and right-aligned accessory.
#[derive(IntoElement)]
pub struct Section {
    metrics: Metrics,
    title: SharedString,
    subtitle: Option<SharedString>,
    accessory: Option<AnyElement>,
    gap: SpacingScale,
    children: Vec<AnyElement>,
}

impl LayerNode for Section {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl Section {
    pub fn new(title: impl Into<SharedString>, metrics: Metrics) -> Self {
        Self {
            metrics,
            title: title.into(),
            subtitle: None,
            accessory: None,
            gap: SpacingScale::Md,
            children: Vec::new(),
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn accessory(mut self, accessory: impl IntoElement) -> Self {
        self.accessory = Some(accessory.into_any_element());
        self
    }

    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }
}

impl ParentElement for Section {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Section {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;

        let header_left = div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.muted_foreground)
                    .child(self.title),
            )
            .when_some(self.subtitle, |el, sub| {
                el.child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .line_height(metrics.line_height_meta())
                        .text_color(parts::subtle(cx))
                        .child(sub),
                )
            });

        let header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(header_left)
            .children(self.accessory);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(self.gap.resolve(&metrics))
            .child(header)
            .children(self.children)
    }
}

/// Elevated or secondary card container (`ParentElement`).
#[derive(IntoElement)]
pub struct Card {
    metrics: Metrics,
    surface: SurfaceRole,
    padding: SpacingScale,
    gap: SpacingScale,
    radius: RadiusRole,
    bordered: bool,
    elevated: bool,
    interactive: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for Card {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl Card {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            surface: SurfaceRole::Secondary,
            padding: SpacingScale::Lg,
            gap: SpacingScale::Sm,
            radius: RadiusRole::Lg,
            bordered: true,
            elevated: false,
            interactive: false,
            children: Vec::new(),
        }
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn padding(mut self, padding: SpacingScale) -> Self {
        self.padding = padding;
        self
    }

    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    pub fn elevated(mut self, elevated: bool) -> Self {
        self.elevated = elevated;
        if elevated && self.surface == SurfaceRole::Secondary {
            self.surface = SurfaceRole::Elevated;
        }
        self
    }

    pub fn interactive(mut self, interactive: bool) -> Self {
        self.interactive = interactive;
        self
    }
}

impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let pad = self.padding.resolve(&self.metrics);
        let gap = self.gap.resolve(&self.metrics);
        let hover_bg = theme.list_hover;
        let hover_border = theme.ring.opacity(0.45);

        div()
            .w_full()
            .flex()
            .flex_col()
            .when(pad > Pixels::ZERO, |el| el.p(pad))
            .when(gap > Pixels::ZERO, |el| el.gap(gap))
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .when(self.bordered, |el| el.border_1().border_color(theme.border))
            .when(self.elevated, |el| el.shadow_lg())
            .when(self.interactive, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(hover_bg).border_color(hover_border))
            })
            .children(self.children)
    }
}

/// Scrollable vertical or horizontal pane (`ParentElement`).
#[derive(IntoElement)]
pub struct ScrollPane {
    id: ElementId,
    metrics: Metrics,
    surface: SurfaceRole,
    padding: SpacingScale,
    gap: SpacingScale,
    radius: RadiusRole,
    horizontal: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for ScrollPane {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl ScrollPane {
    pub fn new(id: impl Into<ElementId>, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            metrics,
            surface: SurfaceRole::Background,
            padding: SpacingScale::Xl,
            gap: SpacingScale::Xl,
            radius: RadiusRole::None,
            horizontal: false,
            children: Vec::new(),
        }
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn padding(mut self, padding: SpacingScale) -> Self {
        self.padding = padding;
        self
    }

    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn horizontal(mut self, horizontal: bool) -> Self {
        self.horizontal = horizontal;
        self
    }
}

impl ParentElement for ScrollPane {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ScrollPane {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pad = self.padding.resolve(&self.metrics);
        let gap = self.gap.resolve(&self.metrics);
        let bar_id = SharedString::from(format!("scrollpane-handle-{}", self.id));
        let scroll = window
            .use_keyed_state(bar_id, cx, |_, _| gpui::ScrollHandle::new())
            .read(cx)
            .clone();
        let scrollbar = if self.horizontal {
            gpui_component::scroll::Scrollbar::horizontal(&scroll)
        } else {
            gpui_component::scroll::Scrollbar::vertical(&scroll)
        };

        div()
            .relative()
            .flex_1()
            .h_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .child(
                div()
                    .id(self.id)
                    .size_full()
                    .track_scroll(&scroll)
                    .when(self.horizontal, |el| el.overflow_x_scroll())
                    .when(!self.horizontal, |el| el.overflow_y_scroll())
                    .when(pad > Pixels::ZERO, |el| el.p(pad))
                    .bg(self.surface.bg(cx))
                    .text_color(self.surface.fg(cx))
                    .when(self.radius != RadiusRole::None, |el| match self.radius {
                        RadiusRole::Full => el.rounded_full(),
                        role => el.rounded(role.resolve(&self.metrics)),
                    })
                    .flex()
                    .when(self.horizontal, |el| el.flex_row())
                    .when(!self.horizontal, |el| el.flex_col())
                    .when(gap > Pixels::ZERO, |el| el.gap(gap))
                    .children(self.children),
            )
            .child(div().absolute().inset_0().child(scrollbar))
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

    pub fn padding_x(mut self, padding_x: SpacingScale) -> Self {
        self.padding_x = padding_x;
        self
    }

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
                    .font_weight(gpui::FontWeight::SEMIBOLD)
            } else {
                el.bg(theme.secondary)
                    .border_color(parts::border_subtle(cx))
                    .text_color(theme.muted_foreground)
                    .font_weight(gpui::FontWeight::MEDIUM)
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

/// Full-width status/offline/alert banner strip (`ParentElement`).
#[derive(IntoElement)]
pub struct BannerStrip {
    metrics: Metrics,
    tone: SurfaceRole,
    leading: Option<AnyElement>,
    trailing: Option<AnyElement>,
    bordered: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for BannerStrip {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl BannerStrip {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            tone: SurfaceRole::Warning,
            leading: None,
            trailing: None,
            bordered: true,
            children: Vec::new(),
        }
    }

    pub fn tone(mut self, tone: SurfaceRole) -> Self {
        self.tone = tone;
        self
    }

    pub fn leading(mut self, leading: impl IntoElement) -> Self {
        self.leading = Some(leading.into_any_element());
        self
    }

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing = Some(trailing.into_any_element());
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
}

impl ParentElement for BannerStrip {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for BannerStrip {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;

        div()
            .w_full()
            .flex_shrink_0()
            .px(metrics.space_lg())
            .py(metrics.space_sm())
            .bg(self.tone.bg(cx))
            .text_color(self.tone.fg(cx))
            .text_size(metrics.text_small())
            .when(self.bordered, |el| {
                el.border_b_1().border_color(theme.border)
            })
            .flex()
            .items_center()
            .justify_between()
            .gap(metrics.space_md())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .children(self.leading)
                    .children(self.children),
            )
            .children(self.trailing)
    }
}

/// Visual tone for [`NoticeToast`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum NoticeTone {
    #[default]
    Info,
    Problem,
}

/// Transient click-to-dismiss notification toast (`ParentElement`).
#[derive(IntoElement)]
pub struct NoticeToast {
    id: u64,
    text: SharedString,
    tone: NoticeTone,
    metrics: Metrics,
    on_dismiss: Option<DismissFn>,
    children: Vec<AnyElement>,
}

impl LayerNode for NoticeToast {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl NoticeToast {
    pub fn new(id: u64, text: impl Into<SharedString>, metrics: Metrics) -> Self {
        Self {
            id,
            text: text.into(),
            tone: NoticeTone::Info,
            metrics,
            on_dismiss: None,
            children: Vec::new(),
        }
    }

    pub fn tone(mut self, tone: NoticeTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn on_dismiss(mut self, f: impl Fn(u64, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }
}

impl ParentElement for NoticeToast {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for NoticeToast {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let (ground, ink) = match self.tone {
            NoticeTone::Problem => (theme.danger, theme.danger_foreground),
            NoticeTone::Info => (theme.popover, theme.popover_foreground),
        };
        let id = self.id;

        div()
            .id(("notice", id as usize))
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .max_w(metrics.notice_width())
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .rounded(metrics.radius_md())
            .bg(ground)
            .text_color(ink)
            .text_size(metrics.text_secondary())
            .border_1()
            .border_color(theme.border)
            .when_some(self.on_dismiss, |el, dismiss| {
                el.cursor_pointer()
                    .on_click(move |_, _, cx| dismiss(id, cx))
            })
            .child(self.text)
            .children(self.children)
    }
}

/// Side/inspector drawer container (`ParentElement`) with optional header and footer.
#[derive(IntoElement)]
pub struct DrawerLayer {
    metrics: Metrics,
    width: Pixels,
    surface: SurfaceRole,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
    bordered: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for DrawerLayer {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl DrawerLayer {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            metrics,
            width: metrics.sidebar_width(),
            surface: SurfaceRole::Sidebar,
            header: None,
            footer: None,
            bordered: true,
            children: Vec::new(),
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width.max(Pixels::ZERO);
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
}

impl ParentElement for DrawerLayer {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for DrawerLayer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .w(self.width)
            .h_full()
            .flex_shrink_0()
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .when(self.bordered, |el| {
                el.border_l_1().border_color(theme.border)
            })
            .flex()
            .flex_col()
            .children(self.header)
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .min_h(Pixels::ZERO)
                    .overflow_hidden()
                    .flex()
                    .flex_col()
                    .gap(self.metrics.space_md())
                    .children(self.children),
            )
            .children(self.footer)
    }
}

// ============================================================================
// Tier 4 (Content / Parent) — Universal Content Primitives
// ============================================================================

/// Where a contact is, as far as [`AvatarNode`] renders it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarPresence {
    Online,
    /// Drawn as a hollow marker rather than colour alone.
    Away,
}

pub type Presence = AvatarPresence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AvatarBadge {
    Presence(AvatarPresence),
    Group,
}

/// Maximum status updates encoded in the border-based ring intensity ramp.
pub const STATUS_RING_FULL_AT: usize = 8;

/// Computes the inner avatar diameter inside a status ring of footprint `size`,
/// clamped to at least `metrics.hairline()`.
pub fn avatar_inner_size(
    size: Pixels,
    thickness: Pixels,
    gap: Pixels,
    metrics: &Metrics,
) -> Pixels {
    (size - (thickness + gap) * 2.0).max(metrics.hairline())
}

/// Universal profile avatar node (`ParentElement + RenderOnce`):
/// optional border-based `StatusRing` -> profile surface (gradient initial or
/// photo with once-per-image `media_reveal`) -> optional corner `Presence`/`Group`
/// badge -> optional nested overlay children.
#[derive(IntoElement)]
pub struct AvatarNode {
    identity: SharedString,
    initial: char,
    size: Pixels,
    badge: Option<AvatarBadge>,
    ground: Option<Hsla>,
    image: Option<ImageSource>,
    reveal_key: Option<SharedString>,
    already_revealed: bool,
    status_ring: Option<(usize, usize)>,
    children: Vec<AnyElement>,
}

impl LayerNode for AvatarNode {
    const TIER: LayerTier = LayerTier::Content;
}

impl AvatarNode {
    pub fn new(identity: impl Into<SharedString>, name: &str, size: Pixels) -> Self {
        Self {
            identity: identity.into(),
            initial: name
                .chars()
                .find(|c| !c.is_whitespace())
                .unwrap_or('?')
                .to_uppercase()
                .next()
                .unwrap_or('?'),
            size,
            badge: None,
            ground: None,
            image: None,
            reveal_key: None,
            already_revealed: true,
            status_ring: None,
            children: Vec::new(),
        }
    }

    pub fn presence(mut self, presence: Option<AvatarPresence>) -> Self {
        if let Some(presence) = presence {
            self.badge = Some(AvatarBadge::Presence(presence));
        }
        self
    }

    pub fn group(mut self, is_group: bool) -> Self {
        if is_group {
            self.badge = Some(AvatarBadge::Group);
        }
        self
    }

    pub fn on(mut self, ground: Hsla) -> Self {
        self.ground = Some(ground);
        self
    }

    pub fn image(mut self, image: Option<ImageSource>) -> Self {
        self.image = image;
        self
    }

    pub fn reveal_key(mut self, key: impl Into<SharedString>, already_revealed: bool) -> Self {
        self.reveal_key = Some(key.into());
        self.already_revealed = already_revealed;
        self
    }

    /// Wraps the avatar in a border-based status ring for `count` updates (`unseen` unwatched).
    pub fn status_ring(mut self, count: usize, unseen: usize) -> Self {
        self.status_ring = Some((count, unseen));
        self
    }

    pub fn ring_counts(&self) -> Option<(usize, usize)> {
        self.status_ring
    }
}

impl ParentElement for AvatarNode {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AvatarNode {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let product = cx.product();
        let metrics = product.metrics;
        let theme = cx.theme();
        let hue = product.palette.speaker(&self.identity);
        let ground = self.ground.unwrap_or(theme.sidebar);

        let top = product.hsla(hue.mix(product.palette.secondary, 0.82));
        let bottom = product.hsla(product.palette.secondary);

        let thickness = metrics.ring_thickness();
        let gap = metrics.ring_gap();
        let inner_size = if self.status_ring.is_some() {
            avatar_inner_size(self.size, thickness, gap, &metrics)
        } else {
            self.size
        };

        let badge_size = (self.size * 0.28).max(metrics.badge_min());

        let fallback = div()
            .size(inner_size)
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .bg(linear_gradient(
                160.0,
                linear_color_stop(top, 0.0),
                linear_color_stop(bottom, 1.0),
            ))
            .flex()
            .items_center()
            .justify_center()
            .text_size(inner_size * 0.38)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(product.hsla(hue))
            .child(self.initial.to_string());

        let surface = match self.image {
            Some(source) => {
                let photo = img(source)
                    .absolute()
                    .inset_0()
                    .size(inner_size)
                    .rounded_full();
                let revealed = if let Some(key) = self.reveal_key {
                    media_reveal(
                        SharedString::from(format!("av-reveal-{key}")),
                        self.already_revealed,
                        photo,
                    )
                } else {
                    photo.into_any_element()
                };
                div()
                    .relative()
                    .size(inner_size)
                    .child(fallback)
                    .child(revealed)
            }
            None => fallback,
        };

        let framed = match self.status_ring {
            Some((count, unseen)) => {
                let lit = theme.primary;
                let spent = parts::faint(cx);
                let ring_layer = render_segmented_status_ring(count, unseen, thickness, lit, spent);
                div()
                    .relative()
                    .flex_shrink_0()
                    .size(self.size)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ring_layer)
                    .child(surface)
            }
            None => div()
                .relative()
                .flex_shrink_0()
                .size(self.size)
                .child(surface),
        };

        framed
            .children(
                self.badge
                    .map(|badge| render_avatar_badge(badge, badge_size, ground, cx)),
            )
            .children(self.children)
    }
}

/// Paints WhatsApp-style circular arc segments around an avatar: a single
/// continuous ring for 1 update, separated arcs for 2–20 updates, and crisp
/// fine dashes for high counts.
fn render_segmented_status_ring(
    count: usize,
    unseen: usize,
    thickness: Pixels,
    lit: Hsla,
    spent: Hsla,
) -> AnyElement {
    use gpui::{Bounds, PathBuilder, canvas, point, px};
    use std::f32::consts::{PI, TAU};

    gpui::IntoElement::into_any_element(
        canvas(
            |_bounds, _window, _cx| {},
            move |bounds: Bounds<Pixels>, (), window: &mut Window, _cx: &mut App| {
                let stroke = f32::from(thickness).max(2.0);
                let cx_pt = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy_pt = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let radius = (f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                    * 0.5
                    - stroke * 0.5)
                    .max(2.0);
                let segments = count.clamp(1, 20);
                let unseen_segs = unseen.min(segments);
                let gap_rad = if segments == 1 {
                    0.0
                } else if segments <= 4 {
                    0.18
                } else if segments <= 8 {
                    0.14
                } else {
                    0.11
                };
                let seg_span = (TAU / segments as f32 - gap_rad).max(0.05);
                let step = TAU / segments as f32;
                // Start just right of 12 o'clock, matching WhatsApp Desktop.
                let start_base = -PI * 0.5 + gap_rad * 0.5;

                for i in 0..segments {
                    let a0 = start_base + i as f32 * step;
                    let a1 = a0 + seg_span;
                    let steps = ((seg_span * radius / 2.2).ceil() as usize).clamp(4, 36);
                    let mut builder = PathBuilder::stroke(px(stroke));
                    for s in 0..=steps {
                        let t = s as f32 / steps as f32;
                        let angle = a0 + (a1 - a0) * t;
                        let pt = point(
                            px(cx_pt + radius * angle.cos()),
                            px(cy_pt + radius * angle.sin()),
                        );
                        if s == 0 {
                            builder.move_to(pt);
                        } else {
                            builder.line_to(pt);
                        }
                    }
                    let color = if i < unseen_segs { lit } else { spent };
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    )
}

fn render_avatar_badge(badge: AvatarBadge, size: Pixels, ground: Hsla, cx: &App) -> AnyElement {
    let ringed = div()
        .absolute()
        .bottom_0()
        .right_0()
        .size(size)
        .rounded_full()
        .border_2()
        .border_color(ground)
        .flex()
        .items_center()
        .justify_center();

    match badge {
        AvatarBadge::Presence(AvatarPresence::Online) => {
            ringed.bg(parts::online(cx)).into_any_element()
        }
        AvatarBadge::Presence(AvatarPresence::Away) => ringed
            .bg(cx.theme().secondary)
            .border_color(ground)
            .child(
                div()
                    .size(size * 0.4)
                    .rounded_full()
                    .bg(cx.theme().muted_foreground),
            )
            .into_any_element(),
        AvatarBadge::Group => ringed
            .bg(cx.theme().secondary)
            .child(
                Icon::new(IconName::User)
                    .size(size * 0.6)
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element(),
    }
}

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

    pub fn trailing(mut self, trailing: impl IntoElement) -> Self {
        self.trailing.push(trailing.into_any_element());
        self
    }

    pub fn indent(mut self, indent: Pixels) -> Self {
        self.indent = indent.max(Pixels::ZERO);
        self
    }

    pub fn padding_x(mut self, padding_x: Pixels) -> Self {
        self.padding_x = Some(padding_x.max(Pixels::ZERO));
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = Some(surface);
        self
    }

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

/// Universal action button wrapping `gpui_component::Button` with theme variants
/// and `ParentElement` support.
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
        let btn = Button::new(self.id);
        let btn = match self.tone {
            ButtonTone::Ghost => btn.ghost(),
            ButtonTone::Primary => btn.primary(),
            ButtonTone::Secondary => btn,
            ButtonTone::Outline => btn.outline(),
            ButtonTone::Danger => btn.danger(),
        };
        btn.when_some(self.icon, |b, icon| b.icon(icon))
            .when_some(self.label, |b, label| b.label(label))
            .when_some(self.tooltip, |b, tip| b.tooltip(tip))
            .when(self.small, |b| b.small())
            .when_some(self.size, |b, s| b.w(s).h(s))
            .selected(self.selected)
            .disabled(self.disabled)
            .when(!self.disabled, |b| {
                b.cursor_pointer().when_some(self.on_click, |b, cb| {
                    b.on_click(move |ev, window, cx| cb(ev, window, cx))
                })
            })
            .children(self.children)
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

/// Compact pill badge (`ParentElement + RenderOnce`).
#[derive(IntoElement)]
pub struct BadgePill {
    label: SharedString,
    metrics: Metrics,
    tone: SurfaceRole,
    mono: bool,
    bordered: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for BadgePill {
    const TIER: LayerTier = LayerTier::Content;
}

impl BadgePill {
    pub fn new(label: impl Into<SharedString>, metrics: Metrics) -> Self {
        Self {
            label: label.into(),
            metrics,
            tone: SurfaceRole::Primary,
            mono: false,
            bordered: false,
            children: Vec::new(),
        }
    }

    pub fn tone(mut self, tone: SurfaceRole) -> Self {
        self.tone = tone;
        self
    }

    pub fn mono(mut self, mono: bool) -> Self {
        self.mono = mono;
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
}

impl ParentElement for BadgePill {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for BadgePill {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;

        div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_xxs())
            .px(metrics.space_sm())
            .py(metrics.space_xxs())
            .rounded_full()
            .bg(self.tone.bg(cx))
            .text_color(self.tone.fg(cx))
            .text_size(metrics.text_meta())
            .when(self.mono, |el| {
                el.font_family(theme.mono_font_family.clone())
            })
            .when(self.bordered, |el| el.border_1().border_color(theme.border))
            .child(self.label)
            .children(self.children)
    }
}

/// Selectable formatted message text content node.
#[derive(IntoElement)]
pub struct RichTextNode {
    parsed: BubbleText,
    selection_key: MessageSelection,
    document_order: u64,
    tone: RichTextTone,
}

impl LayerNode for RichTextNode {
    const TIER: LayerTier = LayerTier::Content;
}

impl RichTextNode {
    pub fn new(
        parsed: BubbleText,
        selection_key: impl Into<MessageSelection>,
        document_order: u64,
    ) -> Self {
        Self {
            parsed,
            selection_key: selection_key.into(),
            document_order,
            tone: RichTextTone::Standard,
        }
    }

    pub fn tone(mut self, tone: RichTextTone) -> Self {
        self.tone = tone;
        self
    }

    #[allow(
        clippy::wrong_self_convention,
        reason = "builder setter for bubble link contrast"
    )]
    pub fn from_me(mut self, is_from_me: bool) -> Self {
        self.tone = RichTextTone::from_me(is_from_me);
        self
    }
}

impl RenderOnce for RichTextNode {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        render_message_segment_with_tone(
            &self.parsed,
            self.selection_key,
            self.document_order,
            self.tone,
            cx,
        )
    }
}

/// Delivery indicator content node for outgoing messages.
#[derive(IntoElement)]
pub struct StatusTicks {
    status: MessageStatus,
    size: Pixels,
    on_accent: bool,
}

impl LayerNode for StatusTicks {
    const TIER: LayerTier = LayerTier::Content;
}

impl StatusTicks {
    pub fn new(status: MessageStatus, size: Pixels) -> Self {
        Self {
            status,
            size,
            on_accent: false,
        }
    }

    pub fn on_accent(mut self, on_accent: bool) -> Self {
        self.on_accent = on_accent;
        self
    }
}

impl RenderOnce for StatusTicks {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.on_accent {
            bubble_status_ticks(self.status, self.size, cx).into_any_element()
        } else {
            status_ticks(self.status, self.size, cx).into_any_element()
        }
    }
}

/// Recursive media container (`ParentElement + RenderOnce`) supporting optional
/// once-per-image `media_reveal` and overlay playback controls/scrims.
#[derive(IntoElement)]
pub struct MediaFrame {
    id: ElementId,
    metrics: Metrics,
    already_settled: bool,
    width: Option<Pixels>,
    height: Option<Pixels>,
    radius: RadiusRole,
    surface: SurfaceRole,
    bordered: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for MediaFrame {
    const TIER: LayerTier = LayerTier::Content;
}

impl MediaFrame {
    pub fn new(id: impl Into<ElementId>, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            metrics,
            already_settled: true,
            width: None,
            height: None,
            radius: RadiusRole::Md,
            surface: SurfaceRole::Secondary,
            bordered: false,
            children: Vec::new(),
        }
    }

    pub fn already_settled(mut self, settled: bool) -> Self {
        self.already_settled = settled;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width.max(Pixels::ZERO));
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height.max(Pixels::ZERO));
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
}

impl ParentElement for MediaFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for MediaFrame {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let frame = div()
            .relative()
            .overflow_hidden()
            .when_some(self.width, |el, w| el.w(w))
            .when_some(self.height, |el, h| el.h(h))
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .bg(self.surface.bg(cx))
            .when(self.bordered, |el| el.border_1().border_color(theme.border))
            .children(self.children);

        media_reveal(self.id, self.already_settled, frame)
    }
}

/// A keyboard route to an [`EmptyState`] action.
pub struct ShortcutHint {
    pub keys: SharedString,
    pub description: SharedString,
}

/// Standardized empty/zero-data screen (`ParentElement + RenderOnce`).
#[derive(IntoElement)]
pub struct EmptyState {
    title: SharedString,
    description: Option<SharedString>,
    icon: Option<Icon>,
    action: Option<(SharedString, ActionFn)>,
    shortcuts: Vec<ShortcutHint>,
    compact: bool,
    extra: Vec<AnyElement>,
}

impl LayerNode for EmptyState {
    const TIER: LayerTier = LayerTier::Content;
}

impl EmptyState {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            description: None,
            icon: None,
            action: None,
            shortcuts: Vec::new(),
            compact: false,
            extra: Vec::new(),
        }
    }

    pub fn description(mut self, description: impl Into<SharedString>) -> Self {
        self.description = Some(description.into());
        self
    }

    pub fn icon(mut self, icon: impl Into<Icon>) -> Self {
        self.icon = Some(icon.into());
        self
    }

    pub fn action(
        mut self,
        label: impl Into<SharedString>,
        on_action: impl Fn(&mut Window, &mut App) + 'static,
    ) -> Self {
        self.action = Some((label.into(), Rc::new(on_action)));
        self
    }

    pub fn shortcut(
        mut self,
        keys: impl Into<SharedString>,
        description: impl Into<SharedString>,
    ) -> Self {
        self.shortcuts.push(ShortcutHint {
            keys: keys.into(),
            description: description.into(),
        });
        self
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
}

impl ParentElement for EmptyState {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra.extend(elements);
    }
}

impl RenderOnce for EmptyState {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let theme = cx.theme();
        let subtle = parts::subtle(cx);
        let icon_frame = if self.compact {
            metrics.avatar_header()
        } else {
            metrics.avatar_call()
        };

        div()
            .flex()
            .flex_col()
            .items_center()
            .text_center()
            .max_w(metrics.call_card_width())
            .gap(if self.compact {
                metrics.space_lg()
            } else {
                metrics.space_xl()
            })
            .children(self.icon.map(|icon| {
                parts::hero_icon(
                    icon,
                    icon_frame,
                    icon_frame * 0.42,
                    theme.muted_foreground,
                    cx,
                )
            }))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .text_size(if self.compact {
                                metrics.text_strong()
                            } else {
                                metrics.text_heading()
                            })
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.foreground)
                            .child(self.title),
                    )
                    .children(self.description.map(|description| {
                        div()
                            .text_size(metrics.text_secondary())
                            .text_color(theme.muted_foreground)
                            .child(description)
                    })),
            )
            .children(self.action.map(|(label, on_action)| {
                Button::new("empty-state-action")
                    .label(label)
                    .cursor_pointer()
                    .on_click(move |_, window, cx| on_action(window, cx))
            }))
            .when(!self.shortcuts.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xs())
                        .children(self.shortcuts.into_iter().map(|hint| {
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .text_size(metrics.text_meta())
                                .text_color(subtle)
                                .child(KeycapHint::new(hint.keys, metrics))
                                .child(hint.description)
                        })),
                )
            })
            .children(self.extra)
    }
}

/// Theme-coloured skeleton placeholder block sized via [`Metrics`].
#[derive(IntoElement)]
pub struct SkeletonShimmer {
    width: Pixels,
    height: Pixels,
    metrics: Metrics,
    radius: RadiusRole,
}

impl LayerNode for SkeletonShimmer {
    const TIER: LayerTier = LayerTier::Content;
}

impl SkeletonShimmer {
    pub fn new(width: Pixels, height: Pixels, metrics: Metrics) -> Self {
        Self {
            width: width.max(Pixels::ZERO),
            height: height.max(Pixels::ZERO),
            metrics,
            radius: RadiusRole::Sm,
        }
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }
}

impl RenderOnce for SkeletonShimmer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .w(self.width)
            .h(self.height)
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .bg(cx.theme().skeleton)
    }
}

/// Monospace keyboard shortcut badge sized from [`Metrics`].
#[derive(IntoElement)]
pub struct KeycapHint {
    keys: SharedString,
    metrics: Metrics,
}

impl LayerNode for KeycapHint {
    const TIER: LayerTier = LayerTier::Content;
}

impl KeycapHint {
    pub fn new(keys: impl Into<SharedString>, metrics: Metrics) -> Self {
        Self {
            keys: keys.into(),
            metrics,
        }
    }
}

impl RenderOnce for KeycapHint {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        div()
            .px(self.metrics.space_xs())
            .py(self.metrics.space_xxs())
            .rounded(self.metrics.radius_sm())
            .bg(theme.secondary)
            .border_1()
            .border_color(parts::border_subtle(cx))
            .font_family(theme.mono_font_family.clone())
            .text_size(self.metrics.text_meta())
            .text_color(parts::faint(cx))
            .child(self.keys)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext, px, size};

    #[test]
    fn subchild_and_content_tier_declarations_and_ring_math() {
        assert_eq!(Panel::TIER, LayerTier::SubChild);
        assert_eq!(PageHeader::TIER, LayerTier::SubChild);
        assert_eq!(Section::TIER, LayerTier::SubChild);
        assert_eq!(Card::TIER, LayerTier::SubChild);
        assert_eq!(ScrollPane::TIER, LayerTier::SubChild);
        assert_eq!(FilterBar::TIER, LayerTier::SubChild);
        assert_eq!(BannerStrip::TIER, LayerTier::SubChild);
        assert_eq!(NoticeToast::TIER, LayerTier::SubChild);
        assert_eq!(DrawerLayer::TIER, LayerTier::SubChild);

        assert_eq!(AvatarNode::TIER, LayerTier::Content);
        assert_eq!(ListRow::TIER, LayerTier::Content);
        assert_eq!(ActionButton::TIER, LayerTier::Content);
        assert_eq!(ToggleRow::TIER, LayerTier::Content);
        assert_eq!(BadgePill::TIER, LayerTier::Content);
        assert_eq!(RichTextNode::TIER, LayerTier::Content);
        assert_eq!(StatusTicks::TIER, LayerTier::Content);
        assert_eq!(MediaFrame::TIER, LayerTier::Content);
        assert_eq!(EmptyState::TIER, LayerTier::Content);
        assert_eq!(SkeletonShimmer::TIER, LayerTier::Content);
        assert_eq!(KeycapHint::TIER, LayerTier::Content);

        assert_eq!(STATUS_RING_FULL_AT, 8);

        let metrics = Metrics::default();
        let inner = avatar_inner_size(
            metrics.avatar_row(),
            metrics.ring_thickness(),
            metrics.ring_gap(),
            &metrics,
        );
        assert!(inner < metrics.avatar_row());
        assert!(inner >= metrics.hairline());

        // Extreme tiny outer size must clamp to hairline(), never negative or zero.
        let clamped = avatar_inner_size(px(2.0), px(5.0), px(5.0), &metrics);
        assert_eq!(clamped, metrics.hairline());

        let av = AvatarNode::new("id-1", "Alice", metrics.avatar_row()).status_ring(5, 2);
        assert_eq!(av.ring_counts(), Some((5, 2)));

        let row = ListRow::new("row-1", metrics)
            .selected(true)
            .disabled(false);
        assert!(row.is_selected());
    }

    #[gpui::test]
    fn universal_elements_compose_and_render_across_all_variants(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct ElementsShowcase;
        impl Render for ElementsShowcase {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let m = Metrics::default();
                ScrollPane::new("showcase-scroll", m)
                    .surface(SurfaceRole::Background)
                    .padding(SpacingScale::Md)
                    .gap(SpacingScale::Md)
                    .child(
                        BannerStrip::new(m)
                            .tone(SurfaceRole::Warning)
                            .leading(BadgePill::new("Offline", m).tone(SurfaceRole::Danger))
                            .trailing(ActionButton::new("btn-retry").outline().label("Retry"))
                            .child(div().child("Reconnecting")),
                    )
                    .child(
                        FilterBar::new(m)
                            .child(filter_chip(
                                "chip-all",
                                "All",
                                None,
                                true,
                                m,
                                |_, _, _| {},
                                cx,
                            ))
                            .child(filter_chip(
                                "chip-unread",
                                "Unread",
                                Some(3),
                                false,
                                m,
                                |_, _, _| {},
                                cx,
                            )),
                    )
                    .child(
                        Section::new("Contacts", m)
                            .subtitle("Active")
                            .accessory(KeycapHint::new("Ctrl+K", m))
                            .child(
                                ListRow::new("contact-1", m)
                                    .selected(true)
                                    .leading(
                                        AvatarNode::new("u1", "Bob", m.avatar_row())
                                            .status_ring(4, 2)
                                            .presence(Some(Presence::Online))
                                            .child(div().child("overlay")),
                                    )
                                    .body(div().child("Bob"))
                                    .trailing(StatusTicks::new(
                                        MessageStatus::Read,
                                        m.icon_small(),
                                    )),
                            )
                            .child(
                                ListRow::new("contact-2", m)
                                    .disabled(true)
                                    .leading(
                                        AvatarNode::new("g1", "Team", m.avatar_row()).group(true),
                                    )
                                    .body(div().child("Team"))
                                    .trailing(SkeletonShimmer::new(m.space_xxl(), m.space_md(), m)),
                            ),
                    )
                    .child(
                        DrawerLayer::new(m)
                            .header(PageHeader::new("Media", m).subtitle("2 items"))
                            .footer(ActionButton::new("btn-close").primary().label("Done"))
                            .child(
                                MediaFrame::new("mf-1", m)
                                    .already_settled(false)
                                    .width(m.media_max_size_compact())
                                    .height(m.preset_preview_height())
                                    .bordered(true)
                                    .child(ActionButton::new("mf-play").danger().label("Play")),
                            ),
                    )
                    .child(
                        Card::new(m)
                            .elevated(true)
                            .interactive(true)
                            .child(
                                RichTextNode::new(
                                    BubbleText::of("See https://example.com"),
                                    std::sync::Arc::<str>::from("card-msg"),
                                    0,
                                )
                                .from_me(true),
                            )
                            .child(
                                StatusTicks::new(MessageStatus::Read, m.icon_small())
                                    .on_accent(true),
                            ),
                    )
                    .child(
                        EmptyState::new("Nothing selected")
                            .description("Choose an item")
                            .icon(IconName::Inbox)
                            .shortcut("Enter", "Open")
                            .action("Refresh", |_, _| {})
                            .child(NoticeToast::new(7, "Tip", m).tone(NoticeTone::Info)),
                    )
            }
        }

        let handle = cx.open_window(size(px(800.0), px(700.0)), |_, _| ElementsShowcase);
        let visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
    }
}
