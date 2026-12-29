//! Reusable deferred modal overlay styled in the Vercel Geist surface language.

use std::rc::Rc;

use gpui::{
    AnyElement, App, InteractiveElement as _, IntoElement, MouseButton, ParentElement as _, Pixels,
    RenderOnce, SharedString, StatefulInteractiveElement as _, Styled as _, Window, deferred, div,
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
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let close_for_backdrop = self.on_close.clone();
        let close_for_button = self.on_close;
        let close_id = SharedString::from(format!("{}-close", self.id));
        let panel_id = SharedString::from(format!("{}-panel", self.id));

        let backdrop = div()
            .id(self.id)
            .absolute()
            .inset_0()
            .size_full()
            .bg(theme.scrim)
            .occlude()
            .flex()
            .items_center()
            .justify_center()
            .p(metrics.space_xxl())
            .when_some(close_for_backdrop, |el, close| {
                el.on_mouse_down(MouseButton::Left, move |_, window, cx| {
                    close(window, cx);
                })
            })
            .child(
                div()
                    .id(panel_id)
                    .w(metrics.modal_min_width())
                    .max_w(metrics.modal_max_width())
                    .min_h(metrics.modal_min_height())
                    .max_h(metrics.modal_max_height())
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
                            .flex_1()
                            .min_h(Pixels::ZERO)
                            .overflow_y_scroll()
                            .p(metrics.space_xl())
                            .when_some(self.body, |el, body| el.child(body)),
                    ),
            );

        deferred(backdrop).with_priority(20)
    }
}
