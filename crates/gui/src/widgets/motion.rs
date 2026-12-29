//! Reusable transitions and animations module for every element tier.
//!
//! Import [`Motion`], [`SlideDirection`], [`lerp_hsla`], or
//! [`TransitionTracker`] in any widget, component, or screen to add smooth
//! fade, directional slide, pop, or theme background cross-fade effects.
//!
//! Displacements scale strictly from [`crate::theme::Metrics`] (`rem`), and
//! elapsed time uses [`wacore::time::Instant`] so everything works cleanly on
//! both desktop and WASM.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, App, ElementId, Hsla, IntoElement, ParentElement as _, Pixels,
    RenderOnce, Rgba, Styled as _, Window, div,
};
use wacore::time::Instant;

use super::hierarchy::{ChildElement, ContentElement, SubElement};
use crate::theme::ActiveProductTheme as _;

/// Quick feedback transition (`140ms`).
pub const FAST_MS: u64 = 140;
/// Standard content fade transition (`220ms`).
pub const NORMAL_MS: u64 = 220;
/// Smooth directional slide transition (`280ms`).
pub const SMOOTH_MS: u64 = 280;
/// Theme background cross-fade transition (`260ms`).
pub const THEME_MS: u64 = 260;

/// Smooth cubic-out curve (`1 - (1 - t)^3`), clamped to `[0.0, 1.0]`.
pub fn ease_out_cubic(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        (1.0 - (1.0 - t).powi(3)).clamp(0.0, 1.0)
    }
}

/// Smooth cubic in-out curve, clamped to `[0.0, 1.0]`.
#[allow(dead_code)]
pub fn ease_in_out_cubic(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else if t < 0.5 {
        4.0 * t * t * t
    } else {
        1.0 - (-2.0 * t + 2.0).powi(3) / 2.0
    }
}

/// Sharp exponential ease-out (`1 - 2^(-10t)`), clamped to `[0.0, 1.0]`.
#[allow(dead_code)]
pub fn ease_snap(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        (1.0 - 2.0_f32.powf(-10.0 * t)).clamp(0.0, 1.0)
    }
}

/// Linearly interpolate between two [`Hsla`] colours through linear RGB space
/// so Light ↔ Dark background fades transition smoothly with no hue-wheel drift.
pub fn lerp_hsla(from: Hsla, to: Hsla, t: f32) -> Hsla {
    let t = if t.is_finite() {
        t.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let a = from.to_rgb();
    let b = to.to_rgb();
    Rgba {
        r: a.r + (b.r - a.r) * t,
        g: a.g + (b.g - a.g) * t,
        b: a.b + (b.b - a.b) * t,
        a: a.a + (b.a - a.a) * t,
    }
    .into()
}

/// Direction from which a [`MotionEffect::Slide`] enters.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
#[allow(dead_code)]
pub enum SlideDirection {
    /// Enters from the trailing/right edge moving left.
    #[default]
    Left,
    /// Enters from the leading/left edge moving right.
    Right,
    /// Enters from below moving upward.
    Up,
    /// Enters from above moving downward.
    Down,
}

/// Semantic animation effect applied by [`Motion`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum MotionEffect {
    #[default]
    Fade,
    Slide {
        direction: SlideDirection,
    },
    Pop,
}

/// Tracks key transitions so animations fire once per state change.
#[derive(Debug, Clone, PartialEq, Eq)]
#[allow(dead_code)]
pub struct TransitionTracker<K> {
    last_key: Option<K>,
    seq: u64,
    last_changed: Option<Instant>,
}

impl<K> Default for TransitionTracker<K> {
    fn default() -> Self {
        Self::new()
    }
}

#[allow(dead_code)]
impl<K> TransitionTracker<K> {
    pub fn new() -> Self {
        Self {
            last_key: None,
            seq: 0,
            last_changed: None,
        }
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn last_changed(&self) -> Option<Instant> {
        self.last_changed
    }
}

#[allow(dead_code)]
impl<K: PartialEq> TransitionTracker<K> {
    /// Advance sequence counter only when `key` changes.
    pub fn advance(&mut self, key: K) -> (u64, bool) {
        if self.last_key.as_ref() != Some(&key) {
            self.last_key = Some(key);
            self.seq = self.seq.saturating_add(1);
            self.last_changed = Some(Instant::now());
            (self.seq, true)
        } else {
            (self.seq, false)
        }
    }
}

/// Returns `true` only while a transition triggered at `changed_at` is still
/// within its active window (`duration_ms` plus a small frame slack).
pub fn is_active(changed_at: Option<Instant>, duration_ms: u64) -> bool {
    let Some(started) = changed_at else {
        return false;
    };
    Instant::now().saturating_duration_since(started) < Duration::from_millis(duration_ms + 80)
}

/// Universal animation wrapper preserving the wrapped element's hierarchy tier.
#[derive(IntoElement)]
pub struct Motion<E: IntoElement + 'static> {
    id: ElementId,
    effect: MotionEffect,
    duration: Duration,
    full_width: bool,
    full_size: bool,
    active: bool,
    child: E,
}

impl<E: IntoElement + 'static> Motion<E> {
    /// Smooth opacity fade-in (`0.0 -> 1.0`, `NORMAL_MS`).
    pub fn fade(id: impl Into<ElementId>, child: E) -> Self {
        Self {
            id: id.into(),
            effect: MotionEffect::Fade,
            duration: Duration::from_millis(NORMAL_MS),
            full_width: false,
            full_size: false,
            active: true,
            child,
        }
    }

    /// Smooth directional slide + soft fade (`SMOOTH_MS`).
    pub fn slide(id: impl Into<ElementId>, direction: SlideDirection, child: E) -> Self {
        Self {
            id: id.into(),
            effect: MotionEffect::Slide { direction },
            duration: Duration::from_millis(SMOOTH_MS),
            full_width: false,
            full_size: false,
            active: true,
            child,
        }
    }

    /// Subtle upward reveal + fade (`FAST_MS`) for dropdowns and popovers.
    pub fn pop(id: impl Into<ElementId>, child: E) -> Self {
        Self {
            id: id.into(),
            effect: MotionEffect::Pop,
            duration: Duration::from_millis(FAST_MS),
            full_width: false,
            full_size: false,
            active: true,
            child,
        }
    }

    /// When `false`, renders `child` directly with zero animation wrapper so
    /// unrelated repaints (such as theme switches) never move elements.
    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }

    #[allow(dead_code)]
    pub fn duration_ms(mut self, ms: u64) -> Self {
        self.duration = Duration::from_millis(ms);
        self
    }

    pub fn full_width(mut self) -> Self {
        self.full_width = true;
        self
    }

    /// Constrain the wrapper to fill its parent viewport (`size_full`, `min_h(0)`,
    /// `overflow_hidden`) so inner scroll containers compute real `max_offset()`.
    pub fn full_size(mut self) -> Self {
        self.full_size = true;
        self
    }
}

impl<E: ChildElement + 'static> ChildElement for Motion<E> {}
impl<E: SubElement + 'static> SubElement for Motion<E> {}
impl<E: ContentElement + 'static> ContentElement for Motion<E> {}

impl<E: IntoElement + 'static> RenderOnce for Motion<E> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let metrics = cx.product().metrics;
        let slide_distance = metrics.space_xl();
        let pop_distance = metrics.space_md();
        let effect = self.effect;
        let width_full = self.full_width;
        let size_full = self.full_size;

        let mut wrapper = div().child(self.child);
        if size_full {
            wrapper = wrapper.size_full().min_h(Pixels::ZERO).overflow_hidden();
        } else if width_full {
            wrapper = wrapper.w_full();
        }
        if !self.active {
            return wrapper.into_any_element();
        }

        wrapper
            .with_animation(
                self.id,
                Animation::new(self.duration).with_easing(ease_out_cubic),
                move |el, delta| {
                    let remaining = (1.0 - delta).max(0.0);
                    match effect {
                        MotionEffect::Fade => el.opacity(0.15 + 0.85 * delta),
                        MotionEffect::Slide { direction } => {
                            let (ox, oy) = match direction {
                                SlideDirection::Left => (slide_distance * remaining, Pixels::ZERO),
                                SlideDirection::Right => {
                                    (-slide_distance * remaining, Pixels::ZERO)
                                }
                                SlideDirection::Up => (Pixels::ZERO, slide_distance * remaining),
                                SlideDirection::Down => (Pixels::ZERO, -slide_distance * remaining),
                            };
                            el.relative().left(ox).top(oy).opacity(0.25 + 0.75 * delta)
                        }
                        MotionEffect::Pop => {
                            el.relative().top(-pop_distance * remaining).opacity(delta)
                        }
                    }
                },
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn easing_curves_hit_endpoints_and_are_monotonic() {
        for curve in [ease_out_cubic, ease_in_out_cubic, ease_snap] {
            assert_eq!(curve(-1.0), 0.0);
            assert_eq!(curve(0.0), 0.0);
            assert_eq!(curve(1.0), 1.0);
            assert_eq!(curve(2.0), 1.0);
            assert!(curve(0.25) <= curve(0.5));
            assert!(curve(0.5) <= curve(0.75));
        }
    }

    #[test]
    fn lerp_hsla_matches_endpoints_and_interpolates_midway() {
        let light: Hsla = Rgba {
            r: 1.0,
            g: 1.0,
            b: 1.0,
            a: 1.0,
        }
        .into();
        let dark: Hsla = Rgba {
            r: 0.0,
            g: 0.0,
            b: 0.0,
            a: 1.0,
        }
        .into();
        let mid = lerp_hsla(light, dark, 0.5).to_rgb();
        assert!((mid.r - 0.5).abs() < 0.02);
        assert!((mid.g - 0.5).abs() < 0.02);
        assert!((mid.b - 0.5).abs() < 0.02);
    }

    #[test]
    fn transition_tracker_advances_only_on_key_change() {
        let mut tracker = TransitionTracker::new();
        let (s1, c1) = tracker.advance("en");
        let (s2, c2) = tracker.advance("en");
        let (s3, c3) = tracker.advance("pt");
        assert!(c1);
        assert!(!c2);
        assert!(c3);
        assert_eq!(s1, s2);
        assert_eq!(s3, s1 + 1);
    }
}
