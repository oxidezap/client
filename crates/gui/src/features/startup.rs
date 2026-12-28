//! Starting up: one centered stage showing which step is running.

use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Styled as _, div,
    prelude::FluentBuilder as _, relative,
};
use gpui_component::ActiveTheme as _;
use gpui_component::{Icon, IconName};

use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{Card, CenteredStage, RadiusRole, SpacingScale, SurfaceRole, parts};

/// A step in getting from launch to a usable window.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Step {
    /// Opening the local store.
    Loading,
    /// Reaching WhatsApp.
    Connecting,
    /// Pulling history after a successful pair.
    Syncing,
}

impl Step {
    pub const ALL: [Self; 3] = [Self::Loading, Self::Connecting, Self::Syncing];

    pub fn label(self) -> &'static str {
        match self {
            Self::Loading => crate::tr!(OpeningYourMessageStore),
            Self::Connecting => crate::tr!(ConnectingToWhatsapp),
            Self::Syncing => crate::tr!(SyncingRecentChats),
        }
    }

    /// Deterministic progress fraction for the startup line loader.
    pub const fn progress(self) -> f32 {
        match self {
            Self::Loading => 1.0 / 3.0,
            Self::Connecting => 2.0 / 3.0,
            Self::Syncing => 0.92,
        }
    }

    /// The headline while this step is the current one.
    pub fn title(self) -> &'static str {
        match self {
            Self::Loading => crate::tr!(StartingUp),
            Self::Connecting => crate::tr!(Connecting),
            Self::Syncing => crate::tr!(AlmostThere),
        }
    }
}

pub fn render_loading_view(cx: &App) -> impl IntoElement + use<> {
    render_progress(Step::Loading, cx)
}

pub fn render_connecting_view(cx: &App) -> impl IntoElement + use<> {
    render_progress(Step::Connecting, cx)
}

pub fn render_syncing_view(cx: &App) -> impl IntoElement + use<> {
    render_progress(Step::Syncing, cx)
}

fn render_progress(current: Step, cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;

    CenteredStage::new(metrics)
        .id("startup-screen")
        .surface(SurfaceRole::Sidebar)
        .padding(SpacingScale::Xxl)
        .gap(SpacingScale::Xxl)
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(gpui::FontWeight::NORMAL)
                .text_color(cx.theme().foreground)
                .child(current.title()),
        )
        .child(
            div()
                .id("startup-progress-track")
                .w(metrics.space_xxl() * 10.0)
                .h(metrics.space_xs())
                .rounded_full()
                .bg(cx.theme().border)
                .overflow_hidden()
                .child(
                    div()
                        .id("startup-progress-fill")
                        .h_full()
                        .w(relative(current.progress()))
                        .rounded_full()
                        .bg(cx.theme().primary),
                ),
        )
        .child(
            Card::new(metrics)
                .surface(SurfaceRole::Elevated)
                .padding(SpacingScale::Xl)
                .gap(SpacingScale::Lg)
                .radius(RadiusRole::Lg)
                .bordered(true)
                .elevated(true)
                .children(
                    Step::ALL
                        .into_iter()
                        .map(|step| render_step(step, current, metrics, cx)),
                ),
        )
}

fn render_step(step: Step, current: Step, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let is_done = step < current;
    let is_current = step == current;
    let subtle = parts::subtle(cx);

    div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .text_size(metrics.text_secondary())
        .font_weight(if is_current {
            gpui::FontWeight::MEDIUM
        } else {
            gpui::FontWeight::NORMAL
        })
        .text_color(if is_current {
            cx.theme().foreground
        } else if is_done {
            cx.theme().muted_foreground
        } else {
            subtle
        })
        .child(
            div()
                .size(metrics.space_xl())
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .map(|el| {
                    if is_done {
                        el.child(
                            Icon::new(IconName::Check)
                                .size(metrics.icon_small())
                                .text_color(cx.theme().primary),
                        )
                    } else {
                        el.child(
                            div()
                                .size(if is_current {
                                    metrics.space_lg()
                                } else {
                                    metrics.space_md()
                                })
                                .rounded_full()
                                .when(is_current, |el| {
                                    el.border_2().border_color(cx.theme().primary)
                                })
                                .when(!is_current, |el| el.bg(subtle)),
                        )
                    }
                }),
        )
        .child(step.label())
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Render, TestAppContext, Window, div, px, size};

    #[test]
    fn startup_steps_progress_in_canonical_order_with_labels() {
        assert_eq!(Step::ALL, [Step::Loading, Step::Connecting, Step::Syncing]);
        assert!(Step::Loading < Step::Connecting);
        assert!(Step::Connecting < Step::Syncing);
        for step in Step::ALL {
            assert!(!step.label().is_empty());
            assert!(!step.title().is_empty());
        }
    }

    #[gpui::test]
    fn startup_views_render_across_all_steps(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct StartupView(Step);
        impl Render for StartupView {
            fn render(&mut self, _: &mut Window, cx: &mut gpui::Context<Self>) -> impl IntoElement {
                div().size_full().child(match self.0 {
                    Step::Loading => render_loading_view(cx).into_any_element(),
                    Step::Connecting => render_connecting_view(cx).into_any_element(),
                    Step::Syncing => render_syncing_view(cx).into_any_element(),
                })
            }
        }

        let handle = cx.open_window(size(px(800.0), px(600.0)), |_, _| {
            StartupView(Step::Loading)
        });
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        for step in Step::ALL {
            handle
                .update(&mut visual, |view, _, cx| {
                    view.0 = step;
                    cx.notify();
                })
                .unwrap();
            visual.run_until_parked();
        }
    }
}
