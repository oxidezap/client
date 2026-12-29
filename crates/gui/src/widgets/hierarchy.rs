//! Core 4-tier typed Element Hierarchy:
//!
//! `Parent` -> `Child` -> `SubElement` -> `Content` (where `Content` is itself
//! an Element that can compose nested `Content` elements).
//!
//! Where an element sits in this hierarchy actively governs its surface
//! elevation ([`SurfaceDepth`]), spacing rhythm ([`Rhythm`]), positioning, and
//! visual relevancy ([`Relevancy`]).

use std::marker::PhantomData;

use gpui::{AnyElement, AnyView, App, Hsla, IntoElement, Pixels, RenderOnce, Window};

use crate::theme::{ActiveTheme as _, Metrics};

/// Structural tier in the element hierarchy.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Tier {
    /// Tier 1: Viewport root (`Stage`, `WindowShell`).
    Parent,
    /// Tier 2: Distinct structural region (`Card`, `Region`, `SplitRegion`).
    Child,
    /// Tier 3: Logical arrangement group (`Stack`, `Row`, `ActionBar`, `StepList`, `Disclosure`).
    SubElement,
    /// Tier 4: Atomic or composite content element (`ContentBox`, `Heading`, `Button`, ...).
    Content,
}

/// Visual relevancy role controlling ink, tint, and emphasis strictly via `cx.theme()`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Relevancy {
    /// Highest contrast focal element.
    Primary,
    /// Standard supporting content.
    #[default]
    Secondary,
    /// De-emphasized metadata, hints, or captions.
    Muted,
    /// Product accent emphasis.
    Accent,
    /// Positive / connected / completed state.
    Success,
    /// Caution / connecting / retryable state.
    Warning,
    /// Error / destructive / ended state.
    Danger,
}

/// Surface elevation depth ordered back-to-front.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SurfaceDepth {
    /// Tier 1 root background canvas.
    #[default]
    Canvas,
    /// Tier 2 flat structural ground.
    Base,
    /// Tier 2/3 raised focal surface with border & subtle ambient shadow.
    Elevated,
    /// Tier 3/4 recessed well (tracks, code tiles, segmented controls).
    Inset,
}

/// Spacing rhythm derived strictly from [`Metrics`] (`rem`).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Rhythm {
    Tight,
    #[default]
    Normal,
    Relaxed,
    Loose,
}

/// Alignment inside structural containers.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Align {
    #[default]
    Start,
    Center,
    End,
    Stretch,
}

/// Marker trait for Tier 2 elements (accepted by `Parent` containers).
pub trait ChildElement: IntoElement {}

/// Marker trait for Tier 3 elements (accepted by `Child` containers).
pub trait SubElement: IntoElement {}

/// Marker trait for Tier 4 elements (accepted by `SubElement` and composite `Content` containers).
pub trait ContentElement: IntoElement {}

/// Role marker for [`ViewSlot`] adapters wrapping stateful `Entity<T>: Render`.
pub struct ChildRole;
pub struct SubRole;
pub struct ContentRole;

/// Adapter letting any stateful GPUI `Entity<T>: Render` (`AnyView`) mount
/// cleanly into a typed tier of the element hierarchy.
#[derive(IntoElement)]
pub struct ViewSlot<Role: 'static> {
    view: AnyView,
    _role: PhantomData<Role>,
}

impl ViewSlot<ChildRole> {
    pub fn child(view: impl Into<AnyView>) -> Self {
        Self {
            view: view.into(),
            _role: PhantomData,
        }
    }
}

impl ViewSlot<SubRole> {
    #[allow(dead_code)]
    pub fn sub(view: impl Into<AnyView>) -> Self {
        Self {
            view: view.into(),
            _role: PhantomData,
        }
    }
}

impl ViewSlot<ContentRole> {
    #[allow(dead_code)]
    pub fn content(view: impl Into<AnyView>) -> Self {
        Self {
            view: view.into(),
            _role: PhantomData,
        }
    }
}

impl<Role: 'static> RenderOnce for ViewSlot<Role> {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        self.view
    }
}

impl ChildElement for ViewSlot<ChildRole> {}
impl SubElement for ViewSlot<SubRole> {}
impl ContentElement for ViewSlot<ContentRole> {}

/// Resolve background colour for a [`SurfaceDepth`] strictly from `cx.theme()`.
pub fn surface_bg(depth: SurfaceDepth, cx: &App) -> Hsla {
    let theme = cx.theme();
    match depth {
        SurfaceDepth::Canvas => theme.canvas,
        SurfaceDepth::Base => theme.surface,
        SurfaceDepth::Elevated => theme.elevated,
        SurfaceDepth::Inset => theme.inset,
    }
}

/// Resolve foreground ink for a [`Relevancy`] strictly from `cx.theme()`.
pub fn relevancy_ink(relevancy: Relevancy, cx: &App) -> Hsla {
    let theme = cx.theme();
    match relevancy {
        Relevancy::Primary => theme.foreground,
        Relevancy::Secondary => theme.secondary_foreground,
        Relevancy::Muted => theme.muted_foreground,
        Relevancy::Accent => theme.primary,
        Relevancy::Success => theme.success,
        Relevancy::Warning => theme.warning,
        Relevancy::Danger => theme.danger,
    }
}

/// Resolve subtle tinted background for badges/pills of a [`Relevancy`].
pub fn relevancy_soft_bg(relevancy: Relevancy, cx: &App) -> Hsla {
    let theme = cx.theme();
    let alpha = if theme.mode.is_dark() { 0.18 } else { 0.12 };
    match relevancy {
        Relevancy::Primary => theme.list_hover,
        Relevancy::Secondary => theme.inset,
        Relevancy::Muted => theme.inset,
        Relevancy::Accent => theme.primary_soft,
        Relevancy::Success => theme.success.opacity(alpha),
        Relevancy::Warning => theme.warning.opacity(alpha),
        Relevancy::Danger => theme.danger.opacity(alpha),
    }
}

/// Resolve spacing step from [`Rhythm`] and [`Metrics`].
pub fn rhythm_gap(rhythm: Rhythm, metrics: Metrics) -> Pixels {
    match rhythm {
        Rhythm::Tight => metrics.space_sm(),
        Rhythm::Normal => metrics.space_md(),
        Rhythm::Relaxed => metrics.space_lg(),
        Rhythm::Loose => metrics.space_xxl(),
    }
}

/// Helper alias keeping container element vectors readable.
pub(crate) type Children = Vec<AnyElement>;
