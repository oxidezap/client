#![allow(dead_code)]
//! Unified layout responsiveness primitives driven by [`Metrics`].
//!
//! Breakpoints, column counts, stack orientation, split visibility, and pane
//! dimensions all resolve from the active [`Metrics`] snapshot so zoom and
//! density changes move chrome and thresholds together.

use gpui::{
    AnyElement, App, Div, IntoElement, ParentElement, Pixels, RenderOnce, Size, Styled as _,
    Window, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;

use crate::theme::Metrics;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Breakpoint {
    Mobile,
    Tablet,
    Desktop,
}

impl Breakpoint {
    /// Resolves which layout tier a window of `width` can carry under `metrics`.
    pub fn from_width(width: Pixels, metrics: &Metrics) -> Self {
        if width < metrics.breakpoint_mobile() {
            Self::Mobile
        } else if width < metrics.breakpoint_tablet() {
            Self::Tablet
        } else {
            Self::Desktop
        }
    }

    pub fn is_mobile(&self) -> bool {
        matches!(self, Self::Mobile)
    }

    pub fn is_tablet(&self) -> bool {
        matches!(self, Self::Tablet)
    }

    pub fn is_desktop(&self) -> bool {
        matches!(self, Self::Desktop)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum MobilePanel {
    #[default]
    ChatList,
    Chat,
}

impl MobilePanel {
    pub fn is_chat_list(&self) -> bool {
        matches!(self, Self::ChatList)
    }

    pub fn is_chat(&self) -> bool {
        matches!(self, Self::Chat)
    }
}

/// The viewport facts and the resolved design scale, together.
#[derive(Debug, Clone, Copy)]
pub struct ResponsiveLayout {
    breakpoint: Breakpoint,
    mobile_panel: MobilePanel,
    viewport: Size<Pixels>,
    metrics: Metrics,
    sidebar_width_override: Option<Pixels>,
}

impl ResponsiveLayout {
    const MAX_BUBBLE_WIDTH_MOBILE_RATIO: f32 = 0.85;
    const MAX_MEDIA_SIZE_MOBILE_RATIO: f32 = 0.75;

    pub fn new(viewport: Size<Pixels>, mobile_panel: MobilePanel, metrics: Metrics) -> Self {
        Self {
            breakpoint: Breakpoint::from_width(viewport.width, &metrics),
            mobile_panel,
            viewport,
            metrics,
            sidebar_width_override: None,
        }
    }

    pub fn with_sidebar_width(mut self, width: Option<Pixels>) -> Self {
        self.sidebar_width_override = width;
        self
    }

    pub fn sidebar_width_bounds(&self) -> (f32, f32) {
        // Every term scales with the base font, so `min` stays below
        // `max` at any zoom: with the ceiling fixed in device pixels a
        // large base font scaled the minimum past it and this clamp —
        // and the one on a dragged width below — panicked.
        let min = f32::from(
            self.metrics
                .sidebar_width_min()
                .max(self.metrics.sidebar_width_drag_min()),
        );
        let max = (f32::from(self.viewport.width) * 0.48).clamp(
            min + f32::from(self.metrics.sidebar_width_drag_travel()),
            f32::from(self.metrics.sidebar_width_drag_max()),
        );
        (min, max)
    }

    /// Declaratively selects a value for the active [`Breakpoint`].
    pub fn pick<T>(&self, mobile: T, tablet: T, desktop: T) -> T {
        match self.breakpoint {
            Breakpoint::Mobile => mobile,
            Breakpoint::Tablet => tablet,
            Breakpoint::Desktop => desktop,
        }
    }

    /// The window this layout describes.
    pub fn viewport(&self) -> Size<Pixels> {
        self.viewport
    }

    /// The active design scale: spacing, radii, type steps and control frames.
    pub fn metrics(&self) -> &Metrics {
        &self.metrics
    }

    pub fn breakpoint(&self) -> Breakpoint {
        self.breakpoint
    }

    pub fn is_mobile(&self) -> bool {
        self.breakpoint.is_mobile()
    }

    pub fn is_tablet(&self) -> bool {
        self.breakpoint.is_tablet()
    }

    pub fn is_desktop(&self) -> bool {
        self.breakpoint.is_desktop()
    }

    pub fn is_compact(&self) -> bool {
        self.is_mobile() || self.is_tablet()
    }

    pub fn mobile_panel(&self) -> MobilePanel {
        self.mobile_panel
    }

    pub fn show_sidebar(&self) -> bool {
        match self.breakpoint {
            Breakpoint::Desktop | Breakpoint::Tablet => true,
            Breakpoint::Mobile => self.mobile_panel.is_chat_list(),
        }
    }

    pub fn show_chat_area(&self) -> bool {
        match self.breakpoint {
            Breakpoint::Desktop | Breakpoint::Tablet => true,
            Breakpoint::Mobile => self.mobile_panel.is_chat(),
        }
    }

    pub fn show_back_button(&self) -> bool {
        self.is_mobile() && self.mobile_panel.is_chat()
    }

    /// Whether the header has room to show its actions as buttons.
    pub fn show_call_buttons(&self) -> bool {
        self.viewport.width >= self.metrics.breakpoint_header_actions()
    }

    pub fn sidebar_width(&self) -> Pixels {
        let (min_w, max_w) = self.sidebar_width_bounds();
        match self.breakpoint {
            Breakpoint::Desktop => self.sidebar_width_override.map_or_else(
                || self.metrics.sidebar_width(),
                |w| Pixels::from(f32::from(w).clamp(min_w, max_w)),
            ),
            Breakpoint::Tablet => self.sidebar_width_override.map_or_else(
                || {
                    (self.viewport.width * 0.35).clamp(
                        self.metrics.sidebar_width_min(),
                        self.metrics.sidebar_width_compact(),
                    )
                },
                |w| Pixels::from(f32::from(w).clamp(min_w, max_w)),
            ),
            Breakpoint::Mobile => self.viewport.width,
        }
    }

    /// The conversation header height.
    pub fn header_height(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.mobile_header_height()
        } else {
            self.metrics.header_height()
        }
    }

    pub fn chat_item_height(&self) -> Pixels {
        self.metrics.chat_row_height()
    }

    pub fn avatar_size(&self) -> Pixels {
        self.metrics.avatar_row()
    }

    /// The composer's height.
    pub fn input_area_height(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.composer_height_mobile()
        } else {
            self.metrics.composer_height()
        }
    }

    pub fn max_bubble_width(&self) -> Pixels {
        let available = (self.chat_area_width()
            - f32::from(self.conversation_padding() * 2.0)
            - f32::from(self.metrics.icon_button() * 2.0))
        .max(180.0);
        let phone_cap = f32::from(self.metrics.bubble_max_width_phone()).min(available);
        let desktop_max = f32::from(self.metrics.bubble_max_width());
        let width = match self.breakpoint {
            Breakpoint::Desktop => (available * 0.65)
                .clamp(phone_cap, (desktop_max * 1.35).max(phone_cap))
                .min(available),
            Breakpoint::Tablet => (available * 0.74)
                .clamp(phone_cap, (desktop_max * 1.15).max(phone_cap))
                .min(available),
            Breakpoint::Mobile => (available * 0.88).min(phone_cap).min(available),
        };
        Pixels::from(width)
    }

    pub fn channel_feed_max_width(&self) -> Pixels {
        let available =
            (self.chat_area_width() - f32::from(self.conversation_padding() * 2.0)).max(0.0);
        let cap = f32::from(self.metrics.bubble_max_width()) * 1.8;
        Pixels::from((available * 0.94).min(cap))
    }

    pub fn status_card_size(&self) -> (Pixels, Pixels) {
        let m = self.metrics;
        let controls = (m.icon_button() + m.space_lg() + m.space_xl()) * 2.0;
        let width = (Pixels::from(self.chat_area_width()) - controls).max(Pixels::ZERO);
        let height = (self.viewport.height - m.space_lg() * 2.0).max(Pixels::ZERO);
        let h = (self.viewport.height * 0.9)
            .max(m.status_card_min_height())
            .min(m.status_card_max_height())
            .min(height);
        let w = (h * 0.56)
            .max(m.status_card_min_width())
            .min(m.status_card_max_width())
            .min(width);
        (w, h)
    }

    pub fn channel_media_bounds(&self, has_composer: bool) -> (f32, f32) {
        let w = f32::from(self.channel_feed_max_width() - self.metrics.bubble_padding_x() * 2.0);
        let viewport = f32::from(self.viewport.height);
        let reserved = self.header_height()
            + if has_composer {
                self.input_area_height()
            } else {
                Pixels::ZERO
            }
            + self.metrics.bubble_padding_y() * 2.0
            + self.metrics.line_height_body();
        let available = (viewport - f32::from(reserved)).max(0.0);
        let h = (viewport * 0.72)
            .min(available)
            .min(f32::from(self.metrics.media_max_size() * 2.0));
        (w.max(0.0), h.max(0.0))
    }

    pub fn max_media_bounds(&self) -> (f32, f32) {
        let bubble_inner = (f32::from(self.max_bubble_width())
            - f32::from(self.metrics.bubble_padding_x() * 2.0))
        .max(120.0);
        let max_width = bubble_inner.min(f32::from(self.metrics.media_max_size()) * 1.55);
        let max_height = (f32::from(self.viewport.height) * 0.56).clamp(
            f32::from(self.metrics.media_max_size_compact()) * 0.65,
            f32::from(self.metrics.media_max_size()) * 1.55,
        );
        (max_width, max_height)
    }

    pub fn max_media_size(&self) -> f32 {
        self.max_media_bounds().0
    }

    /// A fixed sticker canvas, capped to the space beside the hover actions.
    pub fn sticker_size(&self) -> f32 {
        let metrics = &self.metrics;
        let actions = metrics.icon_button() * 3.0 + metrics.space_xxs() * 2.0;
        let rail = if self.is_mobile() {
            0.0
        } else {
            f32::from(metrics.icon_button() + metrics.space_lg())
        };
        let available = self.chat_area_width()
            - rail
            - f32::from(self.conversation_padding() * 2.0 + actions + metrics.space_md());
        let content = available.min(f32::from(self.max_bubble_width()))
            - f32::from(metrics.bubble_padding_x() * 2.0);
        f32::from(metrics.sticker_size()).min(content.max(0.0))
    }

    pub fn chat_area_width(&self) -> f32 {
        f32::from(match self.breakpoint {
            Breakpoint::Desktop | Breakpoint::Tablet => self.viewport.width - self.sidebar_width(),
            Breakpoint::Mobile => self.viewport.width,
        })
    }

    pub fn message_list_width(&self) -> f32 {
        self.chat_area_width() - f32::from(self.padding()) * 2.0 - f32::from(self.gap())
    }

    pub fn min_touch_target(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.touch_target()
        } else {
            self.metrics.icon_button()
        }
    }

    pub fn icon_button_size(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.touch_target()
        } else {
            self.metrics.icon_button()
        }
    }

    pub fn padding(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.space_lg()
        } else {
            self.metrics.space_xl()
        }
    }

    pub fn conversation_padding(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.space_lg()
        } else {
            self.metrics.space_xxxl()
        }
    }

    pub fn conversation_gap(&self) -> Pixels {
        self.metrics.space_xl()
    }

    pub fn padding_small(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.space_md()
        } else {
            self.metrics.space_lg()
        }
    }

    pub fn gap(&self) -> Pixels {
        if self.is_mobile() {
            self.metrics.space_md()
        } else {
            self.metrics.space_lg()
        }
    }
}

/// Declarative `ParentElement` grid that adapts its column count to the active
/// [`Breakpoint`] with `Metrics`-scaled gaps.
#[derive(IntoElement)]
pub struct ResponsiveGrid {
    breakpoint: Breakpoint,
    cols: [u16; 3],
    gap: Pixels,
    children: Vec<AnyElement>,
}

impl ResponsiveGrid {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            breakpoint: layout.breakpoint(),
            cols: [1, 2, 3],
            gap: layout.gap(),
            children: Vec::new(),
        }
    }

    pub fn cols(mut self, mobile: u16, tablet: u16, desktop: u16) -> Self {
        self.cols = [mobile.max(1), tablet.max(1), desktop.max(1)];
        self
    }

    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    /// Pure-logic helper returning the column count for `breakpoint`.
    pub fn columns_for(cols: [u16; 3], breakpoint: Breakpoint) -> u16 {
        match breakpoint {
            Breakpoint::Mobile => cols[0].max(1),
            Breakpoint::Tablet => cols[1].max(1),
            Breakpoint::Desktop => cols[2].max(1),
        }
    }

    /// Active column count for this grid's configured breakpoint.
    pub fn active_columns(&self) -> u16 {
        Self::columns_for(self.cols, self.breakpoint)
    }
}

impl ParentElement for ResponsiveGrid {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ResponsiveGrid {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let col_count = self.active_columns();
        let grid: Div = div().w_full().grid().grid_cols(col_count).gap(self.gap);
        grid.children(self.children)
    }
}

/// Declarative `ParentElement` container that stacks vertically on [`Breakpoint::Mobile`]
/// (or optionally [`Breakpoint::Tablet`]) and lays out horizontally on wider viewports.
#[derive(IntoElement)]
pub struct ResponsiveStack {
    breakpoint: Breakpoint,
    stack_on_tablet: bool,
    gap: Pixels,
    children: Vec<AnyElement>,
}

impl ResponsiveStack {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            breakpoint: layout.breakpoint(),
            stack_on_tablet: false,
            gap: layout.gap(),
            children: Vec::new(),
        }
    }

    pub fn stack_on_tablet(mut self, vertical: bool) -> Self {
        self.stack_on_tablet = vertical;
        self
    }

    pub fn gap(mut self, gap: Pixels) -> Self {
        self.gap = gap;
        self
    }

    /// Pure-logic check for whether a stack is vertical at `breakpoint`.
    pub fn is_vertical(breakpoint: Breakpoint) -> bool {
        breakpoint.is_mobile()
    }

    pub fn vertical(&self) -> bool {
        self.breakpoint.is_mobile() || (self.stack_on_tablet && self.breakpoint.is_tablet())
    }
}

impl ParentElement for ResponsiveStack {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for ResponsiveStack {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let vertical = self.vertical();
        let base = div().flex().gap(self.gap);
        let oriented = if vertical {
            base.flex_col()
        } else {
            base.flex_row()
        };
        oriented.children(self.children)
    }
}

/// Coordinates sidebar and stage pane visibility, sidebar width, and boundary
/// ownership from [`ResponsiveLayout`].
#[derive(IntoElement)]
pub struct AdaptiveSplit {
    layout: ResponsiveLayout,
    rail: Option<AnyElement>,
    sidebar: Option<AnyElement>,
    stage: Option<AnyElement>,
    sidebar_border: bool,
    extra_children: Vec<AnyElement>,
}

impl AdaptiveSplit {
    pub fn new(layout: ResponsiveLayout) -> Self {
        Self {
            layout,
            rail: None,
            sidebar: None,
            stage: None,
            sidebar_border: true,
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
}

impl ParentElement for AdaptiveSplit {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.extra_children.extend(elements);
    }
}

impl RenderOnce for AdaptiveSplit {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_mobile = self.layout.is_mobile();
        let show_sidebar = self.layout.show_sidebar();
        let show_stage = self.layout.show_chat_area();
        let sidebar_width = self.layout.sidebar_width();

        let sidebar_slot = self.sidebar.filter(|_| show_sidebar).map(|sidebar| {
            div()
                .h_full()
                .when(is_mobile, |el| el.w_full().flex_1().min_h(Pixels::ZERO))
                .when(!is_mobile, |el| {
                    el.w(sidebar_width)
                        .flex_shrink_0()
                        .when(self.sidebar_border, |el| {
                            el.border_r_1().border_color(cx.theme().border)
                        })
                })
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(sidebar)
        });

        let stage_slot = self.stage.filter(|_| show_stage).map(|stage| {
            div()
                .flex_1()
                .h_full()
                .min_w(Pixels::ZERO)
                .min_h(Pixels::ZERO)
                .overflow_hidden()
                .flex()
                .flex_col()
                .child(stage)
                .children(self.extra_children)
        });

        if is_mobile {
            div()
                .size_full()
                .flex()
                .flex_col()
                .min_w(Pixels::ZERO)
                .min_h(Pixels::ZERO)
                .children(sidebar_slot)
                .children(stage_slot)
                .children(self.rail.filter(|_| show_sidebar))
        } else {
            let metrics = *self.layout.metrics();
            div()
                .size_full()
                .flex()
                .flex_row()
                .min_w(Pixels::ZERO)
                .min_h(Pixels::ZERO)
                .bg(crate::ui::SurfaceRole::Rail.bg(cx))
                .children(self.rail)
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .h_full()
                        .flex()
                        .flex_row()
                        .rounded_tl(metrics.radius_xl())
                        .border_t_1()
                        .border_l_1()
                        .border_color(crate::ui::parts::border_subtle(cx))
                        .overflow_hidden()
                        .children(sidebar_slot)
                        .children(stage_slot),
                )
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::metrics::Density;
    use gpui::{Render, TestAppContext, px, size};

    #[test]
    fn channel_media_fits_the_remaining_height_at_every_zoom() {
        for rem in [10.0, 16.0, 24.0, 32.0] {
            for height in [0.0, 120.0, 400.0, 720.0, 1440.0] {
                let metrics = Metrics::new(rem, Density::Comfortable);
                let layout =
                    ResponsiveLayout::new(size(px(840.0), px(height)), MobilePanel::Chat, metrics);
                let (w, h) = layout.channel_media_bounds(true);
                assert!(w >= 0.0 && w <= f32::from(layout.channel_feed_max_width()));
                assert!(h >= 0.0 && h <= height * 0.72);
                assert!(
                    h <= (height - f32::from(layout.header_height() + layout.input_area_height()))
                        .max(0.0)
                );
            }
        }
    }

    #[test]
    fn read_only_media_uses_the_missing_composers_space() {
        for rem in [10.0, 16.0, 24.0] {
            let metrics = Metrics::new(rem, Density::Comfortable);
            let layout =
                ResponsiveLayout::new(size(px(840.0), px(10.0 * rem)), MobilePanel::Chat, metrics);
            let (_, read_only) = layout.channel_media_bounds(false);
            let (_, posting) = layout.channel_media_bounds(true);
            assert!(read_only > posting && read_only > 0.0);
        }
    }

    #[test]
    fn status_cards_scale_and_fit_short_viewports() {
        for rem in [10.0, 16.0, 24.0] {
            let m = Metrics::new(rem, Density::Comfortable);
            let large = ResponsiveLayout::new(size(px(3000.0), px(2300.0)), MobilePanel::Chat, m);
            let (w, h) = large.status_card_size();
            assert_eq!(h, m.status_card_max_height());
            assert!(w >= m.status_card_min_width() && w <= m.status_card_max_width());
            let small = ResponsiveLayout::new(size(px(340.0), px(200.0)), MobilePanel::Chat, m);
            let (w, h) = small.status_card_size();
            assert!(w > Pixels::ZERO && w <= px(340.0));
            assert!(h > Pixels::ZERO && h <= px(200.0));
        }
    }

    #[test]
    fn breakpoint_and_layout_scale_across_zoom_and_density() {
        for density in Density::ALL {
            for rem in [10.0_f32, 16.0, 24.0, 32.0] {
                let metrics = Metrics::new(rem, density);
                let mobile_edge = metrics.breakpoint_mobile();
                let tablet_edge = metrics.breakpoint_tablet();

                assert_eq!(
                    Breakpoint::from_width(mobile_edge - px(1.0), &metrics),
                    Breakpoint::Mobile
                );
                assert_eq!(
                    Breakpoint::from_width(mobile_edge, &metrics),
                    Breakpoint::Tablet
                );
                assert_eq!(
                    Breakpoint::from_width(tablet_edge - px(1.0), &metrics),
                    Breakpoint::Tablet
                );
                assert_eq!(
                    Breakpoint::from_width(tablet_edge, &metrics),
                    Breakpoint::Desktop
                );

                let mobile_list = ResponsiveLayout::new(
                    size(mobile_edge - px(40.0), px(720.0)),
                    MobilePanel::ChatList,
                    metrics,
                );
                assert_eq!(mobile_list.pick("m", "t", "d"), "m");
                assert!(mobile_list.show_sidebar());
                assert!(!mobile_list.show_chat_area());
                assert!(!mobile_list.show_back_button());
                assert_eq!(mobile_list.min_touch_target(), metrics.touch_target());

                let mobile_chat = ResponsiveLayout::new(
                    size(mobile_edge - px(40.0), px(720.0)),
                    MobilePanel::Chat,
                    metrics,
                );
                assert!(!mobile_chat.show_sidebar());
                assert!(mobile_chat.show_chat_area());
                assert!(mobile_chat.show_back_button());

                let tablet = ResponsiveLayout::new(
                    size(mobile_edge + px(40.0), px(800.0)),
                    MobilePanel::ChatList,
                    metrics,
                );
                assert_eq!(tablet.pick("m", "t", "d"), "t");
                assert!(tablet.show_sidebar());
                assert!(tablet.show_chat_area());
                assert!(!tablet.show_back_button());
                assert!(tablet.sidebar_width() >= metrics.sidebar_width_min());
                assert!(tablet.sidebar_width() <= metrics.sidebar_width_compact());

                let desktop = ResponsiveLayout::new(
                    size(tablet_edge + px(200.0), px(900.0)),
                    MobilePanel::ChatList,
                    metrics,
                );
                assert_eq!(desktop.pick("m", "t", "d"), "d");
                assert!(desktop.show_sidebar());
                assert!(desktop.show_chat_area());
                assert_eq!(desktop.sidebar_width(), metrics.sidebar_width());
                // The drag bounds stay ordered at every zoom, and a
                // dragged width outside them lands on the nearer end
                // rather than panicking in the clamp.
                let (drag_min, drag_max) = desktop.sidebar_width_bounds();
                assert!(drag_min < drag_max, "{drag_min} !< {drag_max}");
                assert_eq!(
                    desktop.with_sidebar_width(Some(px(0.0))).sidebar_width(),
                    px(drag_min)
                );
                assert_eq!(
                    desktop
                        .with_sidebar_width(Some(px(f32::MAX)))
                        .sidebar_width(),
                    px(drag_max)
                );
                assert!(desktop.sticker_size() >= 0.0);
                assert!(desktop.max_bubble_width() >= tablet.max_bubble_width());
            }
        }
    }

    #[test]
    fn responsive_grid_and_stack_adapt_to_breakpoints() {
        let metrics = Metrics::new(16.0, Density::Comfortable);
        let mobile =
            ResponsiveLayout::new(size(px(420.0), px(720.0)), MobilePanel::ChatList, metrics);
        let tablet =
            ResponsiveLayout::new(size(px(720.0), px(800.0)), MobilePanel::ChatList, metrics);
        let desktop =
            ResponsiveLayout::new(size(px(1200.0), px(800.0)), MobilePanel::ChatList, metrics);

        assert_eq!(
            ResponsiveGrid::columns_for([1, 2, 4], Breakpoint::Mobile),
            1
        );
        assert_eq!(
            ResponsiveGrid::columns_for([1, 2, 4], Breakpoint::Tablet),
            2
        );
        assert_eq!(
            ResponsiveGrid::columns_for([1, 2, 4], Breakpoint::Desktop),
            4
        );
        assert_eq!(
            ResponsiveGrid::columns_for([0, 0, 0], Breakpoint::Mobile),
            1
        );

        assert_eq!(
            ResponsiveGrid::new(mobile).cols(1, 2, 3).active_columns(),
            1
        );
        assert_eq!(
            ResponsiveGrid::new(tablet).cols(1, 2, 3).active_columns(),
            2
        );
        assert_eq!(
            ResponsiveGrid::new(desktop).cols(1, 2, 3).active_columns(),
            3
        );

        assert!(ResponsiveStack::is_vertical(Breakpoint::Mobile));
        assert!(!ResponsiveStack::is_vertical(Breakpoint::Tablet));
        assert!(!ResponsiveStack::is_vertical(Breakpoint::Desktop));

        assert!(ResponsiveStack::new(mobile).vertical());
        assert!(!ResponsiveStack::new(tablet).vertical());
        assert!(
            ResponsiveStack::new(tablet)
                .stack_on_tablet(true)
                .vertical()
        );
        assert!(
            !ResponsiveStack::new(desktop)
                .stack_on_tablet(true)
                .vertical()
        );
    }

    #[gpui::test]
    fn responsive_containers_render_across_all_breakpoints(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct ResponsiveView {
            viewport: Size<Pixels>,
            panel: MobilePanel,
        }
        impl Render for ResponsiveView {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                let metrics = Metrics::default();
                let layout = ResponsiveLayout::new(self.viewport, self.panel, metrics);
                div().size_full().child(
                    AdaptiveSplit::new(layout)
                        .rail(div().child("rail"))
                        .sidebar(div().child("sidebar"))
                        .stage(
                            div()
                                .child(
                                    ResponsiveGrid::new(layout)
                                        .cols(1, 2, 3)
                                        .child(div().child("a"))
                                        .child(div().child("b")),
                                )
                                .child(
                                    ResponsiveStack::new(layout)
                                        .stack_on_tablet(true)
                                        .child(div().child("x"))
                                        .child(div().child("y")),
                                ),
                        ),
                )
            }
        }

        let cases = [
            (size(px(420.0), px(720.0)), MobilePanel::ChatList),
            (size(px(420.0), px(720.0)), MobilePanel::Chat),
            (size(px(720.0), px(800.0)), MobilePanel::ChatList),
            (size(px(1200.0), px(800.0)), MobilePanel::ChatList),
        ];

        let handle = cx.open_window(size(px(1200.0), px(800.0)), |_, _| ResponsiveView {
            viewport: size(px(1200.0), px(800.0)),
            panel: MobilePanel::ChatList,
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);

        for (viewport, panel) in cases {
            handle
                .update(&mut visual, |view, _, cx| {
                    view.viewport = viewport;
                    view.panel = panel;
                    cx.notify();
                })
                .unwrap();
            visual.run_until_parked();
        }
    }
}
