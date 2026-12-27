//! Border-based status ring implemented via [`crate::ui::AvatarNode::status_ring`].

use gpui::{App, Hsla, ImageSource, IntoElement, Pixels};

use crate::ui::AvatarNode;

/// An avatar ringed to show whether `unseen` of `count` updates are unwatched.
///
/// `size` is the outer footprint (ring + gap + avatar), matching a bare avatar
/// row without shifting horizontal alignment.
#[allow(clippy::too_many_arguments)]
pub fn status_ring(
    identity: &str,
    name: &str,
    size: Pixels,
    count: usize,
    unseen: usize,
    image: Option<ImageSource>,
    ground: Hsla,
    _cx: &App,
) -> impl IntoElement + use<> {
    AvatarNode::new(identity.to_string(), name, size)
        .image(image)
        .status_ring(count, unseen)
        .on(ground)
}
