//! Reusable pure-GPUI vertical custom scrollbar backed by [`gpui::ScrollHandle`].
//!
//! Supports both track click-to-jump and smooth thumb dragging via GPUI drag payloads.

use std::rc::Rc;

use gpui::{
    App, AppContext as _, DragMoveEvent, InteractiveElement as _, IntoElement, MouseButton,
    MouseDownEvent, ParentElement as _, Pixels, RenderOnce, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled as _, Window, div, point,
};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

#[derive(Clone)]
struct ScrollThumbDrag {
    start_y: f32,
    start_scroll_y: f32,
    max_y: f32,
    travel: f32,
    handle: ScrollHandle,
}

/// Minimal translucent vertical scrollbar thumb overlaid on the right edge of a
/// scrollable container using `.track_scroll(&handle)`.
type ScrollCallback = Rc<dyn Fn(&mut App)>;

#[derive(IntoElement)]
pub struct CustomScrollbar {
    id: SharedString,
    handle: ScrollHandle,
    on_scroll: Option<ScrollCallback>,
}

impl CustomScrollbar {
    pub fn vertical(id: impl Into<SharedString>, handle: ScrollHandle) -> Self {
        Self {
            id: id.into(),
            handle,
            on_scroll: None,
        }
    }

    pub fn on_scroll(mut self, callback: impl Fn(&mut App) + 'static) -> Self {
        self.on_scroll = Some(Rc::new(callback));
        self
    }
}

impl RenderOnce for CustomScrollbar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let metrics = cx.product().metrics;

        let max_y = f32::from(self.handle.max_offset().y).max(0.0);
        let viewport_h = f32::from(self.handle.bounds().size.height);

        if max_y <= 0.5 || viewport_h <= 1.0 {
            return div().into_any_element();
        }

        let content_h = viewport_h + max_y;
        let pad = f32::from(metrics.space_xs());
        let track_h = (viewport_h - pad * 2.0).max(16.0);
        let min_thumb = f32::from(metrics.space_xxl());
        let thumb_h = ((viewport_h / content_h) * track_h).clamp(min_thumb, track_h);
        let travel = (track_h - thumb_h).max(1.0);
        let current_y = (-f32::from(self.handle.offset().y)).clamp(0.0, max_y);
        let ratio = current_y / max_y;
        let thumb_top = ratio * travel;

        let on_drag_scroll = self.on_scroll.clone();
        let on_click_scroll = self.on_scroll;
        let handle_click = self.handle.clone();
        let handle_drag = self.handle;
        let thumb_bg = theme.muted_foreground.opacity(0.38);
        let thumb_hover = theme.muted_foreground.opacity(0.68);
        let thumb_id = SharedString::from(format!("{}-thumb", self.id));

        div()
            .id(self.id)
            .absolute()
            .top(metrics.space_xs())
            .bottom(metrics.space_xs())
            .right(metrics.space_xxs())
            .w(metrics.space_md())
            .flex()
            .justify_center()
            .cursor_pointer()
            .on_drag_move::<ScrollThumbDrag>(
                move |ev: &DragMoveEvent<ScrollThumbDrag>, window, cx| {
                    let drag = ev.drag(cx);
                    let delta_y = f32::from(ev.event.position.y) - drag.start_y;
                    let next_scroll = (drag.start_scroll_y + (delta_y / drag.travel) * drag.max_y)
                        .clamp(0.0, drag.max_y);
                    drag.handle
                        .set_offset(point(drag.handle.offset().x, Pixels::from(-next_scroll)));
                    if let Some(notify) = &on_drag_scroll {
                        notify(cx);
                    }
                    window.refresh();
                },
            )
            .on_mouse_down(MouseButton::Left, move |ev: &MouseDownEvent, window, cx| {
                let bounds = handle_click.bounds();
                let local_y = f32::from(ev.position.y - bounds.origin.y) - pad;
                let click_ratio = (local_y / track_h).clamp(0.0, 1.0);
                let target_y = -click_ratio * max_y;
                handle_click.set_offset(point(handle_click.offset().x, Pixels::from(target_y)));
                if let Some(notify) = &on_click_scroll {
                    notify(cx);
                }
                window.refresh();
            })
            .child(
                div()
                    .id(thumb_id)
                    .absolute()
                    .top(Pixels::from(thumb_top))
                    .w(metrics.space_xs())
                    .h(Pixels::from(thumb_h))
                    .rounded_full()
                    .bg(thumb_bg)
                    .hover(move |s| s.bg(thumb_hover))
                    .on_drag(
                        ScrollThumbDrag {
                            start_y: 0.0,
                            start_scroll_y: current_y,
                            max_y,
                            travel,
                            handle: handle_drag,
                        },
                        |drag, pos, _window, cx| {
                            let mut active = drag.clone();
                            active.start_y = f32::from(pos.y);
                            cx.new(|_| EmptyDragView(active))
                        },
                    ),
            )
            .into_any_element()
    }
}

struct EmptyDragView(#[allow(dead_code)] ScrollThumbDrag);

impl gpui::Render for EmptyDragView {
    fn render(&mut self, _window: &mut Window, _cx: &mut gpui::Context<Self>) -> impl IntoElement {
        div()
    }
}
