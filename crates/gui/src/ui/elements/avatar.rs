//! Universal avatar node with segmented status ring and corner badges.

use gpui::{
    AnyElement, App, Bounds, Hsla, ImageSource, IntoElement, ParentElement, PathBuilder, Pixels,
    RenderOnce, SharedString, Styled as _, Window, canvas, div, img, linear_color_stop,
    linear_gradient, point,
};
use gpui_component::{ActiveTheme as _, Icon, IconName};

use crate::theme::{ActiveProductTheme as _, Metrics};

use crate::ui::layers::{LayerNode, LayerTier};
use crate::ui::motion::media_reveal;
use crate::ui::parts;

/// Where a contact is, as far as [`AvatarNode`] renders it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AvatarPresence {
    Online,
    /// Drawn as a hollow marker rather than colour alone.
    Away,
}

pub type Presence = AvatarPresence;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AvatarBadge {
    Presence(AvatarPresence),
    Group,
}

/// Maximum status updates encoded in the border-based ring intensity ramp.
#[allow(dead_code, reason = "universal builder API")]
pub const STATUS_RING_FULL_AT: usize = 8;

/// Computes the inner avatar diameter inside a status ring of footprint `size`,
/// clamped to at least `metrics.hairline()`.
pub fn avatar_inner_size(
    size: Pixels,
    thickness: Pixels,
    gap: Pixels,
    metrics: &Metrics,
) -> Pixels {
    (size - (thickness + gap) * 2.0).max(metrics.hairline())
}

/// Universal profile avatar node (`ParentElement + RenderOnce`):
/// optional border-based `StatusRing` -> profile surface (gradient initial or
/// photo with once-per-image `media_reveal`) -> optional corner `Presence`/`Group`
/// badge -> optional nested overlay children.
#[derive(IntoElement)]
pub struct AvatarNode {
    identity: SharedString,
    initial: char,
    size: Pixels,
    badge: Option<AvatarBadge>,
    ground: Option<Hsla>,
    image: Option<ImageSource>,
    reveal_key: Option<SharedString>,
    already_revealed: bool,
    status_ring: Option<(usize, usize)>,
    children: Vec<AnyElement>,
}

impl LayerNode for AvatarNode {
    const TIER: LayerTier = LayerTier::Content;
}

impl AvatarNode {
    pub fn new(identity: impl Into<SharedString>, name: &str, size: Pixels) -> Self {
        Self {
            identity: identity.into(),
            initial: name
                .chars()
                .find(|c| !c.is_whitespace())
                .unwrap_or('?')
                .to_uppercase()
                .next()
                .unwrap_or('?'),
            size,
            badge: None,
            ground: None,
            image: None,
            reveal_key: None,
            already_revealed: true,
            status_ring: None,
            children: Vec::new(),
        }
    }

    pub fn presence(mut self, presence: Option<AvatarPresence>) -> Self {
        if let Some(presence) = presence {
            self.badge = Some(AvatarBadge::Presence(presence));
        }
        self
    }

    pub fn group(mut self, is_group: bool) -> Self {
        if is_group {
            self.badge = Some(AvatarBadge::Group);
        }
        self
    }

    pub fn on(mut self, ground: Hsla) -> Self {
        self.ground = Some(ground);
        self
    }

    pub fn image(mut self, image: Option<ImageSource>) -> Self {
        self.image = image;
        self
    }

    pub fn reveal_key(mut self, key: impl Into<SharedString>, already_revealed: bool) -> Self {
        self.reveal_key = Some(key.into());
        self.already_revealed = already_revealed;
        self
    }

    /// Wraps the avatar in a border-based status ring for `count` updates (`unseen` unwatched).
    pub fn status_ring(mut self, count: usize, unseen: usize) -> Self {
        self.status_ring = Some((count, unseen));
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn ring_counts(&self) -> Option<(usize, usize)> {
        self.status_ring
    }
}

impl ParentElement for AvatarNode {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for AvatarNode {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let product = cx.product();
        let metrics = product.metrics;
        let theme = cx.theme();
        let hue = product.palette.speaker(&self.identity);
        let ground = self.ground.unwrap_or(theme.sidebar);

        let top = product.hsla(hue.mix(product.palette.secondary, 0.82));
        let bottom = product.hsla(product.palette.secondary);

        let thickness = metrics.ring_thickness();
        let gap = metrics.ring_gap();
        let inner_size = if self.status_ring.is_some() {
            avatar_inner_size(self.size, thickness, gap, &metrics)
        } else {
            self.size
        };

        let badge_size = (self.size * 0.28).max(metrics.badge_min());

        let fallback = div()
            .size(inner_size)
            .rounded_full()
            .border_1()
            .border_color(theme.border)
            .bg(linear_gradient(
                160.0,
                linear_color_stop(top, 0.0),
                linear_color_stop(bottom, 1.0),
            ))
            .flex()
            .items_center()
            .justify_center()
            .text_size(inner_size * 0.38)
            .font_weight(gpui::FontWeight::SEMIBOLD)
            .text_color(product.hsla(hue))
            .child(self.initial.to_string());

        let surface = match self.image {
            Some(source) => {
                // Do not draw the fallback initial letter behind a real image:
                // transparent PNG avatars (such as Meta AI) let the letter
                // bleed straight through.
                let backdrop = div()
                    .size(inner_size)
                    .rounded_full()
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.background);
                let photo = img(source)
                    .absolute()
                    .inset_0()
                    .size(inner_size)
                    .rounded_full();
                let revealed = if let Some(key) = self.reveal_key {
                    media_reveal(
                        SharedString::from(format!("av-reveal-{key}")),
                        self.already_revealed,
                        photo,
                    )
                } else {
                    photo.into_any_element()
                };
                div()
                    .relative()
                    .size(inner_size)
                    .child(backdrop)
                    .child(revealed)
            }
            None => fallback,
        };

        let framed = match self.status_ring {
            Some((count, unseen)) => {
                let lit = theme.primary;
                let spent = parts::faint(cx);
                let ring_layer = render_segmented_status_ring(count, unseen, thickness, lit, spent);
                div()
                    .relative()
                    .flex_shrink_0()
                    .size(self.size)
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(ring_layer)
                    .child(surface)
            }
            None => div()
                .relative()
                .flex_shrink_0()
                .size(self.size)
                .child(surface),
        };

        framed
            .children(
                self.badge
                    .map(|badge| render_avatar_badge(badge, badge_size, ground, cx)),
            )
            .children(self.children)
    }
}

/// Paints WhatsApp-style circular arc segments around an avatar: a single
/// continuous ring for 1 update, separated arcs for 2–20 updates, and crisp
/// fine dashes for high counts.
fn render_segmented_status_ring(
    count: usize,
    unseen: usize,
    thickness: Pixels,
    lit: Hsla,
    spent: Hsla,
) -> AnyElement {
    use std::f32::consts::{PI, TAU};

    IntoElement::into_any_element(
        canvas(
            |_bounds, _window, _cx| {},
            move |bounds: Bounds<Pixels>, (), window: &mut Window, _cx: &mut App| {
                let stroke = f32::from(thickness).max(2.0);
                let cx_pt = f32::from(bounds.origin.x) + f32::from(bounds.size.width) * 0.5;
                let cy_pt = f32::from(bounds.origin.y) + f32::from(bounds.size.height) * 0.5;
                let radius = (f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                    * 0.5
                    - stroke * 0.5)
                    .max(2.0);
                let segments = count.clamp(1, 20);
                let unseen_segs = unseen.min(segments);
                let gap_rad = if segments == 1 {
                    0.0
                } else if segments <= 4 {
                    0.18
                } else if segments <= 8 {
                    0.14
                } else {
                    0.11
                };
                let seg_span = (TAU / segments as f32 - gap_rad).max(0.05);
                let step = TAU / segments as f32;
                // Start just right of 12 o'clock, matching WhatsApp Desktop.
                let start_base = -PI * 0.5 + gap_rad * 0.5;

                for i in 0..segments {
                    let a0 = start_base + i as f32 * step;
                    let a1 = a0 + seg_span;
                    let steps = ((seg_span * radius / 2.2).ceil() as usize).clamp(4, 36);
                    let mut builder = PathBuilder::stroke(Pixels::from(stroke));
                    for s in 0..=steps {
                        let t = s as f32 / steps as f32;
                        let angle = a0 + (a1 - a0) * t;
                        let pt = point(
                            Pixels::from(cx_pt + radius * angle.cos()),
                            Pixels::from(cy_pt + radius * angle.sin()),
                        );
                        if s == 0 {
                            builder.move_to(pt);
                        } else {
                            builder.line_to(pt);
                        }
                    }
                    let color = if i < unseen_segs { lit } else { spent };
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, color);
                    }
                }
            },
        )
        .absolute()
        .inset_0()
        .size_full(),
    )
}

fn render_avatar_badge(badge: AvatarBadge, size: Pixels, ground: Hsla, cx: &App) -> AnyElement {
    let ringed = div()
        .absolute()
        .bottom_0()
        .right_0()
        .size(size)
        .rounded_full()
        .border_2()
        .border_color(ground)
        .flex()
        .items_center()
        .justify_center();

    match badge {
        AvatarBadge::Presence(AvatarPresence::Online) => {
            ringed.bg(parts::online(cx)).into_any_element()
        }
        AvatarBadge::Presence(AvatarPresence::Away) => ringed
            .bg(cx.theme().secondary)
            .border_color(ground)
            .child(
                div()
                    .size(size * 0.4)
                    .rounded_full()
                    .bg(cx.theme().muted_foreground),
            )
            .into_any_element(),
        AvatarBadge::Group => ringed
            .bg(cx.theme().secondary)
            .child(
                Icon::new(IconName::User)
                    .size(size * 0.6)
                    .text_color(cx.theme().muted_foreground),
            )
            .into_any_element(),
    }
}
