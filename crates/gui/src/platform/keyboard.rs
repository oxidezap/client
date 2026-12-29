//! Platform-sensitive keyboard geometry.

use gpui::Pixels;

/// The key that opens message search in the active conversation.
pub fn conversation_search_key() -> &'static str {
    imp::conversation_search_key()
}

/// The keys that page through the active conversation.
pub fn chat_history_page_keys() -> (&'static str, &'static str) {
    imp::chat_history_page_keys()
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
}

#[cfg(target_family = "wasm")]
mod imp {
    pub(super) fn conversation_search_key() -> &'static str {
        "secondary-f"
    }

    pub(super) fn chat_history_page_keys() -> (&'static str, &'static str) {
        ("pageup", "pagedown")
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
}
