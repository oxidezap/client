//! Universal fluent modifiers for layers and content elements.
//!
//! Translates semantic roles ([`SurfaceRole`], [`SpacingScale`], [`RadiusRole`])
//! into theme colours from `cx.theme()` / `cx.product()` and `rem`-scaled
//! dimensions from [`Metrics`], keeping every view free of raw pixel or
//! colour literals.

use gpui::{AnyElement, App, ElementId, Hsla, IntoElement, Pixels, Styled};
use gpui_component::ActiveTheme as _;

use crate::theme::{ActiveProductTheme as _, Metrics};

use super::motion::{TransitionKind, animate_layer};

/// Semantic surface roles mapped onto `cx.theme()` and `cx.product()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SurfaceRole {
    Rail,
    #[default]
    Background,
    Sidebar,
    Secondary,
    #[allow(dead_code, reason = "universal surface role")]
    Input,
    Elevated,
    Scrim,
    Danger,
    Warning,
    Primary,
}

impl SurfaceRole {
    /// Background colour for this surface role.
    pub fn bg(self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            Self::Rail => cx.product().rail(),
            Self::Background => theme.background,
            Self::Sidebar => theme.sidebar,
            Self::Secondary => theme.secondary,
            Self::Input => cx.product().input(),
            Self::Elevated => theme.popover,
            Self::Scrim => cx.product().hsla(cx.product().palette.scrim),
            Self::Danger => theme.danger,
            Self::Warning => theme.warning,
            Self::Primary => theme.primary,
        }
    }

    /// Readable foreground ink paired with this surface role.
    pub fn fg(self, cx: &App) -> Hsla {
        let theme = cx.theme();
        match self {
            Self::Rail | Self::Background | Self::Sidebar | Self::Input => theme.foreground,
            Self::Secondary => theme.secondary_foreground,
            Self::Elevated => theme.popover_foreground,
            Self::Scrim => cx.product().hsla(cx.product().palette.on_scrim),
            Self::Danger => theme.danger_foreground,
            Self::Warning => theme.warning_foreground,
            Self::Primary => theme.primary_foreground,
        }
    }
}

/// Semantic spacing steps resolved via [`Metrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SpacingScale {
    Zero,
    #[allow(dead_code, reason = "universal spacing step")]
    Xxs,
    Xs,
    Sm,
    #[default]
    Md,
    Lg,
    Xl,
    Xxl,
    Xxxl,
}

impl SpacingScale {
    /// Resolves this step against `metrics` (`Zero` => `Pixels::ZERO`).
    pub fn resolve(self, metrics: &Metrics) -> Pixels {
        match self {
            Self::Zero => Pixels::ZERO,
            Self::Xxs => metrics.space_xxs(),
            Self::Xs => metrics.space_xs(),
            Self::Sm => metrics.space_sm(),
            Self::Md => metrics.space_md(),
            Self::Lg => metrics.space_lg(),
            Self::Xl => metrics.space_xl(),
            Self::Xxl => metrics.space_xxl(),
            Self::Xxxl => metrics.space_xxxl(),
        }
    }
}

/// Semantic corner radius roles resolved via [`Metrics`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RadiusRole {
    #[default]
    None,
    Sm,
    Md,
    Lg,
    Xl,
    Full,
    #[allow(dead_code, reason = "universal radius role")]
    BubbleTail,
}

impl RadiusRole {
    /// Resolves this radius against `metrics` (`None` => `Pixels::ZERO`).
    pub fn resolve(self, metrics: &Metrics) -> Pixels {
        match self {
            Self::None => Pixels::ZERO,
            Self::Sm => metrics.radius_sm(),
            Self::Md => metrics.radius_md(),
            Self::Lg => metrics.radius_lg(),
            Self::Xl => metrics.radius_xl(),
            Self::Full => metrics.reading_width() * 2.0,
            Self::BubbleTail => metrics.radius_bubble_tail(),
        }
    }
}

/// Fluent modifier methods shared across GPUI elements and universal containers.
#[allow(dead_code, reason = "universal fluent modifiers")]
pub trait LayeredElementExt: Styled + Sized {
    fn layer_surface(self, role: SurfaceRole, cx: &App) -> Self {
        self.bg(role.bg(cx)).text_color(role.fg(cx))
    }

    fn layer_pad(self, step: SpacingScale, metrics: &Metrics) -> Self {
        self.p(step.resolve(metrics))
    }

    fn layer_pad_xy(self, x: SpacingScale, y: SpacingScale, metrics: &Metrics) -> Self {
        self.px(x.resolve(metrics)).py(y.resolve(metrics))
    }

    fn layer_gap(self, step: SpacingScale, metrics: &Metrics) -> Self {
        self.gap(step.resolve(metrics))
    }

    fn layer_radius(self, role: RadiusRole, metrics: &Metrics) -> Self {
        match role {
            RadiusRole::Full => self.rounded_full(),
            _ => self.rounded(role.resolve(metrics)),
        }
    }

    fn layer_border(self, cx: &App) -> Self {
        self.border_1().border_color(cx.theme().border)
    }

    fn with_transition(
        self,
        spec: TransitionKind,
        id: impl Into<ElementId>,
        metrics: Metrics,
    ) -> AnyElement
    where
        Self: IntoElement,
    {
        animate_layer(id, spec, metrics, self)
    }
}

impl<T: Styled> LayeredElementExt for T {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::metrics::Density;
    use gpui::{ParentElement as _, Render, TestAppContext, Window, div, px, size};

    #[test]
    fn spacing_scale_and_radius_role_resolve_from_metrics() {
        let m = Metrics::new(16.0, Density::Comfortable);
        assert_eq!(SpacingScale::Zero.resolve(&m), Pixels::ZERO);
        assert_eq!(SpacingScale::Xxs.resolve(&m), m.space_xxs());
        assert_eq!(SpacingScale::Xs.resolve(&m), m.space_xs());
        assert_eq!(SpacingScale::Sm.resolve(&m), m.space_sm());
        assert_eq!(SpacingScale::Md.resolve(&m), m.space_md());
        assert_eq!(SpacingScale::Lg.resolve(&m), m.space_lg());
        assert_eq!(SpacingScale::Xl.resolve(&m), m.space_xl());
        assert_eq!(SpacingScale::Xxl.resolve(&m), m.space_xxl());
        assert_eq!(SpacingScale::Xxxl.resolve(&m), m.space_xxxl());

        assert_eq!(RadiusRole::None.resolve(&m), Pixels::ZERO);
        assert_eq!(RadiusRole::Sm.resolve(&m), m.radius_sm());
        assert_eq!(RadiusRole::Md.resolve(&m), m.radius_md());
        assert_eq!(RadiusRole::Lg.resolve(&m), m.radius_lg());
        assert_eq!(RadiusRole::Xl.resolve(&m), m.radius_xl());
        assert_eq!(RadiusRole::BubbleTail.resolve(&m), m.radius_bubble_tail());
        assert!(RadiusRole::Full.resolve(&m) > m.radius_xl());
    }

    #[gpui::test]
    fn surface_roles_and_fluent_modifiers_resolve_and_render(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);

            let roles = [
                SurfaceRole::Rail,
                SurfaceRole::Background,
                SurfaceRole::Sidebar,
                SurfaceRole::Secondary,
                SurfaceRole::Input,
                SurfaceRole::Elevated,
                SurfaceRole::Scrim,
                SurfaceRole::Danger,
                SurfaceRole::Warning,
                SurfaceRole::Primary,
            ];
            for role in roles {
                let _ = role.bg(cx);
                let _ = role.fg(cx);
            }
            assert_eq!(SurfaceRole::Rail.bg(cx), cx.product().rail());
            assert_eq!(SurfaceRole::Rail.fg(cx), cx.theme().foreground);
            assert_eq!(SurfaceRole::Background.bg(cx), cx.theme().background);
            assert_eq!(SurfaceRole::Sidebar.bg(cx), cx.theme().sidebar);
            assert_eq!(SurfaceRole::Input.bg(cx), cx.product().input());
            assert_eq!(SurfaceRole::Input.fg(cx), cx.theme().foreground);
            assert_eq!(SurfaceRole::Primary.bg(cx), cx.theme().primary);
        });

        struct ModifierView;
        impl Render for ModifierView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                let metrics = Metrics::default();
                div()
                    .size_full()
                    .layer_surface(SurfaceRole::Background, cx)
                    .layer_pad(SpacingScale::Md, &metrics)
                    .layer_gap(SpacingScale::Sm, &metrics)
                    .child(
                        div()
                            .layer_surface(SurfaceRole::Secondary, cx)
                            .layer_pad_xy(SpacingScale::Lg, SpacingScale::Sm, &metrics)
                            .layer_radius(RadiusRole::Lg, &metrics)
                            .layer_border(cx)
                            .child("styled")
                            .with_transition(TransitionKind::Overlay, "mod-anim", metrics),
                    )
            }
        }

        let handle = cx.open_window(size(px(320.0), px(240.0)), |_, _| ModifierView);
        let visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
    }
}
