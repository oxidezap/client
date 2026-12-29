//! Tier 1 (`Parent`): Root viewport containers (`Stage`, `WindowShell`).

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, Hsla, InteractiveElement as _, IntoElement,
    ParentElement as _, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _,
    Styled as _, Window, div, prelude::FluentBuilder as _,
};

use super::hierarchy::{ChildElement, Children, Rhythm, SurfaceDepth, rhythm_gap, surface_bg};
use super::motion::{THEME_MS, ease_out_cubic, lerp_hsla};
use crate::theme::ActiveProductTheme as _;

/// Root viewport stage anchoring a screen's [`ChildElement`]s.
///
/// Desktop screens can set `.scrollable(false)` so content adapts dynamically
/// to the viewport with zero scrollbar; mobile/compact viewports keep scrolling.
#[derive(IntoElement)]
pub struct Stage {
    id: SharedString,
    depth: SurfaceDepth,
    centered: bool,
    scrollable: bool,
    rhythm: Rhythm,
    bg_transition: Option<(u64, Hsla)>,
    children: Children,
}

impl Stage {
    pub fn centered(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            depth: SurfaceDepth::Canvas,
            centered: true,
            scrollable: true,
            rhythm: Rhythm::Loose,
            bg_transition: None,
            children: Vec::new(),
        }
    }

    #[allow(dead_code)]
    pub fn full(id: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            depth: SurfaceDepth::Canvas,
            centered: false,
            scrollable: true,
            rhythm: Rhythm::Normal,
            bg_transition: None,
            children: Vec::new(),
        }
    }

    /// Control whether the stage allows vertical scrolling.
    pub fn scrollable(mut self, scrollable: bool) -> Self {
        self.scrollable = scrollable;
        self
    }

    /// Smoothly cross-fade the stage background from `from` to the active theme
    /// surface ONLY while `active` is true (zero element movement).
    pub fn bg_transition(mut self, seq: u64, active: bool, from: Option<Hsla>) -> Self {
        if active && let Some(prev) = from {
            self.bg_transition = Some((seq, prev));
        }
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

    pub fn child(mut self, child: impl ChildElement) -> Self {
        self.children.push(child.into_any_element());
        self
    }

    #[allow(dead_code)]
    pub fn children(mut self, children: impl IntoIterator<Item = impl ChildElement>) -> Self {
        self.children
            .extend(children.into_iter().map(IntoElement::into_any_element));
        self
    }

    #[allow(dead_code)]
    pub fn when(self, condition: bool, f: impl FnOnce(Self) -> Self) -> Self {
        if condition { f(self) } else { self }
    }

    #[allow(dead_code)]
    pub fn when_some<T>(self, option: Option<T>, f: impl FnOnce(Self, T) -> Self) -> Self {
        match option {
            Some(value) => f(self, value),
            None => self,
        }
    }
}

impl RenderOnce for Stage {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let bg = surface_bg(self.depth, cx);
        let gap = rhythm_gap(self.rhythm, metrics);
        let pad_v = if self.scrollable {
            metrics.space_xl()
        } else {
            metrics.space_lg()
        };

        let inner = div()
            .w_full()
            .min_h_full()
            .flex()
            .flex_col()
            .gap(gap)
            .px(metrics.space_xxl())
            .py(pad_v)
            .when(self.centered, |el| el.items_center().justify_center())
            .children(self.children);

        let stage = div()
            .id(self.id.clone())
            .size_full()
            .when(self.scrollable, |el| el.overflow_y_scroll())
            .when(!self.scrollable, |el| el.overflow_hidden())
            .child(inner);

        if let Some((seq, from_bg)) = self.bg_transition {
            stage
                .with_animation(
                    SharedString::from(format!("{}-bg-{seq}", self.id)),
                    Animation::new(Duration::from_millis(THEME_MS)).with_easing(ease_out_cubic),
                    move |el, delta| el.bg(lerp_hsla(from_bg, bg, delta)),
                )
                .into_any_element()
        } else {
            stage.bg(bg).into_any_element()
        }
    }
}

/// Top-level window shell combining the optional native titlebar and the active screen body.
#[derive(IntoElement)]
pub struct WindowShell {
    titlebar: Option<AnyElement>,
    body: AnyElement,
}

impl WindowShell {
    pub fn new(body: impl ChildElement) -> Self {
        Self {
            titlebar: None,
            body: body.into_any_element(),
        }
    }

    pub fn titlebar(mut self, titlebar: Option<AnyElement>) -> Self {
        self.titlebar = titlebar;
        self
    }
}

impl RenderOnce for WindowShell {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(surface_bg(SurfaceDepth::Canvas, cx))
            .when_some(self.titlebar, |el, bar| el.child(bar))
            .child(div().flex_1().min_h(Pixels::ZERO).child(self.body))
    }
}
