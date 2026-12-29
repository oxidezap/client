#![allow(dead_code)]
//! Canonical 4-tier layered traversal primitives (`Parent -> Child -> SubChild -> Content`).
//!
//! Structural regions (`SplitShell`, `CenteredStage`, `SettingsLayout`, `OverlayLayer`)
//! and navigation (`NavRailLayer`) compose via `ParentElement + RenderOnce` and
//! resolve every dimension from [`Metrics`] / [`ResponsiveLayout`] and every
//! colour from `cx.theme()` / `cx.product()`.

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, InteractiveElement as _, IntoElement, ParentElement,
    Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window, div,
    prelude::FluentBuilder as _, relative,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Icon, Selectable as _, Sizable as _};

use crate::theme::{ActiveProductTheme as _, Metrics};

use super::modifiers::{SpacingScale, SurfaceRole};
use super::motion::{TransitionKind, animate_layer};
use super::parts;
use super::responsive::{AdaptiveSplit, ResponsiveLayout};

/// Explicit tier in the canonical `Parent -> Child -> SubChild -> Content(Parent)` hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LayerTier {
    /// Tier 1 — Window / root shell (`AppRootLayer` in `features/root.rs`).
    Parent,
    /// Tier 2 — Top-level structural regions (`SplitShell`, `CenteredStage`, `SettingsLayout`, `OverlayLayer`).
    Child,
    /// Tier 3 — Reusable composite containers (`NavRailLayer`, `Panel`, `PageHeader`, `Section`, `Card`, `ScrollPane`, `FilterBar`, `BannerStrip`, `NoticeToast`, `DrawerLayer`).
    SubChild,
    /// Tier 4 — Leaf and recursive-parent content primitives (`AvatarNode`, `ListRow`, `ActionButton`, etc.).
    Content,
}

/// Marker trait declaring a component's tier in the layered traversal model.
pub trait LayerNode {
    const TIER: LayerTier;
}

// ============================================================================
// Tier 2 (Child) — Structural Region Layers
// ============================================================================

/// Adaptive split-pane workspace shell (`NavRail` + `Sidebar` + `Stage`).
///
/// Desktop & Tablet lay out `[rail, sidebar, stage]` horizontally.
/// Mobile shows either `[sidebar, bottom_rail]` or `[stage]` depending on
/// [`ResponsiveLayout`].
#[derive(IntoElement)]
pub struct SplitShell {
    layout: ResponsiveLayout,
    rail: Option<AnyElement>,
    sidebar: Option<AnyElement>,
    stage: Option<AnyElement>,
    sidebar_border: bool,
    transition: Option<(ElementId, TransitionKind)>,
    stage_transition: Option<(ElementId, TransitionKind)>,
    extra_children: Vec<AnyElement>,
}

impl LayerNode for SplitShell {
    const TIER: LayerTier = LayerTier::Child;
}

impl SplitShell {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            layout,
            rail: None,
            sidebar: None,
            stage: None,
            sidebar_border: true,
            transition: None,
            stage_transition: None,
            extra_children: Vec::new(),
        }
    }

    pub fn rail(mut self, rail: impl IntoElement) -> Self {
        self.rail = Some(rail.into_any_element());
        self
    }

    pub fn sidebar(mut self, sidebar: impl IntoElement) -> Self {
        self.sidebar = Some(sidebar.into_any_element());
        self
    }

    pub fn stage(mut self, stage: impl IntoElement) -> Self {
        self.stage = Some(stage.into_any_element());
        self
    }

    pub fn sidebar_border(mut self, enabled: bool) -> Self {
        self.sidebar_border = enabled;
        self
    }

    pub fn transition(mut self, id: impl Into<ElementId>, kind: TransitionKind) -> Self {
        self.transition = Some((id.into(), kind));
        self
    }

    pub fn stage_transition(mut self, id: impl Into<ElementId>, kind: TransitionKind) -> Self {
        self.stage_transition = Some((id.into(), kind));
        self
    }
}

impl ParentElement for SplitShell {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}

impl RenderOnce for SplitShell {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = *self.layout.metrics();
        let bg = cx.theme().background;
        let mut split = AdaptiveSplit::new(self.layout).sidebar_border(self.sidebar_border);

        if let Some(rail) = self.rail {
            split = split.rail(rail);
        }
        if let Some(sidebar) = self.sidebar {
            split = split.sidebar(sidebar);
        }
        if let Some(stage) = self.stage {
            // Anchor a solid ground behind the stage so content glides into
            // place without ever flashing an empty canvas during transitions.
            let stage_el = match self.stage_transition {
                Some((id, kind)) => div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .min_h(Pixels::ZERO)
                    .h_full()
                    .bg(bg)
                    .overflow_hidden()
                    .flex()
                    .child(animate_layer(id, kind, metrics, stage))
                    .into_any_element(),
                None => stage,
            };
            split = split.stage(stage_el);
        }
        split = split.children(self.extra_children);

        match self.transition {
            Some((id, kind)) => div()
                .size_full()
                .bg(bg)
                .overflow_hidden()
                .flex()
                .child(animate_layer(id, kind, metrics, split))
                .into_any_element(),
            None => split.into_any_element(),
        }
    }
}

/// Scroll-safe centered column region for startup, pairing, error, refused,
/// logged-out, and empty conversation screens.
#[derive(IntoElement)]
pub struct CenteredStage {
    id: ElementId,
    metrics: Metrics,
    max_width: Pixels,
    padding: SpacingScale,
    gap: SpacingScale,
    surface: SurfaceRole,
    transition: Option<(ElementId, TransitionKind)>,
    children: Vec<AnyElement>,
}

impl LayerNode for CenteredStage {
    const TIER: LayerTier = LayerTier::Child;
}

impl CenteredStage {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            id: ElementId::Name("centered-stage".into()),
            metrics,
            max_width: metrics.reading_width(),
            padding: SpacingScale::Xl,
            gap: SpacingScale::Lg,
            surface: SurfaceRole::Background,
            transition: None,
            children: Vec::new(),
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = max_width.max(Pixels::ZERO);
        self
    }

    pub fn max_width_reading(mut self) -> Self {
        self.max_width = self.metrics.reading_width();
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

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn transition(mut self, id: impl Into<ElementId>, kind: TransitionKind) -> Self {
        self.transition = Some((id.into(), kind));
        self
    }
}

impl ParentElement for CenteredStage {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for CenteredStage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let pad = self.padding.resolve(&self.metrics);
        let gap = self.gap.resolve(&self.metrics);
        let bg = self.surface.bg(cx);
        let fg = self.surface.fg(cx);

        let content = div()
            .id(self.id)
            .size_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .overflow_y_scroll()
            .bg(bg)
            .text_color(fg)
            .child(
                div()
                    .w_full()
                    .min_h(relative(1.0))
                    .p(pad)
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .w_full()
                            .max_w(self.max_width)
                            .min_w(Pixels::ZERO)
                            .flex()
                            .flex_col()
                            .items_center()
                            .gap(gap)
                            .children(self.children),
                    ),
            );

        match self.transition {
            Some((id, kind)) => animate_layer(id, kind, self.metrics, content),
            None => content.into_any_element(),
        }
    }
}

/// Responsive two-column (`Desktop`/`Tablet`) vs single-column (`Mobile`)
/// settings region.
#[derive(IntoElement)]
pub struct SettingsLayout {
    layout: ResponsiveLayout,
    header: Option<AnyElement>,
    nav: Option<AnyElement>,
    body: Option<AnyElement>,
    surface: SurfaceRole,
    transition: Option<(ElementId, TransitionKind)>,
    body_children: Vec<AnyElement>,
}

impl LayerNode for SettingsLayout {
    const TIER: LayerTier = LayerTier::Child;
}

impl SettingsLayout {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            layout,
            header: None,
            nav: None,
            body: None,
            surface: SurfaceRole::Background,
            transition: None,
            body_children: Vec::new(),
        }
    }

    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    pub fn nav(mut self, nav: impl IntoElement) -> Self {
        self.nav = Some(nav.into_any_element());
        self
    }

    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    pub fn transition(mut self, id: impl Into<ElementId>, kind: TransitionKind) -> Self {
        self.transition = Some((id.into(), kind));
        self
    }
}

impl ParentElement for SettingsLayout {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.body_children.extend(elements);
    }
}

impl RenderOnce for SettingsLayout {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = *self.layout.metrics();
        let is_mobile = self.layout.is_mobile();
        let theme = cx.theme();

        let body_slot = div()
            .id("settings-layout-body")
            .flex_1()
            .h_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .overflow_y_scroll()
            .flex()
            .flex_col()
            .children(self.body)
            .children(self.body_children);

        let content_area = if is_mobile {
            div()
                .flex_1()
                .w_full()
                .min_w(Pixels::ZERO)
                .min_h(Pixels::ZERO)
                .flex()
                .flex_col()
                .when_some(self.nav, |el, nav| {
                    el.child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .bg(SurfaceRole::Sidebar.bg(cx))
                            .text_color(SurfaceRole::Sidebar.fg(cx))
                            .border_b_1()
                            .border_color(theme.border)
                            .child(nav),
                    )
                })
                .child(body_slot)
        } else {
            div()
                .flex_1()
                .w_full()
                .min_w(Pixels::ZERO)
                .min_h(Pixels::ZERO)
                .flex()
                .flex_row()
                .when_some(self.nav, |el, nav| {
                    el.child(
                        div()
                            .id("settings-layout-nav")
                            .w(metrics.settings_nav_width())
                            .h_full()
                            .flex_shrink_0()
                            .bg(SurfaceRole::Sidebar.bg(cx))
                            .text_color(SurfaceRole::Sidebar.fg(cx))
                            .border_r_1()
                            .border_color(theme.border)
                            .overflow_y_scroll()
                            .child(nav),
                    )
                })
                .child(body_slot)
        };

        let shell = div()
            .size_full()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .flex()
            .flex_col()
            .children(self.header)
            .child(content_area);

        match self.transition {
            Some((id, kind)) => animate_layer(id, kind, metrics, shell),
            None => shell.into_any_element(),
        }
    }
}

/// Overlay presentation variant for [`OverlayLayer`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum OverlayKind {
    FloatingCard,
    #[default]
    Modal,
    Fullscreen,
    ToastStack,
}

type ClickHandler = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

/// Modal, floating card, fullscreen media viewer, or toast stack layer.
#[derive(IntoElement)]
pub struct OverlayLayer {
    id: ElementId,
    kind: OverlayKind,
    metrics: Metrics,
    scrim: bool,
    on_dismiss: Option<ClickHandler>,
    transition: Option<(ElementId, TransitionKind)>,
    children: Vec<AnyElement>,
}

impl LayerNode for OverlayLayer {
    const TIER: LayerTier = LayerTier::Child;
}

impl OverlayLayer {
    pub fn new(kind: OverlayKind, metrics: Metrics) -> Self {
        Self {
            id: ElementId::Name("overlay-layer".into()),
            kind,
            metrics,
            scrim: matches!(kind, OverlayKind::Modal | OverlayKind::Fullscreen),
            on_dismiss: None,
            transition: None,
            children: Vec::new(),
        }
    }

    pub fn floating_card(metrics: Metrics) -> Self {
        Self::new(OverlayKind::FloatingCard, metrics)
    }

    pub fn modal(metrics: Metrics) -> Self {
        Self::new(OverlayKind::Modal, metrics)
    }

    pub fn fullscreen(metrics: Metrics) -> Self {
        Self::new(OverlayKind::Fullscreen, metrics)
    }

    pub fn toast_stack(metrics: Metrics) -> Self {
        Self::new(OverlayKind::ToastStack, metrics)
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = id.into();
        self
    }

    pub fn scrim(mut self, enabled: bool) -> Self {
        self.scrim = enabled;
        self
    }

    pub fn on_dismiss(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }

    pub fn transition(mut self, id: impl Into<ElementId>, kind: TransitionKind) -> Self {
        self.transition = Some((id.into(), kind));
        self
    }

    pub fn kind(&self) -> OverlayKind {
        self.kind
    }
}

impl ParentElement for OverlayLayer {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for OverlayLayer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let scrim_bg = SurfaceRole::Scrim.bg(cx);
        let metrics = self.metrics;

        match self.kind {
            OverlayKind::Modal => {
                let mut base = div()
                    .id(self.id)
                    .absolute()
                    .inset_0()
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(metrics.space_xl())
                    .when(self.scrim, |el| el.bg(scrim_bg.opacity(0.65)));

                if let Some(on_dismiss) = self.on_dismiss {
                    base = base.on_click(move |ev, window, cx| on_dismiss(ev, window, cx));
                }

                let body = div()
                    .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .children(self.children);

                let content = match self.transition {
                    Some((id, kind)) => animate_layer(id, kind, metrics, body),
                    None => body.into_any_element(),
                };

                base.child(content).into_any_element()
            }
            OverlayKind::Fullscreen => {
                let mut base = div()
                    .id(self.id)
                    .absolute()
                    .inset_0()
                    .when(self.scrim, |el| el.bg(scrim_bg))
                    .text_color(SurfaceRole::Scrim.fg(cx))
                    .flex()
                    .flex_col();

                if let Some(on_dismiss) = self.on_dismiss {
                    base = base.on_click(move |ev, window, cx| on_dismiss(ev, window, cx));
                }

                let content = div().size_full().flex().flex_col().children(self.children);
                let animated = match self.transition {
                    Some((id, kind)) => animate_layer(id, kind, metrics, content),
                    None => content.into_any_element(),
                };

                base.child(animated).into_any_element()
            }
            OverlayKind::FloatingCard => {
                let content = div()
                    .id(self.id)
                    .absolute()
                    .inset_0()
                    .children(self.children);
                match self.transition {
                    Some((id, kind)) => animate_layer(id, kind, metrics, content),
                    None => content.into_any_element(),
                }
            }
            OverlayKind::ToastStack => div()
                .id(self.id)
                .absolute()
                .bottom(metrics.space_lg())
                .right(metrics.space_lg())
                .flex()
                .flex_col()
                .gap(metrics.space_sm())
                .children(self.children)
                .into_any_element(),
        }
    }
}

// ============================================================================
// Tier 3 (SubChild) — Navigation Rail Layer
// ============================================================================

type NavClickFn = Rc<dyn Fn(&mut Window, &mut App)>;

/// One destination descriptor rendered by [`NavRailLayer`].
pub struct NavRailItem {
    pub id: &'static str,
    pub label: SharedString,
    pub icon: Icon,
    pub selected: bool,
    pub badge: usize,
    pub on_click: Option<NavClickFn>,
}

impl NavRailItem {
    pub fn new(id: &'static str, label: impl Into<SharedString>, icon: impl Into<Icon>) -> Self {
        Self {
            id,
            label: label.into(),
            icon: icon.into(),
            selected: false,
            badge: 0,
            on_click: None,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }

    pub fn badge(mut self, badge: usize) -> Self {
        self.badge = badge;
        self
    }

    pub fn on_click(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

/// Adaptive primary navigation strip: vertical left rail on `Tablet`/`Desktop`,
/// centered bottom bar on `Mobile` (when sidebar is visible).
#[derive(IntoElement)]
pub struct NavRailLayer {
    layout: ResponsiveLayout,
    items: Vec<NavRailItem>,
    secondary_items: Vec<NavRailItem>,
    footer_children: Vec<AnyElement>,
    extra_children: Vec<AnyElement>,
}

impl LayerNode for NavRailLayer {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl NavRailLayer {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            layout,
            items: Vec::new(),
            secondary_items: Vec::new(),
            footer_children: Vec::new(),
            extra_children: Vec::new(),
        }
    }

    pub fn item(mut self, item: NavRailItem) -> Self {
        self.items.push(item);
        self
    }

    pub fn items(mut self, items: impl IntoIterator<Item = NavRailItem>) -> Self {
        self.items.extend(items);
        self
    }

    /// Items placed after a subtle divider (e.g. Archived when archived chats exist).
    pub fn secondary_item(mut self, item: NavRailItem) -> Self {
        self.secondary_items.push(item);
        self
    }

    /// Elements anchored to the bottom of the vertical rail (e.g. Media, Profile).
    pub fn footer(mut self, element: impl IntoElement) -> Self {
        self.footer_children.push(element.into_any_element());
        self
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }
}

impl ParentElement for NavRailLayer {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}

impl RenderOnce for NavRailLayer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = *self.layout.metrics();
        let is_mobile = self.layout.is_mobile();
        let target = if is_mobile {
            metrics.touch_target()
        } else {
            metrics.icon_button()
        };
        let thickness = if is_mobile {
            target + metrics.space_lg()
        } else {
            target + metrics.space_xxl()
        };

        let base = div()
            .tab_group()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(if is_mobile {
                metrics.space_md()
            } else {
                metrics.space_lg()
            })
            .bg(SurfaceRole::Rail.bg(cx))
            .text_color(SurfaceRole::Rail.fg(cx))
            .border_color(parts::border_subtle(cx));

        let base = if is_mobile {
            base.w_full()
                .h(thickness)
                .flex_row()
                .justify_center()
                .border_t_1()
        } else {
            base.h_full()
                .w(thickness)
                .flex_col()
                .justify_start()
                .py(metrics.space_lg())
        };

        let items = self
            .items
            .into_iter()
            .map(|item| render_nav_item(item, target, metrics, cx));

        let has_secondary = !self.secondary_items.is_empty();
        let secondary = self
            .secondary_items
            .into_iter()
            .map(|item| render_nav_item(item, target, metrics, cx));
        let has_footer = !self.footer_children.is_empty();

        base.children(items)
            .when(has_secondary && !is_mobile, |el| {
                el.child(
                    div()
                        .w(target * 0.72)
                        .my(metrics.space_xs())
                        .border_t_1()
                        .border_color(parts::border_subtle(cx)),
                )
            })
            .children(secondary)
            .children(self.extra_children)
            .when(!is_mobile && has_footer, |el| {
                el.child(div().flex_1()).child(
                    div()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_md())
                        .children(self.footer_children),
                )
            })
    }
}

fn render_nav_item(
    item: NavRailItem,
    target: Pixels,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let product = cx.product();
    let id = item.id;
    let is_current = item.selected;
    let badge = item.badge;
    let glyph_size = (metrics.icon() * 1.18).min(target * 0.58);
    let label = item.label;
    let on_click = item.on_click;

    let tooltip_label = label.clone();
    let button = Button::new(id)
        .ghost()
        .selected(is_current)
        .toggled(is_current)
        .accessibility_id(id)
        .accessibility_label(label)
        .debug_selector(move || id.into())
        .relative()
        .size(target)
        .with_size(target)
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .when(is_current, |el| el.bg(parts::primary_soft(cx)))
        .when_some(on_click, |el, cb| {
            el.cursor_pointer()
                .on_click(move |_, window, cx| cb(window, cx))
        })
        .child(item.icon.size(glyph_size).text_color(if is_current {
            theme.primary
        } else {
            parts::subtle(cx)
        }));

    div()
        .id(SharedString::from(format!("nav-wrap-{id}")))
        .relative()
        .size(target)
        .flex_shrink_0()
        .tooltip(move |window, cx| parts::smart_tooltip(tooltip_label.clone(), window, cx))
        .child(button)
        .when(badge > 0, |el| {
            let badge_id = SharedString::from(format!("nav-badge-{id}"));
            let selector = badge_id.clone();
            el.child(
                div()
                    .id(badge_id)
                    .debug_selector(move || selector.to_string())
                    .absolute()
                    .whitespace_nowrap()
                    .top(-metrics.space_xxs())
                    .right(-metrics.space_xxs())
                    .min_w(metrics.space_lg() * 1.35)
                    .h(metrics.space_lg() * 1.35)
                    .px(metrics.space_xs())
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .border_2()
                    .border_color(SurfaceRole::Rail.bg(cx))
                    .bg(product.unread_badge())
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_size(metrics.text_micro())
                    .text_color(product.on_unread_badge())
                    .child(
                        div()
                            .id("nav-badge-label")
                            .debug_selector(|| "nav-badge-label".into())
                            .child(if badge > 99 {
                                "99+".to_string()
                            } else {
                                badge.to_string()
                            }),
                    ),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::Destination;
    use crate::ui::elements::{
        ActionButton, AvatarNode, BadgePill, Card, EmptyState, FilterBar, ListRow, NoticeToast,
        NoticeTone, PageHeader, Panel, Section, ToggleRow,
    };
    use crate::ui::modifiers::RadiusRole;
    use crate::ui::responsive::MobilePanel;
    use gpui::{Render, TestAppContext, px, size};
    use gpui_component::IconName;

    #[test]
    fn layer_tiers_match_canonical_four_tier_hierarchy() {
        assert_eq!(SplitShell::TIER, LayerTier::Child);
        assert_eq!(CenteredStage::TIER, LayerTier::Child);
        assert_eq!(SettingsLayout::TIER, LayerTier::Child);
        assert_eq!(OverlayLayer::TIER, LayerTier::Child);
        assert_eq!(NavRailLayer::TIER, LayerTier::SubChild);
    }

    #[test]
    fn overlay_layer_variants_and_nav_rail_preserve_contracts() {
        let metrics = Metrics::default();
        assert_eq!(
            OverlayLayer::floating_card(metrics).kind(),
            OverlayKind::FloatingCard
        );
        assert_eq!(OverlayLayer::modal(metrics).kind(), OverlayKind::Modal);
        assert_eq!(
            OverlayLayer::fullscreen(metrics).kind(),
            OverlayKind::Fullscreen
        );
        assert_eq!(
            OverlayLayer::toast_stack(metrics).kind(),
            OverlayKind::ToastStack
        );

        let layout =
            ResponsiveLayout::new(size(px(1200.0), px(800.0)), MobilePanel::ChatList, metrics);
        let mut rail = NavRailLayer::new(layout);
        for dest in Destination::ALL {
            rail = rail.item(NavRailItem::new(dest.id(), dest.label(), IconName::Inbox));
        }
        assert_eq!(rail.item_count(), 5);
    }

    #[gpui::test]
    fn four_tier_traversal_and_nav_rail_desktop_mobile_render_cleanly(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct HierarchyView {
            viewport: gpui::Size<Pixels>,
            panel: MobilePanel,
        }

        impl Render for HierarchyView {
            fn render(
                &mut self,
                _: &mut Window,
                _cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let metrics = Metrics::default();
                let layout = ResponsiveLayout::new(self.viewport, self.panel, metrics);

                let rail =
                    NavRailLayer::new(layout).items(Destination::ALL.into_iter().map(|dest| {
                        NavRailItem::new(dest.id(), dest.label(), IconName::Inbox)
                            .selected(dest == Destination::Chats)
                            .badge(if dest == Destination::Chats { 120 } else { 0 })
                    }));

                // Tier 2 (Child) -> Tier 3 (SubChild) -> Tier 4 (Content/Parent)
                let split = SplitShell::new(layout)
                    .rail(rail)
                    .sidebar(
                        Panel::new(metrics)
                            .surface(SurfaceRole::Sidebar)
                            .border_right(true)
                            .child(
                                PageHeader::new("Chats", metrics).bordered(true).trailing(
                                    ActionButton::new("hdr-act").icon(IconName::Settings),
                                ),
                            )
                            .child(
                                FilterBar::new(metrics)
                                    .child(BadgePill::new("All", metrics))
                                    .child(BadgePill::new("Unread", metrics)),
                            )
                            .child(
                                ListRow::new("row-1", metrics)
                                    .selected(true)
                                    .leading(
                                        AvatarNode::new("peer-1", "Alice", metrics.avatar_row())
                                            .status_ring(3, 1),
                                    )
                                    .body(div().child("Alice"))
                                    .trailing(BadgePill::new("2", metrics)),
                            ),
                    )
                    .stage(
                        CenteredStage::new(metrics).id("stage-empty").child(
                            Card::new(metrics)
                                .radius(RadiusRole::Lg)
                                .child(EmptyState::new("Pick a chat").compact(true)),
                        ),
                    );

                let settings = SettingsLayout::new(layout)
                    .header(PageHeader::new("Settings", metrics))
                    .nav(Panel::new(metrics).child(div().child("Appearance")))
                    .child(Section::new("General", metrics).child(ToggleRow::new(
                        "toggle-bg",
                        "Background",
                        true,
                        metrics,
                    )));

                let toast = OverlayLayer::toast_stack(metrics)
                    .id("toast-stack")
                    .child(NoticeToast::new(1, "Saved", metrics).tone(NoticeTone::Info));

                let modal = OverlayLayer::modal(metrics)
                    .id("modal-layer")
                    .on_dismiss(|_, _, _| {})
                    .child(Card::new(metrics).child(div().child("Confirm")));

                div()
                    .size_full()
                    .relative()
                    .child(split)
                    .child(settings)
                    .child(modal)
                    .child(toast)
            }
        }

        let handle = cx.open_window(size(px(1200.0), px(800.0)), |_, _| HierarchyView {
            viewport: size(px(1200.0), px(800.0)),
            panel: MobilePanel::ChatList,
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();

        // Switch to Mobile with sidebar shown (bottom NavRailLayer)
        handle
            .update(&mut visual, |view, _, cx| {
                view.viewport = size(px(420.0), px(720.0));
                view.panel = MobilePanel::ChatList;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();

        // Switch to Mobile chat stage (sidebar & bottom bar hidden)
        handle
            .update(&mut visual, |view, _, cx| {
                view.panel = MobilePanel::Chat;
                cx.notify();
            })
            .unwrap();
        visual.run_until_parked();
    }
}
