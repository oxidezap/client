//! Secondary press: one action for right-click and touch long-press.
//!
//! [`secondary_press`] is a transparent canvas overlay covering its
//! `relative` parent. It never blocks the primary press — the hitbox is
//! [`HitboxBehavior::Normal`], so clicks, hover, and scrolling underneath
//! behave as if the overlay were absent — and it claims only the two
//! secondary gestures:
//!
//! - a right-button mouse down, and
//! - the `Started` phase of a GPUI [`LongPressEvent`], claimed with
//!   `window.prevent_default()` so the touch is not also read as a scroll,
//!   a tap, or a text selection.
//!
//! Listeners run in the bubble phase and a claimed press stops
//! propagation, so when overlays nest the innermost one painted last wins
//! and an outer overlay (painted earlier, e.g. a timeline background under
//! its bubbles) only sees presses no inner overlay claimed. A press an
//! inner element already claimed (`window.default_prevented()`, such as a
//! text input's own long-press selection) is left alone.

use std::rc::Rc;

use gpui::{
    App, HitboxBehavior, IntoElement, LongPressEvent, MouseButton, MouseDownEvent, Pixels, Point,
    Styled as _, TouchPhase, Window, canvas,
};

/// Overlay invoking `action` at the press position on right-click or
/// long-press. Add it as the last child of a `relative` element to cover
/// that element, or as an early child to sit under nested overlays.
pub fn secondary_press(
    action: impl Fn(Point<Pixels>, &mut Window, &mut App) + 'static,
) -> gpui::AnyElement {
    let action: Rc<dyn Fn(Point<Pixels>, &mut Window, &mut App)> = Rc::new(action);
    canvas(
        |bounds, window, _| window.insert_hitbox(bounds, HitboxBehavior::Normal),
        move |_, hitbox, window, _| {
            let right_click = action.clone();
            let hitbox_right = hitbox.clone();
            window.on_mouse_event(move |event: &MouseDownEvent, phase, window, cx| {
                if event.button == MouseButton::Right
                    && phase.bubble()
                    && !window.default_prevented()
                    && hitbox_right.is_hovered(window)
                {
                    window.prevent_default();
                    cx.stop_propagation();
                    right_click(event.position, window, cx);
                }
            });
            window.on_mouse_event(move |event: &LongPressEvent, phase, window, cx| {
                if event.phase == TouchPhase::Started
                    && phase.bubble()
                    && !window.default_prevented()
                    && hitbox.is_hovered_at(event.start_position, window)
                {
                    // Claim the touch: without this GPUI also treats the
                    // rest of it as scrolling, tapping, or selecting.
                    window.prevent_default();
                    cx.stop_propagation();
                    action(event.start_position, window, cx);
                }
            });
        },
    )
    .absolute()
    .inset_0()
    .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::{cell::RefCell, rc::Rc};

    use std::time::Duration;

    use gpui::{
        GestureTuning, InteractiveElement as _, IntoElement, LongPressEvent, MouseButton,
        ParentElement as _, PlatformInput, Point, Render, StatefulInteractiveElement as _,
        Styled as _, TouchEvent, TouchId, TouchPhase, div, point, px, size,
    };

    use super::secondary_press;

    type Log = Rc<RefCell<Vec<(&'static str, Point<gpui::Pixels>)>>>;

    /// Timeline shape: the background overlay is painted first, the bubble
    /// (with its own overlay as last child) over it.
    struct Nested(Log);

    impl Render for Nested {
        fn render(
            &mut self,
            _: &mut gpui::Window,
            _: &mut gpui::Context<Self>,
        ) -> impl IntoElement {
            let outer = self.0.clone();
            let inner = self.0.clone();
            let click = self.0.clone();
            div()
                .relative()
                .size_full()
                .child(secondary_press(move |position, _, _| {
                    outer.borrow_mut().push(("outer", position));
                }))
                .child(
                    div()
                        .id("inner")
                        .relative()
                        .w(px(120.))
                        .h(px(80.))
                        .on_click(move |event, _, _| {
                            click.borrow_mut().push(("click", event.position()));
                        })
                        .child(secondary_press(move |position, _, _| {
                            inner.borrow_mut().push(("inner", position));
                        })),
                )
        }
    }

    fn open(cx: &mut gpui::TestAppContext) -> (Log, gpui::VisualTestContext) {
        let log: Log = Rc::new(RefCell::new(Vec::new()));
        let handle = cx.open_window(size(px(300.), px(200.)), {
            let log = log.clone();
            move |_, _| Nested(log)
        });
        let visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        (log, visual)
    }

    fn long_press(
        visual: &mut gpui::VisualTestContext,
        phase: TouchPhase,
        position: Point<gpui::Pixels>,
    ) {
        visual.update(|window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::LongPress(LongPressEvent {
                    phase,
                    start_position: position,
                    position,
                }),
                cx,
            );
        });
        visual.run_until_parked();
    }

    #[gpui::test]
    fn right_click_and_long_press_reach_only_the_innermost_overlay(cx: &mut gpui::TestAppContext) {
        let (log, mut visual) = open(cx);
        let inside = point(px(60.), px(40.));
        let outside = point(px(220.), px(150.));

        visual.simulate_mouse_down(inside, MouseButton::Right, Default::default());
        visual.simulate_mouse_up(inside, MouseButton::Right, Default::default());
        visual.run_until_parked();
        assert_eq!(&*log.borrow(), &[("inner", inside)]);

        log.borrow_mut().clear();
        long_press(&mut visual, TouchPhase::Started, inside);
        assert_eq!(&*log.borrow(), &[("inner", inside)]);

        log.borrow_mut().clear();
        visual.simulate_mouse_down(outside, MouseButton::Right, Default::default());
        visual.simulate_mouse_up(outside, MouseButton::Right, Default::default());
        visual.run_until_parked();
        assert_eq!(&*log.borrow(), &[("outer", outside)]);

        log.borrow_mut().clear();
        long_press(&mut visual, TouchPhase::Started, outside);
        assert_eq!(&*log.borrow(), &[("outer", outside)]);
    }

    fn touch(
        visual: &mut gpui::VisualTestContext,
        phase: TouchPhase,
        position: Point<gpui::Pixels>,
    ) {
        visual.update(|window, cx| {
            let _ = window.dispatch_event(
                PlatformInput::Touch(TouchEvent {
                    id: TouchId(1),
                    phase,
                    position,
                    predicted_position: None,
                    force: None,
                    timestamp: None,
                }),
                cx,
            );
        });
        visual.run_until_parked();
    }

    /// Through the real recognizer, not a synthetic `LongPressEvent`:
    /// a stationary hold past the deadline opens the secondary action
    /// once and its release is not also a primary click, while a
    /// short tap still clicks.
    #[gpui::test]
    fn held_touch_fires_secondary_once_and_never_clicks(cx: &mut gpui::TestAppContext) {
        let (log, mut visual) = open(cx);
        let inside = point(px(60.), px(40.));

        touch(&mut visual, TouchPhase::Started, inside);
        visual
            .executor()
            .advance_clock(GestureTuning::default().long_press_duration + Duration::from_millis(1));
        visual.run_until_parked();
        touch(&mut visual, TouchPhase::Ended, inside);
        assert_eq!(&*log.borrow(), &[("inner", inside)]);

        log.borrow_mut().clear();
        touch(&mut visual, TouchPhase::Started, inside);
        touch(&mut visual, TouchPhase::Ended, inside);
        assert_eq!(&*log.borrow(), &[("click", inside)]);
    }

    #[gpui::test]
    fn later_long_press_phases_and_primary_clicks_do_not_fire(cx: &mut gpui::TestAppContext) {
        let (log, mut visual) = open(cx);
        let inside = point(px(60.), px(40.));

        for phase in [TouchPhase::Moved, TouchPhase::Ended, TouchPhase::Cancelled] {
            long_press(&mut visual, phase, inside);
        }
        assert!(log.borrow().is_empty());

        // The overlay must not swallow the primary press underneath it.
        visual.simulate_click(inside, Default::default());
        visual.run_until_parked();
        assert_eq!(&*log.borrow(), &[("click", inside)]);
    }
}
