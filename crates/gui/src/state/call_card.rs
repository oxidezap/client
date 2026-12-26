//! Where the call card sits, and whether it is collapsed.
//!
//! The call itself lives in [`oxidezap_core::CallState`], because the daemon
//! owns the session and hands a window the whole thing on attach. What stays
//! here is the part a second window must *not* inherit: this window's own
//! placement of the card. The card floats over the app rather than blocking
//! it, so its position and minimised flag outlive any single call — put it in
//! a corner once and it stays there.

use std::cell::Cell;
use std::rc::Rc;

use gpui::{Pixels, Point, Size};

/// One window's presentation of whatever call is up.
#[derive(Debug, Clone, Default)]
pub struct CallCard {
    /// Window-local presentation, reset when the call ends.
    presentation: Presentation,
    /// Where the card was dragged to, as an offset from its default corner.
    /// Kept across calls for the same reason.
    offset: Point<Pixels>,
    /// Pointer position at the last drag sample. Dragging is applied as a
    /// running delta rather than from a remembered start point, so a dropped
    /// or coalesced move event costs one frame of lag instead of snapping the
    /// card to the pointer.
    drag_anchor: Option<Point<Pixels>>,
    /// What the card actually laid out to, reported by the card itself as it
    /// is painted.
    ///
    /// Measured rather than assumed: the card is a different size ringing
    /// than connected, wider for video, and a pill when minimised, and every
    /// one of those changes with the density and the base font. Bounding a
    /// drag by anything *but* the real size is how a card ends up half off
    /// the window on one side and short of the edge on the other.
    ///
    /// A shared cell because the reporter is a paint callback, which outlives
    /// any borrow of this struct.
    measured: Rc<Cell<Size<Pixels>>>,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
enum Presentation {
    #[default]
    Floating,
    Minimized,
    Maximized,
}

impl CallCard {
    pub fn is_minimized(&self) -> bool {
        self.presentation == Presentation::Minimized
    }

    pub fn is_maximized(&self) -> bool {
        self.presentation == Presentation::Maximized
    }

    pub fn toggle_maximized(&mut self) {
        self.presentation = if self.is_maximized() {
            Presentation::Floating
        } else {
            Presentation::Maximized
        };
        self.end_drag();
    }

    /// Where the card has been dragged to.
    #[allow(dead_code)]
    pub fn offset(&self) -> Point<Pixels> {
        self.offset
    }

    pub fn set_minimized(&mut self, minimized: bool) {
        self.presentation = if minimized {
            Presentation::Minimized
        } else {
            Presentation::Floating
        };
        self.end_drag();
    }

    /// The call went away.
    ///
    /// A card that was minimised for the last call should not silently
    /// swallow the next one's ring; the dragged position is deliberate and
    /// stays.
    pub fn call_ended(&mut self) {
        self.presentation = Presentation::Floating;
        self.drag_anchor = None;
    }

    pub fn drag_by(&mut self, delta: Point<Pixels>) {
        self.offset.x += delta.x;
        self.offset.y += delta.y;
    }

    /// The pointer went down on the drag handle.
    pub fn begin_drag(&mut self, at: Point<Pixels>) {
        if !self.is_maximized() {
            self.drag_anchor = Some(at);
        }
    }

    /// The pointer moved while dragging. Returns whether the card moved.
    pub fn drag_to(&mut self, at: Point<Pixels>) -> bool {
        let Some(anchor) = self.drag_anchor else {
            return false;
        };
        if at == anchor {
            return false;
        }
        self.drag_by(Point {
            x: at.x - anchor.x,
            y: at.y - anchor.y,
        });
        self.drag_anchor = Some(at);
        true
    }

    pub fn end_drag(&mut self) {
        self.drag_anchor = None;
    }

    pub fn is_dragging(&self) -> bool {
        self.drag_anchor.is_some()
    }

    /// Where the card should report what it laid out to.
    pub fn measurement(&self) -> Rc<Cell<Size<Pixels>>> {
        Rc::clone(&self.measured)
    }

    /// How far the card may travel from its corner, in this window.
    ///
    /// The card is pinned to the top-right and offset from there, so the
    /// travel available is the window minus the card itself minus the inset
    /// it sits at — on both axes. Zero until the card has been painted once,
    /// which is correct: nothing can be dragged before it exists.
    fn travel(&self, viewport: Size<Pixels>, inset: Pixels) -> Point<Pixels> {
        let card = self.measured.get();
        // The doc comment above is the invariant, and it has to be enforced
        // rather than assumed: an unmeasured card is zero by zero, and
        // subtracting that from the window says the card may travel the whole
        // of it — which is how a drag before the first paint sent it off the
        // far edge.
        if card.width <= Pixels::ZERO || card.height <= Pixels::ZERO {
            return Point::default();
        }
        Point {
            x: (viewport.width - card.width - inset - inset).max(Pixels::ZERO),
            y: (viewport.height - card.height - inset - inset).max(Pixels::ZERO),
        }
    }

    /// Keep the card inside the window.
    ///
    /// Applied on every drag sample *and* on every frame: a window resized
    /// smaller than the offset the card was dragged to would otherwise leave
    /// it — and its hang-up control — off screen.
    pub fn clamp_to(&mut self, viewport: Size<Pixels>, inset: Pixels) {
        let travel = self.travel(viewport, inset);
        // Left and down from the top-right corner, so x is negative travel
        // and y is positive.
        self.offset.x = self.offset.x.clamp(-travel.x, Pixels::ZERO);
        self.offset.y = self.offset.y.clamp(Pixels::ZERO, travel.y);
    }

    /// The offset to draw at, clamped without disturbing the stored one.
    ///
    /// A window that shrinks and grows again should put the card back where
    /// it was rather than leaving it where the smaller window forced it.
    pub fn drawn_offset(&self, viewport: Size<Pixels>, inset: Pixels) -> Point<Pixels> {
        let travel = self.travel(viewport, inset);
        Point {
            x: self.offset.x.clamp(-travel.x, Pixels::ZERO),
            y: self.offset.y.clamp(Pixels::ZERO, travel.y),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{point, px, size};

    #[test]
    fn unmeasured_card_cannot_travel_off_screen() {
        let mut card = CallCard::default();
        let viewport = size(px(1200.0), px(800.0));
        card.begin_drag(point(px(100.0), px(100.0)));
        assert!(card.is_dragging());
        assert!(card.drag_to(point(px(50.0), px(250.0))));
        card.clamp_to(viewport, px(16.0));
        assert_eq!(card.offset(), Point::default());
        assert_eq!(card.drawn_offset(viewport, px(16.0)), Point::default());
    }

    #[test]
    fn measured_card_clamps_drag_bounds_and_preserves_offset_across_transient_shrink() {
        let mut card = CallCard::default();
        card.measurement().set(size(px(340.0), px(180.0)));
        let large = size(px(1000.0), px(700.0));
        let inset = px(16.0);

        card.begin_drag(point(px(900.0), px(50.0)));
        assert!(card.drag_to(point(px(200.0), px(400.0))));
        card.clamp_to(large, inset);
        assert_eq!(card.offset(), point(px(-628.0), px(350.0)));

        // Shrinking the window clamps drawn_offset without overwriting stored offset.
        let small = size(px(500.0), px(300.0));
        assert_eq!(card.drawn_offset(small, inset), point(px(-128.0), px(88.0)));
        assert_eq!(card.offset(), point(px(-628.0), px(350.0)));

        // Restoring the large viewport restores the remembered offset.
        assert_eq!(
            card.drawn_offset(large, inset),
            point(px(-628.0), px(350.0))
        );
    }

    #[test]
    fn minimize_maximize_and_call_ended_reset_presentation_but_keep_offset() {
        let mut card = CallCard::default();
        card.measurement().set(size(px(340.0), px(180.0)));
        card.begin_drag(point(px(500.0), px(50.0)));
        card.drag_to(point(px(460.0), px(90.0)));
        let remembered = card.offset();

        card.set_minimized(true);
        assert!(card.is_minimized());
        assert!(!card.is_dragging());

        card.toggle_maximized();
        assert!(card.is_maximized());
        assert!(!card.is_minimized());

        // Dragging is disabled while maximized.
        card.begin_drag(point(px(10.0), px(10.0)));
        assert!(!card.is_dragging());

        card.call_ended();
        assert!(!card.is_minimized());
        assert!(!card.is_maximized());
        assert_eq!(card.offset(), remembered);
    }
}
