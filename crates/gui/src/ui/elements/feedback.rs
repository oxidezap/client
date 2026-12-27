//! Universal feedback primitives (`BannerStrip`, `NoticeToast`, `BadgePill`,
//! `EmptyState`, `ShortcutHint`, `KeycapHint`, `SkeletonShimmer`, `VerifiedBadge`).

use std::rc::Rc;
use std::time::Duration;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, ElementId, InteractiveElement as _, IntoElement,
    ParentElement, Pixels, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _,
    Window, div, prelude::FluentBuilder as _, relative,
};
use gpui_component::button::Button;
use gpui_component::{ActiveTheme as _, Icon};

use crate::theme::{ActiveProductTheme as _, Metrics};

use crate::ui::icons::ProductIcon;
use crate::ui::layers::{LayerNode, LayerTier};
use crate::ui::modifiers::{RadiusRole, SurfaceRole};
use crate::ui::parts;

type DismissFn = Rc<dyn Fn(u64, &mut App)>;
type ActionFn = Rc<dyn Fn(&mut Window, &mut App)>;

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

/// Verified channel/business badge coloured from `cx.product().verified_badge()`.
#[derive(IntoElement)]
pub struct VerifiedBadge {
    size: Pixels,
}

impl LayerNode for VerifiedBadge {
    const TIER: LayerTier = LayerTier::Content;
}

impl VerifiedBadge {
    pub fn new(metrics: Metrics) -> Self {
        Self {
            size: metrics.icon_small(),
        }
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size.max(Pixels::ZERO);
        self
    }
}

impl RenderOnce for VerifiedBadge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        Icon::new(ProductIcon::VerifiedBadge)
            .size(self.size)
            .flex_shrink_0()
            .text_color(cx.product().verified_badge())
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

enum SkeletonWidth {
    Fixed(Pixels),
    Full,
    Relative(f32),
}

/// Theme-coloured skeleton placeholder block sized via [`Metrics`].
#[derive(IntoElement)]
pub struct SkeletonShimmer {
    width: SkeletonWidth,
    height: Pixels,
    metrics: Metrics,
    radius: RadiusRole,
    pulse_id: Option<ElementId>,
}

impl LayerNode for SkeletonShimmer {
    const TIER: LayerTier = LayerTier::Content;
}

impl SkeletonShimmer {
    pub fn new(width: Pixels, height: Pixels, metrics: Metrics) -> Self {
        Self {
            width: SkeletonWidth::Fixed(width.max(Pixels::ZERO)),
            height: height.max(Pixels::ZERO),
            metrics,
            radius: RadiusRole::Sm,
            pulse_id: None,
        }
    }

    pub fn full_width(height: Pixels, metrics: Metrics) -> Self {
        Self {
            width: SkeletonWidth::Full,
            height: height.max(Pixels::ZERO),
            metrics,
            radius: RadiusRole::Sm,
            pulse_id: None,
        }
    }

    pub fn relative_width(fraction: f32, height: Pixels, metrics: Metrics) -> Self {
        Self {
            width: SkeletonWidth::Relative(fraction.clamp(0.05, 1.0)),
            height: height.max(Pixels::ZERO),
            metrics,
            radius: RadiusRole::Sm,
            pulse_id: None,
        }
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn pulse(mut self, id: impl Into<ElementId>) -> Self {
        self.pulse_id = Some(id.into());
        self
    }
}

impl RenderOnce for SkeletonShimmer {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let base = div()
            .map(|el| match self.width {
                SkeletonWidth::Fixed(w) => el.w(w),
                SkeletonWidth::Full => el.w_full(),
                SkeletonWidth::Relative(frac) => el.w(relative(frac)),
            })
            .h(self.height)
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .bg(cx.theme().skeleton);

        match self.pulse_id {
            Some(id) => base
                .with_animation(
                    id,
                    Animation::new(Duration::from_millis(1200))
                        .repeat()
                        .with_easing(gpui::ease_in_out),
                    |el, delta| {
                        let wave = (delta * std::f32::consts::PI).sin();
                        el.opacity(0.45 + 0.45 * wave)
                    },
                )
                .into_any_element(),
            None => base.into_any_element(),
        }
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
