//! Border-based status ring implemented via [`crate::ui::AvatarNode::status_ring`].

use gpui::{App, Hsla, IntoElement, Pixels};

use crate::ui::AvatarNode;

/// An avatar ringed to show whether `unseen` of `count` updates are unwatched.
///
/// `size` is the outer footprint (ring + gap + avatar), matching a bare avatar
/// row without shifting horizontal alignment.
pub fn status_ring(
    identity: &str,
    name: &str,
    size: Pixels,
    count: usize,
    unseen: usize,
    ground: Hsla,
    _cx: &App,
) -> impl IntoElement + use<> {
    AvatarNode::new(identity.to_string(), name, size)
        .status_ring(count, unseen)
        .on(ground)
}
