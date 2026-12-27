//! Universal SubChild container primitives (`Panel`, `Section`, `Card`,
//! `ScrollPane`, `DrawerLayer`, `ModalDialog`).

use std::rc::Rc;

use gpui::{
    AnyElement, App, ClickEvent, ElementId, FocusHandle, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::FocusTrapElement as _;

use crate::theme::Metrics;

use crate::ui::layers::{LayerNode, LayerTier, OverlayLayer};
use crate::ui::modifiers::{RadiusRole, SpacingScale, SurfaceRole};
use crate::ui::motion::{TransitionKind, animate_layer};
use crate::ui::parts;

type ClickFn = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App)>;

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

    #[allow(dead_code, reason = "universal builder API")]
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width.max(Pixels::ZERO));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn padding(mut self, padding: SpacingScale) -> Self {
        self.padding = padding;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn border_top(mut self, enabled: bool) -> Self {
        self.border_top = enabled;
        self
    }

    pub fn border_right(mut self, enabled: bool) -> Self {
        self.border_right = enabled;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn border_bottom(mut self, enabled: bool) -> Self {
        self.border_bottom = enabled;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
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

    #[allow(dead_code, reason = "universal builder API")]
    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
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

    #[allow(dead_code, reason = "universal builder API")]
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
        let hover_border = theme.primary.opacity(0.45);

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

    #[allow(dead_code, reason = "universal builder API")]
    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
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

/// Side/inspector or full-pane detail drawer container (`ParentElement`) with
/// optional header and footer.
#[derive(IntoElement)]
pub struct DrawerLayer {
    id: Option<ElementId>,
    metrics: Metrics,
    width: Pixels,
    fill: bool,
    surface: SurfaceRole,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
    bordered: bool,
    gap: SpacingScale,
    children: Vec<AnyElement>,
}

impl LayerNode for DrawerLayer {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl DrawerLayer {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            id: None,
            metrics,
            width: metrics.sidebar_width(),
            fill: false,
            surface: SurfaceRole::Sidebar,
            header: None,
            footer: None,
            bordered: true,
            gap: SpacingScale::Zero,
            children: Vec::new(),
        }
    }

    pub fn id(mut self, id: impl Into<ElementId>) -> Self {
        self.id = Some(id.into());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width.max(Pixels::ZERO);
        self.fill = false;
        self
    }

    /// Fill the available pane width instead of using a fixed sidebar width.
    pub fn fill(mut self, fill: bool) -> Self {
        self.fill = fill;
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

    #[allow(dead_code, reason = "universal builder API")]
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn gap(mut self, gap: SpacingScale) -> Self {
        self.gap = gap;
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
        let gap = self.gap.resolve(&self.metrics);

        let body = div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .overflow_hidden()
            .flex()
            .flex_col()
            .when(gap > Pixels::ZERO, |el| el.gap(gap))
            .children(self.children);

        let shell = div()
            .h_full()
            .when(self.fill, |el| el.flex_1().min_w(Pixels::ZERO))
            .when(!self.fill, |el| el.w(self.width).flex_shrink_0())
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .when(self.bordered, |el| {
                el.border_l_1().border_color(theme.border)
            })
            .flex()
            .flex_col()
            .children(self.header)
            .child(body)
            .children(self.footer);

        match self.id {
            Some(id) => shell.id(id).into_any_element(),
            None => shell.into_any_element(),
        }
    }
}

/// Centered, scroll-isolated modal dialog shell built on [`OverlayLayer`].
#[derive(IntoElement)]
pub struct ModalDialog {
    id: ElementId,
    metrics: Metrics,
    width: Option<Pixels>,
    height: Option<Pixels>,
    max_width: Option<Pixels>,
    max_height: Option<Pixels>,
    surface: SurfaceRole,
    radius: RadiusRole,
    padding: SpacingScale,
    scrim_opacity: f32,
    header: Option<AnyElement>,
    footer: Option<AnyElement>,
    focus_handle: Option<FocusHandle>,
    selector: Option<SharedString>,
    on_dismiss: Option<ClickFn>,
    on_card_click: Option<ClickFn>,
    children: Vec<AnyElement>,
}

impl LayerNode for ModalDialog {
    const TIER: LayerTier = LayerTier::SubChild;
}

impl ModalDialog {
    pub fn new(id: impl Into<ElementId>, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            metrics,
            width: None,
            height: None,
            max_width: None,
            max_height: None,
            surface: SurfaceRole::Elevated,
            radius: RadiusRole::Xl,
            padding: SpacingScale::Zero,
            scrim_opacity: 0.62,
            header: None,
            footer: None,
            focus_handle: None,
            selector: None,
            on_dismiss: None,
            on_card_click: None,
            children: Vec::new(),
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width.max(Pixels::ZERO));
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height.max(Pixels::ZERO));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width.max(Pixels::ZERO));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn max_height(mut self, max_height: Pixels) -> Self {
        self.max_height = Some(max_height.max(Pixels::ZERO));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn padding(mut self, padding: SpacingScale) -> Self {
        self.padding = padding;
        self
    }

    pub fn scrim_opacity(mut self, opacity: f32) -> Self {
        self.scrim_opacity = opacity.clamp(0.0, 1.0);
        self
    }

    pub fn header(mut self, header: impl IntoElement) -> Self {
        self.header = Some(header.into_any_element());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn footer(mut self, footer: impl IntoElement) -> Self {
        self.footer = Some(footer.into_any_element());
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn focus_handle(mut self, handle: FocusHandle) -> Self {
        self.focus_handle = Some(handle);
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn debug_selector(mut self, selector: impl Into<SharedString>) -> Self {
        self.selector = Some(selector.into());
        self
    }

    pub fn on_dismiss(mut self, f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static) -> Self {
        self.on_dismiss = Some(Rc::new(f));
        self
    }

    pub fn on_card_click(
        mut self,
        f: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_card_click = Some(Rc::new(f));
        self
    }
}

impl ParentElement for ModalDialog {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ModalDialog {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = self.metrics;
        let pad = self.padding.resolve(&metrics);
        let backdrop_id = SharedString::from(format!("{}-backdrop", self.id));
        let card_id = SharedString::from(format!("{}-card", self.id));
        let trap_id = SharedString::from(format!("{}-trap", self.id));
        let anim_id = SharedString::from(format!("{}-anim", self.id));
        let selector = self.selector;
        let on_dismiss = self.on_dismiss;
        let on_card_click = self.on_card_click;

        let card = div()
            .id(card_id)
            .when_some(selector, |el, s| el.debug_selector(move || s.to_string()))
            .when_some(self.width, |el, w| el.w(w))
            .when_some(self.height, |el, h| el.h(h))
            .when_some(self.max_width, |el, w| el.max_w(w))
            .when_some(self.max_height, |el, h| el.max_h(h))
            .when(self.width.is_none(), |el| el.w_full())
            .max_w_full()
            .max_h_full()
            .overflow_hidden()
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&metrics)),
            })
            .bg(self.surface.bg(cx))
            .text_color(self.surface.fg(cx))
            .border_1()
            .border_color(theme.border)
            .shadow_lg()
            .when(pad > Pixels::ZERO, |el| el.p(pad))
            .flex()
            .flex_col()
            .relative()
            .on_scroll(|_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(move |ev, window, cx| {
                cx.stop_propagation();
                if let Some(cb) = &on_card_click {
                    cb(ev, window, cx);
                }
            })
            .children(self.header)
            .children(self.children)
            .children(self.footer);

        let card = match self.focus_handle {
            Some(handle) => card
                .track_focus(&handle)
                .focus_trap(trap_id, &handle)
                .into_any_element(),
            None => card.into_any_element(),
        };

        OverlayLayer::fullscreen(metrics)
            .id(self.id)
            .scrim(false)
            .child(
                div()
                    .id(backdrop_id)
                    .size_full()
                    .bg(parts::scrim(cx).opacity(self.scrim_opacity))
                    .flex()
                    .items_center()
                    .justify_center()
                    .p(metrics.space_xl())
                    .occlude()
                    .on_scroll(|_, _, cx| cx.stop_propagation())
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(move |ev, window, cx| {
                        cx.stop_propagation();
                        if let Some(cb) = &on_dismiss {
                            cb(ev, window, cx);
                        }
                    })
                    .child(animate_layer(
                        anim_id,
                        TransitionKind::Overlay,
                        metrics,
                        card,
                    )),
            )
    }
}
