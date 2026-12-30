use gpui::{Pixels, ScrollHandle, Window};
use oxidezap_core::ChatMessage;

pub(super) struct HistoryStart {
    id: String,
    sender: String,
    mine: bool,
    pub child: usize,
}

impl HistoryStart {
    pub fn new(row: &ChatMessage, child: usize) -> Self {
        Self {
            id: row.id.clone(),
            sender: row.sender.clone(),
            mine: row.is_from_me,
            child,
        }
    }

    pub fn matches(&self, row: &ChatMessage) -> bool {
        self.id == row.id && self.mine == row.is_from_me && (self.mine || self.sender == row.sender)
    }
}

// Measure the same row on both sides of layout. Appends, day dividers
// and the disappearing load button make a total-height delta unreliable.
pub(super) fn preserve_position(scroll: &ScrollHandle, old: usize, new: usize, window: &Window) {
    let Some(bounds) = scroll.bounds_for_item(old) else {
        return;
    };
    let before = bounds.top() - scroll.bounds().top();
    let offset = scroll.offset();
    let handle = scroll.clone();
    window.on_next_frame(move |window, _| {
        if handle.offset() != offset {
            return;
        }
        let Some(bounds) = handle.bounds_for_item(new) else {
            return;
        };
        let after = bounds.top() - handle.bounds().top();
        let y = (offset.y + before - after)
            .clamp(-handle.max_offset().y.max(Pixels::ZERO), Pixels::ZERO);
        if y != offset.y {
            handle.set_offset(gpui::point(offset.x, y));
            window.refresh();
        }
    });
}

pub(super) fn visible_items(
    scroll: &ScrollHandle,
    items: impl IntoIterator<Item = usize>,
) -> Vec<usize> {
    let viewport = scroll.bounds();
    let offset = scroll.offset();
    items
        .into_iter()
        .filter(|&index| {
            scroll.bounds_for_item(index).is_some_and(|mut row| {
                row.origin += offset;
                let visible = viewport.intersect(&row);
                visible.size.width > Pixels::ZERO && visible.size.height > Pixels::ZERO
            })
        })
        .take(oxidezap_core::MAX_VISIBLE_READ)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::{Context, IntoElement, Render, div, prelude::*, px, size};

    #[derive(Default)]
    struct Timeline {
        handle: ScrollHandle,
        prepended: bool,
        preserve: bool,
    }

    impl Render for Timeline {
        fn render(&mut self, window: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            if std::mem::take(&mut self.preserve) {
                preserve_position(&self.handle, 1, 3, window);
            }
            let heights = if self.prepended {
                vec![45., 35., 30., 80., 120.]
            } else {
                vec![20., 80., 120.]
            };
            div()
                .id("page-test")
                .size_full()
                .flex()
                .flex_col()
                .overflow_y_scroll()
                .track_scroll(&self.handle)
                .children(
                    heights
                        .into_iter()
                        .map(|height| div().flex_shrink_0().h(px(height))),
                )
        }
    }

    #[gpui::test]
    fn prepend_preserves_the_reading_position_when_the_load_button_disappears(
        cx: &mut gpui::TestAppContext,
    ) {
        let window = cx.open_window(size(px(160.), px(100.)), |_, _| Timeline::default());
        cx.run_until_parked();
        window
            .update(cx, |view, _, cx| {
                view.handle.set_offset(gpui::point(px(0.), px(-31.)));
                assert_eq!(
                    view.handle.bounds_for_item(1).unwrap().top() - view.handle.bounds().top(),
                    px(20.)
                );
                view.prepended = true;
                view.preserve = true;
                cx.notify();
            })
            .unwrap();
        cx.run_until_parked();
        window
            .update(cx, |view, window, cx| {
                assert!(window.simulate_next_frame(cx) > 0);
                let first =
                    view.handle.bounds_for_item(3).unwrap().top() - view.handle.bounds().top();
                assert_eq!(first + view.handle.offset().y, px(-11.));
            })
            .unwrap();
    }
}

#[cfg(test)]
mod reading_tests {
    use super::*;
    use gpui::{Context, Render, div, prelude::*, px, size};

    struct Reading(ScrollHandle);
    impl Render for Reading {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            div()
                .id("reading-test")
                .size_full()
                .overflow_y_scroll()
                .track_scroll(&self.0)
                .flex()
                .flex_col()
                .children((0..5).map(|_| div().h(px(80.)).flex_shrink_0()))
        }
    }

    #[gpui::test]
    fn read_candidates_must_intersect_the_laid_out_viewport(cx: &mut gpui::TestAppContext) {
        let scroll = ScrollHandle::new();
        let window = cx.open_window(size(px(200.), px(150.)), |_, _| Reading(scroll.clone()));
        cx.run_until_parked();
        assert_eq!(visible_items(&scroll, [0, 1, 2, 3, 4]), [0, 1]);
        window
            .update(cx, |_, window, _| {
                scroll.scroll_to_top_of_item(2);
                window.refresh();
            })
            .unwrap();
        cx.run_until_parked();
        assert_eq!(visible_items(&scroll, [0, 1, 2, 3, 4]), [2, 3]);
    }
}
