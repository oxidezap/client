//! Platform-sensitive keyboard geometry.

use gpui::{Bounds, Pixels, Size};

/// The key that opens message search in the active conversation.
pub fn conversation_search_key() -> &'static str {
    imp::conversation_search_key()
}

/// The keys that page through the active conversation.
pub fn chat_history_page_keys() -> (&'static str, &'static str) {
    imp::chat_history_page_keys()
}

/// Whether the primary pointer is coarse (a finger, not a mouse).
///
/// On a coarse-pointer device a software keyboard covers half the window,
/// so focus must be the user's own gesture: auto-focusing a field on
/// navigation would summon the keyboard over the conversation they just
/// opened. Callers gate *automatic* focus on this; a tap still focuses and
/// requests the keyboard.
pub fn coarse_pointer() -> bool {
    imp::coarse_pointer()
}

/// Padding that keeps the layout inside the visible part of the window:
/// `(top, right, bottom, left)`.
///
/// The layout viewport does not shrink when a software keyboard opens —
/// the *visual* viewport does, and it can also pan. Padding the root by
/// the occluded strips is what lifts the composer above the keyboard
/// instead of leaving it underneath. `visible` is expected already
/// intersected with the safe area (`Window::fully_visible_bounds`), so
/// this also answers for notches under `viewport-fit=cover`. A visible
/// rectangle that somehow exceeds the viewport pads by nothing rather
/// than by a negative amount.
pub fn visible_padding(viewport: Size<Pixels>, visible: Bounds<Pixels>) -> [Pixels; 4] {
    let zero = Pixels::ZERO;
    [
        visible.top().max(zero),
        (viewport.width - visible.right()).max(zero),
        (viewport.height - visible.bottom()).max(zero),
        visible.left().max(zero),
    ]
}

/// The scroll handle measures the conversation below the title bar and header.
pub fn page_offset(current: Pixels, height: Pixels, maximum: Pixels, down: bool) -> Pixels {
    let distance = height.max(Pixels::ZERO);
    (current + if down { -distance } else { distance })
        .clamp(-maximum.max(Pixels::ZERO), Pixels::ZERO)
}

#[cfg(not(target_family = "wasm"))]
mod imp {
    pub(super) fn conversation_search_key() -> &'static str {
        "secondary-f"
    }

    pub(super) fn chat_history_page_keys() -> (&'static str, &'static str) {
        ("pageup", "pagedown")
    }

    /// A desktop window has a hardware keyboard; nothing to summon and
    /// nothing covering the composer, so automatic focus stays.
    pub(super) fn coarse_pointer() -> bool {
        false
    }
}

#[cfg(target_family = "wasm")]
mod imp {
    pub(super) fn conversation_search_key() -> &'static str {
        "secondary-f"
    }

    pub(super) fn chat_history_page_keys() -> (&'static str, &'static str) {
        ("pageup", "pagedown")
    }

    /// Asked live, not cached at startup: a tablet that gains a mouse (or
    /// loses one) changes its primary pointer without reloading the page,
    /// and the answer is only wanted at the moment focus would move.
    pub(super) fn coarse_pointer() -> bool {
        web_sys::window()
            .and_then(|window| window.match_media("(pointer: coarse)").ok().flatten())
            .is_some_and(|query| query.matches())
    }
}

#[cfg(test)]
mod tests {
    use super::{chat_history_page_keys, conversation_search_key};

    #[test]
    fn zero_or_negative_content_height_never_reverses_paging() {
        use gpui::px;
        for height in [0., -33.] {
            for down in [true, false] {
                assert_eq!(
                    super::page_offset(px(-40.), px(height), px(100.), down),
                    px(-40.)
                );
            }
        }
        assert_eq!(
            super::page_offset(px(-40.), px(75.), px(100.), true),
            px(-100.)
        );
        assert_eq!(
            super::page_offset(px(-40.), px(75.), px(100.), false),
            px(0.)
        );
    }

    #[test]
    fn conversation_search_uses_the_platform_secondary_modifier() {
        assert_eq!(conversation_search_key(), "secondary-f");
    }

    #[test]
    fn history_page_keys_are_directional() {
        assert_eq!(chat_history_page_keys(), ("pageup", "pagedown"));
    }

    #[test]
    fn visible_padding_lifts_the_layout_above_the_keyboard() {
        use gpui::{Bounds, point, px, size};
        let viewport = size(px(390.), px(844.));
        // Keyboard open: the visual viewport keeps the top 500px.
        assert_eq!(
            super::visible_padding(
                viewport,
                Bounds::new(point(px(0.), px(0.)), size(px(390.), px(500.)))
            ),
            [px(0.), px(0.), px(344.), px(0.)]
        );
        // Panned visual viewport under a notch: every strip counts.
        assert_eq!(
            super::visible_padding(
                viewport,
                Bounds::new(point(px(10.), px(47.)), size(px(370.), px(460.)))
            ),
            [px(47.), px(10.), px(337.), px(10.)]
        );
        // Nothing occluded, and an oversized visible rect, pad by zero.
        for visible in [
            Bounds::new(point(px(0.), px(0.)), viewport),
            Bounds::new(point(px(-5.), px(-5.)), size(px(400.), px(900.))),
        ] {
            assert_eq!(
                super::visible_padding(viewport, visible),
                [px(0.), px(0.), px(0.), px(0.)]
            );
        }
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn a_desktop_pointer_is_never_coarse() {
        assert!(!super::coarse_pointer());
    }
}
