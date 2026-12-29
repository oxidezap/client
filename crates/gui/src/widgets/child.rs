//! Tier 2 (`Child`): Structural regions (`Card`, `Region`, `SplitRegion`).

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, BoxShadow, Hsla, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString, Styled as _, Window, div,
    point, prelude::FluentBuilder as _,
};

use super::hierarchy::{
    Align, ChildElement, Children, Rhythm, SubElement, SurfaceDepth, rhythm_gap, surface_bg,
};
use super::motion::{THEME_MS, ease_out_cubic, lerp_hsla};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

/// Elevated focal container inside a [`Stage`](super::Stage). Accepts [`SubElement`]s.
#[derive(IntoElement)]
pub struct Card {
    id: Option<SharedString>,
    depth: SurfaceDepth,
    rhythm: Rhythm,
    align: Align,
    max_width: Option<Pixels>,
    bordered: bool,
    shadowed: bool,
    padded: bool,
    surface_transition: Option<(u64, Hsla, Hsla)>,
    children: Children,
}

impl Card {
    pub fn new() -> Self {
        Self {
            id: None,
            depth: SurfaceDepth::Elevated,
            rhythm: Rhythm::Relaxed,
            align: Align::Stretch,
            max_width: None,
            bordered: true,
            shadowed: true,
            padded: true,
            surface_transition: None,
            children: Vec::new(),
        }
    }

    /// Smoothly cross-fade surface background and border colour on theme switch
    /// with zero movement.
    pub fn surface_transition(
        mut self,
        seq: u64,
        active: bool,
        from_bg: Option<Hsla>,
        from_border: Option<Hsla>,
    ) -> Self {
        if active && let (Some(bg), Some(border)) = (from_bg, from_border) {
            self.surface_transition = Some((seq, bg, border));
        }
        self
    }

    pub fn id(mut self, id: impl Into<SharedString>) -> Self {
        self.id = Some(id.into());
        self
    }

    pub fn depth(mut self, depth: SurfaceDepth) -> Self {
        self.depth = depth;
        self
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width);
        self
    }

    #[allow(dead_code)]
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }

    #[allow(dead_code)]
    pub fn shadowed(mut self, shadowed: bool) -> Self {
        self.shadowed = shadowed;
        self
    }

    #[allow(dead_code)]
    pub fn padded(mut self, padded: bool) -> Self {
        self.padded = padded;
        self
    }

    pub fn child(mut self, child: impl SubElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    #[allow(dead_code)]
    pub fn children(mut self, children: impl IntoIterator<Item = impl SubElement>) -> Self {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }

    #[allow(dead_code)]
    pub fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }

    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl Default for Card {
    fn default() -> Self {
        Self::new()
    }
}

impl ChildElement for Card {}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let bg = surface_bg(self.depth, cx);
        let gap = rhythm_gap(self.rhythm, metrics);
        let is_dark = theme.mode.is_dark();

        let key_shadow = theme.scrim.opacity(if is_dark { 0.45 } else { 0.06 });
        let ambient_shadow = theme.scrim.opacity(if is_dark { 0.25 } else { 0.03 });
        let border = theme.border_subtle;
        let radius = theme.radius_lg;

        let el = div()
            .w_full()
            .flex()
            .flex_col()
            .gap(gap)
            .rounded(radius)
            .when(self.padded, |el| el.p(metrics.space_xl()))
            .when_some(self.max_width, |el, max_w| el.max_w(max_w))
            .when(self.bordered, |el| el.border_1())
            .when(self.shadowed, |el| {
                el.shadow(vec![
                    BoxShadow {
                        color: key_shadow,
                        offset: point(Pixels::ZERO, metrics.space_xxs()),
                        blur_radius: metrics.space_lg(),
                        spread_radius: -metrics.space_xxs(),
                        inset: false,
                    },
                    BoxShadow {
                        color: ambient_shadow,
                        offset: point(Pixels::ZERO, Pixels::ZERO),
                        blur_radius: metrics.space_xs(),
                        spread_radius: Pixels::ZERO,
                        inset: false,
                    },
                ])
            })
            .map(|el| match self.align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el,
            })
            .children(self.children);

        let bordered = self.bordered;
        let animated = if let Some((seq, from_bg, from_border)) = self.surface_transition {
            el.with_animation(
                SharedString::from(format!(
                    "{}-surface-{seq}",
                    self.id.as_deref().unwrap_or("card")
                )),
                Animation::new(Duration::from_millis(THEME_MS)).with_easing(ease_out_cubic),
                move |card, delta| {
                    let next_bg = lerp_hsla(from_bg, bg, delta);
                    let next_border = lerp_hsla(from_border, border, delta);
                    card.bg(next_bg)
                        .when(bordered, |c| c.border_color(next_border))
                },
            )
            .into_any_element()
        } else {
            el.bg(bg)
                .when(bordered, |c| c.border_color(border))
                .into_any_element()
        };

        if let Some(id) = self.id {
            div()
                .id(id)
                .w_full()
                .when_some(self.max_width, |w, m| w.max_w(m))
                .child(animated)
                .into_any_element()
        } else {
            animated
        }
    }
}

/// Flat structural region inside a [`Stage`](super::Stage). Accepts [`SubElement`]s.
#[derive(IntoElement)]
pub struct Region {
    depth: SurfaceDepth,
    rhythm: Rhythm,
    align: Align,
    max_width: Option<Pixels>,
    children: Children,
}

impl Region {
    pub fn new() -> Self {
        Self {
            depth: SurfaceDepth::Canvas,
            rhythm: Rhythm::Loose,
            align: Align::Start,
            max_width: None,
            children: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub fn depth(mut self, depth: SurfaceDepth) -> Self {
        self.depth = depth;
        self
    }

    pub fn rhythm(mut self, rhythm: Rhythm) -> Self {
        self.rhythm = rhythm;
        self
    }

    pub fn align(mut self, align: Align) -> Self {
        self.align = align;
        self
    }

    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width);
        self
    }

    pub fn child(mut self, child: impl SubElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    #[allow(dead_code)]
    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl Default for Region {
    fn default() -> Self {
        Self::new()
    }
}

impl ChildElement for Region {}

impl RenderOnce for Region {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let gap = rhythm_gap(self.rhythm, metrics);

        div()
            .w_full()
            .flex()
            .flex_col()
            .gap(gap)
            .when(self.depth != SurfaceDepth::Canvas, |el| {
                el.bg(surface_bg(self.depth, cx))
                    .rounded(cx.theme().radius_lg)
                    .p(metrics.space_xl())
            })
            .when_some(self.max_width, |el, max_w| el.max_w(max_w))
            .map(|el| match self.align {
                Align::Start => el.items_start(),
                Align::Center => el.items_center(),
                Align::End => el.items_end(),
                Align::Stretch => el,
            })
            .children(self.children)
    }
}

/// Adaptive two-column Tier-2 region that stacks vertically when `compact` is true.
#[derive(IntoElement)]
pub struct SplitRegion {
    left: AnyElement,
    right: AnyElement,
    compact: bool,
    max_width: Option<Pixels>,
}

impl SplitRegion {
    pub fn new(left: impl ChildElement, right: impl ChildElement) -> Self {
        Self {
            left: left.into_any_element(),
            right: right.into_any_element(),
            compact: false,
            max_width: None,
        }
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn max_width(mut self, max_width: Pixels) -> Self {
        self.max_width = Some(max_width);
        self
    }
}

impl ChildElement for SplitRegion {}

impl RenderOnce for SplitRegion {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let gap = metrics.space_xxxl() * if self.compact { 0.75 } else { 1.5 };

        let container = div()
            .w_full()
            .flex()
            .gap(gap)
            .when_some(self.max_width, |el, max_w| el.max_w(max_w));

        if self.compact {
            container
                .flex_col()
                .items_stretch()
                .child(self.left)
                .child(self.right)
        } else {
            container
                .flex_row()
                .items_center()
                .child(div().flex_1().min_w(Pixels::ZERO).child(self.left))
                .child(div().flex_1().min_w(Pixels::ZERO).child(self.right))
        }
    }
}
