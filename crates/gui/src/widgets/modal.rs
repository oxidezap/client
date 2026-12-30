//! Reusable deferred modal overlay styled in the Vercel Geist surface language.

use std::rc::Rc;

use gpui::{
    Animation, AnimationExt as _, AnyElement, App, InteractiveElement as _, IntoElement,
    MouseButton, ParentElement as _, Pixels, RenderOnce, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, anchored, deferred, div, point,
    prelude::FluentBuilder as _,
};

use super::content::{Divider, Heading, IconButton, IconName, Text, TextScale};
use super::hierarchy::Relevancy;
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

type CloseFn = Rc<dyn Fn(&mut Window, &mut App) + 'static>;

/// Centered deferred modal dialog with dimmed occluding backdrop and close icon.
#[derive(IntoElement)]
pub struct Modal {
    id: SharedString,
    title: SharedString,
    subtitle: Option<SharedString>,
    on_close: Option<CloseFn>,
    body: Option<AnyElement>,
}

impl Modal {
    pub fn new(id: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            title: title.into(),
            subtitle: None,
            on_close: None,
            body: None,
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }

    pub fn body(mut self, body: impl IntoElement) -> Self {
        self.body = Some(body.into_any_element());
        self
    }
}

impl RenderOnce for Modal {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let close_for_backdrop = self.on_close.clone();
        let close_for_button = self.on_close;
        let close_id = SharedString::from(format!("{}-close", self.id));
        let panel_id = SharedString::from(format!("{}-panel", self.id));

        let viewport = window.viewport_size();
        let margin = metrics
            .space_lg()
            .min(viewport.width * 0.05)
            .min(viewport.height * 0.05);
        let width = metrics.modal_min_width().min(viewport.width - margin * 2.);
        let height = metrics
            .modal_max_height()
            .min(viewport.height - margin * 2.);
        let distance = metrics.space_sm();
        let backdrop = div()
            .id(self.id)
            .w(viewport.width)
            .h(viewport.height)
            .bg(theme.scrim.opacity(0.32))
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(margin)
            .when_some(close_for_backdrop, |el, close| {
                el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    close(window, cx);
                })
            })
            .child(
                div()
                    .id(panel_id.clone())
                    .debug_selector(move || panel_id.to_string())
                    .w(width)
                    .max_h(height)
                    .shadow_lg()
                    .bg(theme.elevated)
                    .border_1()
                    .border_color(theme.border)
                    .rounded(theme.radius_lg)
                    .flex()
                    .flex_col()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| {
                        cx.stop_propagation();
                    })
                    .child(
                        div()
                            .w_full()
                            .flex_shrink_0()
                            .px(metrics.space_xl())
                            .py(metrics.space_lg())
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap(metrics.space_md())
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(Pixels::ZERO)
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .child(Heading::subtitle(self.title))
                                    .when_some(self.subtitle, |el, sub| {
                                        el.child(
                                            Text::new(sub)
                                                .scale(TextScale::Meta)
                                                .relevancy(Relevancy::Muted),
                                        )
                                    }),
                            )
                            .child({
                                let btn = IconButton::new(close_id, IconName::X);
                                if let Some(close) = close_for_button {
                                    btn.on_click(move |window, cx| close(window, cx))
                                } else {
                                    btn
                                }
                            }),
                    )
                    .child(Divider::new())
                    .child(
                        div()
                            .id("modal-body-scroll")
                            .debug_selector(|| "modal-body-scroll".into())
                            .min_h(Pixels::ZERO)
                            .overflow_y_scroll()
                            .p(metrics.space_xl())
                            .when_some(self.body, |el, body| el.child(body)),
                    )
                    .with_animation(
                        "modal-enter",
                        Animation::new(std::time::Duration::from_millis(super::FAST_MS))
                            .with_easing(super::ease_out_cubic),
                        move |el, progress| {
                            el.relative()
                                .top(distance * (1. - progress))
                                .opacity(progress)
                        },
                    ),
            );

        deferred(
            anchored()
                .position(point(Pixels::ZERO, Pixels::ZERO))
                .child(backdrop),
        )
        .with_priority(25)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn short_dialog_is_centered_and_stays_inside_a_narrow_viewport(cx: &mut gpui::TestAppContext) {
        use gpui::{Context, Render, px, size};
        struct Example;
        impl Render for Example {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div().size_full().child(
                    div()
                        .w(px(190.))
                        .child(Modal::new("example", "Question").body(div().child("What time?"))),
                )
            }
        }
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
        });
        let handle = cx.open_window(size(px(360.), px(340.)), |_, _| Example);
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let panel = visual.debug_bounds("example-panel").unwrap();
        let body = visual.debug_bounds("modal-body-scroll").unwrap();
        assert!(body.size.height > Pixels::ZERO);
        assert!(panel.size.width < px(360.) && panel.size.height < px(300.));
        assert!((f32::from(panel.center().x) - 180.).abs() < 2.);
        assert!((f32::from(panel.center().y) - 170.).abs() < 20.);
    }
}
