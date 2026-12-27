#![allow(dead_code)]
//! Fixed universal animations and transitions for the layered UI system.
//!
//! All motion curves, durations, and `Metrics`-scaled displacements live here
//! so destination switches, detail panes, overlays, popovers, toggles, and
//! media reveals share one physical feel across desktop and web.

use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ClickEvent, ElementId, InteractiveElement as _,
    IntoElement, ParentElement as _, Pixels, StatefulInteractiveElement as _, Styled as _, Window,
    div,
};
use gpui_component::ActiveTheme as _;
use indexmap::IndexMap;
use wacore::time::Instant;

use crate::theme::Metrics;

/// Fixed animation duration for toggle switches (`160ms`).
pub const TOGGLE_MS: u64 = 160;
/// Fixed animation duration for popovers and menus (`170ms`).
pub const POPOVER_MS: u64 = 170;
/// Fixed animation duration for detail/conversation pane transitions (`190ms`).
pub const DETAIL_MS: u64 = 190;
/// Fixed animation duration for top-level page/destination transitions (`200ms`).
pub const PAGE_MS: u64 = 200;
/// Fixed animation duration for overlays and modal layers (`210ms`).
pub const OVERLAY_MS: u64 = 210;
/// Fixed animation duration for once-per-image media reveal (`220ms`).
pub const MEDIA_FADE_MS: u64 = 220;

const MAX_REVEALED_MEDIA_KEYS: usize = 2048;

/// Smooth cubic-out deceleration curve (`1 - (1 - t)^3`), clamped to `[0.0, 1.0]`.
///
/// Distributes motion evenly across frames and lands softly with zero
/// overshoot or harsh snap.
pub fn ease_smooth(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        (1.0 - (1.0 - t).powi(3)).clamp(0.0, 1.0)
    }
}

/// Sharp exponential ease-out curve (`1 - 2^(-10t)`), clamped to `[0.0, 1.0]`.
///
/// Covers >80% of travel in the first ~25% of the duration and settles cleanly
/// to rest with zero overshoot.
pub fn ease_snap(t: f32) -> f32 {
    if !t.is_finite() || t <= 0.0 {
        0.0
    } else if t >= 1.0 {
        1.0
    } else {
        (1.0 - 2.0_f32.powf(-10.0 * t)).clamp(0.0, 1.0)
    }
}

/// Semantic transition kind across the 4-tier layer hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TransitionKind {
    /// Destination / top-level page switch (`direction`: `+1` down/forward, `-1` up/back).
    Page { direction: i8 },
    /// Conversation or detail pane switch (`from_trailing`: `true` enters from trailing edge).
    Detail { from_trailing: bool },
    /// Drill-down drawer slide-in over an anchored solid surface (opacity stays `1.0`).
    DrillDown { from_trailing: bool },
    /// Modal / floating overlay entrance.
    Overlay,
    /// Compact menu / popover entrance.
    Popover,
    /// Once-per-image opacity fade-in.
    MediaFade,
    /// Toggle switch knob travel.
    Toggle { checked: bool },
}

impl TransitionKind {
    /// Canonical duration in milliseconds for this transition kind.
    pub const fn duration_ms(self) -> u64 {
        match self {
            Self::Page { .. } => PAGE_MS,
            Self::Detail { .. } | Self::DrillDown { .. } => DETAIL_MS,
            Self::Overlay => OVERLAY_MS,
            Self::Popover => POPOVER_MS,
            Self::MediaFade => MEDIA_FADE_MS,
            Self::Toggle { .. } => TOGGLE_MS,
        }
    }

    /// Canonical [`Duration`] for this transition kind.
    pub const fn duration(self) -> Duration {
        Duration::from_millis(self.duration_ms())
    }

    /// Deterministic frame geometry for eased `delta` in `0.0..=1.0`.
    ///
    /// At `delta >= 1.0`, every variant settles at `opacity == 1.0`,
    /// `offset_x == Pixels::ZERO`, and `offset_y == Pixels::ZERO`.
    pub fn frame_at(self, delta: f32, metrics: Metrics) -> TransitionFrame {
        let progress = if delta.is_finite() {
            delta.clamp(0.0, 1.0)
        } else {
            1.0
        };
        let remaining = 1.0 - progress;

        match self {
            Self::Page { direction } => {
                let sign = direction.signum() as f32;
                let offset_y = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_page_offset() * (remaining * sign)
                };
                TransitionFrame {
                    opacity: 0.90 + 0.10 * progress,
                    offset_x: Pixels::ZERO,
                    offset_y,
                    progress,
                }
            }
            Self::Detail { from_trailing } => {
                let sign = if from_trailing { 1.0 } else { -1.0 };
                let offset_x = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_detail_offset() * (remaining * sign)
                };
                TransitionFrame {
                    opacity: 0.92 + 0.08 * progress,
                    offset_x,
                    offset_y: Pixels::ZERO,
                    progress,
                }
            }
            Self::DrillDown { from_trailing } => {
                let sign = if from_trailing { 1.0 } else { -1.0 };
                let offset_x = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_drill_offset() * (remaining * sign)
                };
                TransitionFrame {
                    opacity: 1.0,
                    offset_x,
                    offset_y: Pixels::ZERO,
                    progress,
                }
            }
            Self::Overlay => {
                let offset_y = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_page_offset() * remaining
                };
                TransitionFrame {
                    opacity: 0.55 + 0.45 * progress,
                    offset_x: Pixels::ZERO,
                    offset_y,
                    progress,
                }
            }
            Self::Popover => {
                let offset_y = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_page_offset() * (0.5 * remaining)
                };
                TransitionFrame {
                    opacity: 0.65 + 0.35 * progress,
                    offset_x: Pixels::ZERO,
                    offset_y,
                    progress,
                }
            }
            Self::MediaFade => TransitionFrame {
                opacity: progress,
                offset_x: Pixels::ZERO,
                offset_y: Pixels::ZERO,
                progress,
            },
            Self::Toggle { checked } => {
                let sign = if checked { -1.0 } else { 1.0 };
                let offset_x = if remaining <= 0.0 {
                    Pixels::ZERO
                } else {
                    metrics.motion_detail_offset() * (remaining * sign)
                };
                TransitionFrame {
                    opacity: 1.0,
                    offset_x,
                    offset_y: Pixels::ZERO,
                    progress,
                }
            }
        }
    }
}

/// Evaluated frame properties at a normalized progress value.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TransitionFrame {
    pub opacity: f32,
    pub offset_x: Pixels,
    pub offset_y: Pixels,
    pub progress: f32,
}

/// Pure state tracker ensuring transitions fire once per state key change
/// rather than re-triggering on unrelated repaints.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TransitionTracker<K> {
    last_key: Option<K>,
    last_order: Option<usize>,
    seq: u64,
    direction: i8,
    last_changed: Option<Instant>,
}

impl<K> Default for TransitionTracker<K> {
    fn default() -> Self {
        Self::new()
    }
}

impl<K> TransitionTracker<K> {
    pub fn new() -> Self {
        Self {
            last_key: None,
            last_order: None,
            seq: 0,
            direction: 1,
            last_changed: None,
        }
    }

    pub fn seq(&self) -> u64 {
        self.seq
    }

    pub fn direction(&self) -> i8 {
        self.direction
    }

    pub fn last_key(&self) -> Option<&K> {
        self.last_key.as_ref()
    }

    pub fn last_changed(&self) -> Option<Instant> {
        self.last_changed
    }
}

impl<K: PartialEq> TransitionTracker<K> {
    /// Advances the transition sequence only if `key` changed from the last recorded key.
    ///
    /// Returns `(seq, direction)`.
    pub fn advance(&mut self, key: K, direction: i8) -> (u64, i8) {
        if self.last_key.as_ref() != Some(&key) {
            self.last_key = Some(key);
            self.seq = self.seq.saturating_add(1);
            self.direction = if direction == 0 {
                0
            } else {
                direction.signum()
            };
            self.last_changed = Some(Instant::now());
        }
        (self.seq, self.direction)
    }

    /// Advances the transition sequence deriving `+1` / `-1` direction from `order`.
    pub fn advance_ordered(&mut self, key: K, order: usize) -> (u64, i8) {
        if self.last_key.as_ref() != Some(&key) {
            let dir = match self.last_order {
                Some(prev) if order < prev => -1,
                _ => 1,
            };
            self.last_order = Some(order);
            return self.advance(key, dir);
        }
        self.last_order = Some(order);
        (self.seq, self.direction)
    }
}

/// Bounded tracker ensuring newly decoded media/avatars fade in at most once
/// across virtual-list scrolling and row remounts.
#[derive(Debug, Default)]
pub struct MediaRevealTracker {
    revealed: IndexMap<String, Instant>,
}

impl MediaRevealTracker {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_revealed(&self, key: &str) -> bool {
        self.revealed.contains_key(key)
    }

    /// Marks `key` as revealing on its first presentation and keeps returning
    /// `true` (caller should keep the fade wrapper mounted) until
    /// `MEDIA_FADE_MS` has elapsed; returns `false` once settled so future
    /// virtual-list remounts skip the fade without cutting the first fade short.
    pub fn mark_revealed(&mut self, key: impl Into<String>) -> bool {
        self.mark_revealed_at(key, Instant::now())
    }

    pub fn mark_revealed_at(&mut self, key: impl Into<String>, now: Instant) -> bool {
        let key = key.into();
        if let Some(&started) = self.revealed.get(&key) {
            return now.saturating_duration_since(started) < Duration::from_millis(MEDIA_FADE_MS);
        }
        if self.revealed.len() >= MAX_REVEALED_MEDIA_KEYS {
            self.revealed.shift_remove_index(0);
        }
        self.revealed.insert(key, now);
        true
    }

    pub fn len(&self) -> usize {
        self.revealed.len()
    }

    pub fn is_empty(&self) -> bool {
        self.revealed.is_empty()
    }
}

#[derive(Default)]
struct GlobalMediaReveal(MediaRevealTracker);

impl gpui::Global for GlobalMediaReveal {}

/// Returns `true` if `key` has already settled (no fade-in needed), or marks
/// it as revealed and returns `false` on its first presentation.
pub fn media_reveal_settled(key: &str, cx: &mut App) -> bool {
    if !cx.has_global::<GlobalMediaReveal>() {
        cx.set_global(GlobalMediaReveal::default());
    }
    !cx.global_mut::<GlobalMediaReveal>().0.mark_revealed(key)
}

/// Wraps a layer or region in a fixed universal transition keyed by `id`.
///
/// Do NOT apply `Page` or `Detail` transitions to individual virtual-list rows.
pub fn animate_layer(
    id: impl Into<ElementId>,
    kind: TransitionKind,
    metrics: Metrics,
    child: impl IntoElement,
) -> AnyElement {
    let base = match kind {
        TransitionKind::Page { .. }
        | TransitionKind::Detail { .. }
        | TransitionKind::DrillDown { .. } => div()
            .flex_1()
            .min_w(Pixels::ZERO)
            .min_h(Pixels::ZERO)
            .h_full()
            .flex()
            .child(child),
        TransitionKind::Overlay
        | TransitionKind::Popover
        | TransitionKind::MediaFade
        | TransitionKind::Toggle { .. } => div().child(child),
    };

    base.with_animation(
        id,
        Animation::new(kind.duration()).with_easing(ease_smooth),
        move |el, delta| {
            let frame = kind.frame_at(delta, metrics);
            el.opacity(frame.opacity)
                .relative()
                .left(frame.offset_x)
                .top(frame.offset_y)
        },
    )
    .into_any_element()
}

/// Fades in newly loaded media at most once (`200ms`); returns `child` directly
/// when `already_settled` is `true` so virtual-list scrolling never replays fades.
pub fn media_reveal(
    id: impl Into<ElementId>,
    already_settled: bool,
    child: impl IntoElement,
) -> AnyElement {
    if already_settled {
        return child.into_any_element();
    }
    div()
        .size_full()
        .child(child)
        .with_animation(
            id,
            Animation::new(Duration::from_millis(MEDIA_FADE_MS)).with_easing(ease_smooth),
            |el, delta| el.opacity(delta),
        )
        .into_any_element()
}

/// Universal animated pill toggle switch (`120ms` thumb slide), sized from
/// `Metrics` and coloured from `cx.theme()`.
pub fn toggle_switch<I, F>(
    id: I,
    checked: bool,
    disabled: bool,
    metrics: Metrics,
    on_click: F,
    cx: &App,
) -> impl IntoElement + use<I, F>
where
    I: Into<ElementId>,
    F: Fn(&ClickEvent, &mut Window, &mut App) + 'static,
{
    let el_id: ElementId = id.into();
    let anim_id = SharedString::from(format!("toggle-slide-{el_id:?}-{checked}"));
    let theme = cx.theme();
    let track_bg = if checked { theme.primary } else { theme.border };
    let knob_bg = if checked {
        theme.primary_foreground
    } else {
        theme.sidebar
    };

    let pad = metrics.space_xxs();
    let track_h = metrics.space_xl() + metrics.space_sm();
    let knob = track_h - pad * 2.0;
    let travel = metrics.space_xl();
    let track_w = knob + pad * 2.0 + travel;

    div()
        .id(el_id)
        .w(track_w)
        .h(track_h)
        .flex_shrink_0()
        .p(pad)
        .rounded_full()
        .bg(track_bg)
        .flex()
        .items_center()
        .when(disabled, |el| el.opacity(0.5))
        .when(!disabled, |el| el.cursor_pointer().on_click(on_click))
        .child(
            div()
                .w(knob)
                .h(knob)
                .rounded_full()
                .bg(knob_bg)
                .with_animation(
                    anim_id,
                    Animation::new(Duration::from_millis(TOGGLE_MS)).with_easing(ease_smooth),
                    move |el, delta| {
                        let offset = if checked {
                            travel * delta
                        } else {
                            travel * (1.0 - delta)
                        };
                        el.ml(offset)
                    },
                ),
        )
}

use gpui::SharedString;
use gpui::prelude::FluentBuilder as _;

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::metrics::Density;
    use gpui::{IntoElement, Render, TestAppContext, px, size};

    #[test]
    fn ease_snap_bounds_and_monotonicity() {
        assert_eq!(ease_snap(-1.0), 0.0);
        assert_eq!(ease_snap(-0.0), 0.0);
        assert_eq!(ease_snap(0.0), 0.0);
        assert_eq!(ease_snap(f32::NAN), 0.0);
        assert_eq!(ease_snap(f32::NEG_INFINITY), 0.0);
        assert_eq!(ease_snap(1.0), 1.0);
        assert_eq!(ease_snap(2.5), 1.0);
        assert_eq!(ease_snap(f32::INFINITY), 0.0);

        assert!(
            ease_snap(0.25) > 0.75,
            "ease_snap(0.25) should cover >75% of travel, got {}",
            ease_snap(0.25)
        );

        let mut prev = 0.0;
        for step in 0..=20 {
            let t = step as f32 / 20.0;
            let value = ease_snap(t);
            assert!(
                value >= prev,
                "ease_snap must be monotonic: at {t}, {value} < {prev}"
            );
            assert!((0.0..=1.0).contains(&value));
            prev = value;
        }
    }

    #[test]
    fn ease_smooth_bounds_and_monotonicity() {
        assert_eq!(ease_smooth(-1.0), 0.0);
        assert_eq!(ease_smooth(-0.0), 0.0);
        assert_eq!(ease_smooth(0.0), 0.0);
        assert_eq!(ease_smooth(f32::NAN), 0.0);
        assert_eq!(ease_smooth(f32::NEG_INFINITY), 0.0);
        assert_eq!(ease_smooth(1.0), 1.0);
        assert_eq!(ease_smooth(2.5), 1.0);
        assert_eq!(ease_smooth(f32::INFINITY), 0.0);

        // Cubic-out distributes motion evenly rather than snapping in the first 2 frames.
        let quarter = ease_smooth(0.25);
        assert!(
            quarter > 0.50 && quarter < 0.70,
            "ease_smooth(0.25) should ease smoothly, got {quarter}"
        );

        let mut prev = 0.0;
        for step in 0..=20 {
            let t = step as f32 / 20.0;
            let value = ease_smooth(t);
            assert!(
                value >= prev,
                "ease_smooth must be monotonic: at {t}, {value} < {prev}"
            );
            assert!((0.0..=1.0).contains(&value));
            prev = value;
        }
    }

    #[test]
    fn transition_durations_match_universal_spec() {
        assert_eq!(
            TransitionKind::Toggle { checked: true }.duration_ms(),
            TOGGLE_MS
        );
        assert_eq!(TOGGLE_MS, 160);
        assert_eq!(TransitionKind::Popover.duration_ms(), POPOVER_MS);
        assert_eq!(POPOVER_MS, 170);
        assert_eq!(
            TransitionKind::Detail {
                from_trailing: true
            }
            .duration_ms(),
            DETAIL_MS
        );
        assert_eq!(
            TransitionKind::DrillDown {
                from_trailing: true
            }
            .duration_ms(),
            DETAIL_MS
        );
        assert_eq!(DETAIL_MS, 190);
        assert_eq!(TransitionKind::Page { direction: 1 }.duration_ms(), PAGE_MS);
        assert_eq!(PAGE_MS, 200);
        assert_eq!(TransitionKind::Overlay.duration_ms(), OVERLAY_MS);
        assert_eq!(OVERLAY_MS, 210);
        assert_eq!(TransitionKind::MediaFade.duration_ms(), MEDIA_FADE_MS);
        assert_eq!(MEDIA_FADE_MS, 220);
    }

    #[test]
    fn transition_frames_scale_with_rem_stay_density_invariant_and_settle_at_one() {
        let m16 = Metrics::new(16.0, Density::Comfortable);
        let m16_compact = Metrics::new(16.0, Density::Compact);
        let m24 = Metrics::new(24.0, Density::Comfortable);

        assert_eq!(m16.motion_page_offset(), m16_compact.motion_page_offset());
        assert_eq!(
            m16.motion_detail_offset(),
            m16_compact.motion_detail_offset()
        );
        assert_eq!(m16.motion_drill_offset(), m16_compact.motion_drill_offset());
        assert_eq!(m24.motion_page_offset(), m16.motion_page_offset() * 1.5);
        assert_eq!(m24.motion_detail_offset(), m16.motion_detail_offset() * 1.5);
        assert_eq!(m24.motion_drill_offset(), m16.motion_drill_offset() * 1.5);

        // High opacity floors prevent frame-0 blinks on pane switches and drill-downs.
        assert!(
            TransitionKind::Page { direction: 1 }
                .frame_at(0.0, m16)
                .opacity
                >= 0.90
        );
        assert!(
            TransitionKind::Detail {
                from_trailing: true
            }
            .frame_at(0.0, m16)
            .opacity
                >= 0.92
        );
        assert_eq!(
            TransitionKind::DrillDown {
                from_trailing: true
            }
            .frame_at(0.0, m16)
            .opacity,
            1.0
        );

        let kinds = [
            TransitionKind::Page { direction: 1 },
            TransitionKind::Page { direction: -1 },
            TransitionKind::Detail {
                from_trailing: true,
            },
            TransitionKind::Detail {
                from_trailing: false,
            },
            TransitionKind::DrillDown {
                from_trailing: true,
            },
            TransitionKind::DrillDown {
                from_trailing: false,
            },
            TransitionKind::Overlay,
            TransitionKind::Popover,
            TransitionKind::MediaFade,
            TransitionKind::Toggle { checked: true },
            TransitionKind::Toggle { checked: false },
        ];

        for kind in kinds {
            let f0 = kind.frame_at(0.0, m16);
            let f_mid = kind.frame_at(0.5, m16);
            let f1 = kind.frame_at(1.0, m16);

            assert!(f0.opacity <= f_mid.opacity && f_mid.opacity <= f1.opacity);
            assert_eq!(f1.opacity, 1.0, "opacity must settle to 1.0 for {kind:?}");
            assert_eq!(
                f1.offset_x,
                Pixels::ZERO,
                "offset_x must settle to ZERO for {kind:?}"
            );
            assert_eq!(
                f1.offset_y,
                Pixels::ZERO,
                "offset_y must settle to ZERO for {kind:?}"
            );
            assert_eq!(f1.progress, 1.0);
            assert_eq!(kind.frame_at(f32::NAN, m16), f1);

            let f0_24 = kind.frame_at(0.0, m24);
            assert_eq!(f0_24.offset_x, f0.offset_x * 1.5);
            assert_eq!(f0_24.offset_y, f0.offset_y * 1.5);
        }

        // Directional signs at delta = 0.0
        assert!(
            TransitionKind::Page { direction: 1 }
                .frame_at(0.0, m16)
                .offset_y
                > Pixels::ZERO
        );
        assert!(
            TransitionKind::Page { direction: -1 }
                .frame_at(0.0, m16)
                .offset_y
                < Pixels::ZERO
        );
        assert!(
            TransitionKind::Detail {
                from_trailing: true
            }
            .frame_at(0.0, m16)
            .offset_x
                > Pixels::ZERO
        );
        assert!(
            TransitionKind::Detail {
                from_trailing: false
            }
            .frame_at(0.0, m16)
            .offset_x
                < Pixels::ZERO
        );
        assert_eq!(
            TransitionKind::MediaFade.frame_at(0.0, m16).offset_x,
            Pixels::ZERO
        );
        assert_eq!(
            TransitionKind::MediaFade.frame_at(0.0, m16).offset_y,
            Pixels::ZERO
        );
    }

    #[test]
    fn transition_tracker_advances_only_on_key_changes_and_preserves_direction() {
        let mut tracker = TransitionTracker::new();
        assert_eq!(tracker.seq(), 0);
        assert_eq!(tracker.last_key(), None);

        assert_eq!(tracker.advance("chats", 1), (1, 1));
        // Unrelated repaint with same key must not advance sequence.
        assert_eq!(tracker.advance("chats", -1), (1, 1));
        assert_eq!(tracker.advance("status", -3), (2, -1));
        assert_eq!(tracker.advance("channels", 0), (3, 0));
        assert_eq!(tracker.last_key(), Some(&"channels"));
        assert!(tracker.last_changed().is_some());

        let mut ordered = TransitionTracker::new();
        assert_eq!(ordered.advance_ordered("a", 0), (1, 1));
        assert_eq!(ordered.advance_ordered("a", 0), (1, 1));
        assert_eq!(ordered.advance_ordered("c", 2), (2, 1));
        assert_eq!(ordered.advance_ordered("b", 1), (3, -1));
    }

    #[test]
    fn media_reveal_tracker_settles_once_per_key_and_evicts_fifo() {
        let mut tracker = MediaRevealTracker::new();
        assert!(tracker.is_empty());

        let t0 = Instant::now();
        // First presentation returns true (needs reveal animation).
        assert!(tracker.mark_revealed_at("img-1", t0));
        assert!(tracker.is_revealed("img-1"));
        assert_eq!(tracker.len(), 1);

        // Mid-animation repaints keep the fade wrapper mounted until MEDIA_FADE_MS elapses.
        assert!(tracker.mark_revealed_at("img-1", t0 + Duration::from_millis(MEDIA_FADE_MS / 2)));

        // Once MEDIA_FADE_MS has elapsed, subsequent checks (e.g., virtual-list remounts)
        // return false (already settled).
        let after = t0 + Duration::from_millis(MEDIA_FADE_MS);
        assert!(!tracker.mark_revealed_at("img-1", after));
        assert!(!tracker.mark_revealed_at("img-1", after));

        // Bounded capacity evicts oldest key FIFO.
        for i in 0..MAX_REVEALED_MEDIA_KEYS {
            assert!(tracker.mark_revealed_at(format!("fill-{i}"), after));
        }
        assert_eq!(tracker.len(), MAX_REVEALED_MEDIA_KEYS);
        assert!(!tracker.is_revealed("img-1"));
        assert!(tracker.is_revealed("fill-1"));
    }

    #[gpui::test]
    fn media_reveal_global_and_motion_helpers_render(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);

            assert!(!media_reveal_settled("avatar-key-1", cx));
            // Immediately after first paint, the fade is still in progress.
            assert!(!media_reveal_settled("avatar-key-1", cx));

            cx.set_global(GlobalMediaReveal::default());
            assert!(!media_reveal_settled("avatar-key-1", cx));
        });

        struct MotionView;
        impl Render for MotionView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let metrics = Metrics::default();
                div()
                    .size_full()
                    .child(animate_layer(
                        "anim-page",
                        TransitionKind::Page { direction: 1 },
                        metrics,
                        div().child("page"),
                    ))
                    .child(media_reveal("media-1", false, div().child("fresh")))
                    .child(media_reveal("media-2", true, div().child("settled")))
                    .child(toggle_switch(
                        "toggle-1",
                        true,
                        false,
                        metrics,
                        |_, _, _| {},
                        cx,
                    ))
            }
        }

        let handle = cx.open_window(size(px(400.0), px(300.0)), |_, _| MotionView);
        let visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
    }
}
