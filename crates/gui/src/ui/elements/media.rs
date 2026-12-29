//! Universal media, rich text, and status tick content nodes.

use gpui::{
    AnyElement, App, ElementId, IntoElement, ParentElement, Pixels, RenderOnce, Styled as _,
    Window, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use oxidezap_core::MessageStatus;

use crate::theme::Metrics;

use crate::ui::layers::{LayerNode, LayerTier};
use crate::ui::modifiers::{RadiusRole, SurfaceRole};
use crate::ui::motion::media_reveal;
use crate::ui::rich_text::{BubbleText, RichTextTone, render_message_segment_with_tone};
use crate::ui::rich_text_selection::MessageSelection;
use crate::ui::status_ticks::{bubble_status_ticks, status_ticks};

/// Selectable formatted message text content node.
#[derive(IntoElement)]
pub struct RichTextNode {
    parsed: BubbleText,
    selection_key: MessageSelection,
    document_order: u64,
    tone: RichTextTone,
}

impl LayerNode for RichTextNode {
    const TIER: LayerTier = LayerTier::Content;
}

impl RichTextNode {
    pub fn new(
        parsed: BubbleText,
        selection_key: impl Into<MessageSelection>,
        document_order: u64,
    ) -> Self {
        Self {
            parsed,
            selection_key: selection_key.into(),
            document_order,
            tone: RichTextTone::Standard,
        }
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn tone(mut self, tone: RichTextTone) -> Self {
        self.tone = tone;
        self
    }

    #[allow(
        clippy::wrong_self_convention,
        reason = "builder setter for bubble link contrast"
    )]
    pub fn from_me(mut self, is_from_me: bool) -> Self {
        self.tone = RichTextTone::from_me(is_from_me);
        self
    }
}

impl RenderOnce for RichTextNode {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        render_message_segment_with_tone(
            &self.parsed,
            self.selection_key,
            self.document_order,
            self.tone,
            cx,
        )
    }
}

/// Delivery indicator content node for outgoing messages.
#[derive(IntoElement)]
pub struct StatusTicks {
    status: MessageStatus,
    size: Pixels,
    on_accent: bool,
}

impl LayerNode for StatusTicks {
    const TIER: LayerTier = LayerTier::Content;
}

impl StatusTicks {
    pub fn new(status: MessageStatus, size: Pixels) -> Self {
        Self {
            status,
            size,
            on_accent: false,
        }
    }

    pub fn on_accent(mut self, on_accent: bool) -> Self {
        self.on_accent = on_accent;
        self
    }
}

impl RenderOnce for StatusTicks {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.on_accent {
            bubble_status_ticks(self.status, self.size, cx).into_any_element()
        } else {
            status_ticks(self.status, self.size, cx).into_any_element()
        }
    }
}

/// Recursive media container (`ParentElement + RenderOnce`) supporting optional
/// once-per-image `media_reveal` and overlay playback controls/scrims.
#[derive(IntoElement)]
pub struct MediaFrame {
    id: ElementId,
    metrics: Metrics,
    already_settled: bool,
    width: Option<Pixels>,
    height: Option<Pixels>,
    radius: RadiusRole,
    surface: SurfaceRole,
    bordered: bool,
    children: Vec<AnyElement>,
}

impl LayerNode for MediaFrame {
    const TIER: LayerTier = LayerTier::Content;
}

impl MediaFrame {
    pub fn new(id: impl Into<ElementId>, metrics: Metrics) -> Self {
        Self {
            id: id.into(),
            metrics,
            already_settled: true,
            width: None,
            height: None,
            radius: RadiusRole::Md,
            surface: SurfaceRole::Secondary,
            bordered: false,
            children: Vec::new(),
        }
    }

    pub fn already_settled(mut self, settled: bool) -> Self {
        self.already_settled = settled;
        self
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = Some(width.max(Pixels::ZERO));
        self
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = Some(height.max(Pixels::ZERO));
        self
    }

    pub fn radius(mut self, radius: RadiusRole) -> Self {
        self.radius = radius;
        self
    }

    pub fn surface(mut self, surface: SurfaceRole) -> Self {
        self.surface = surface;
        self
    }

    #[allow(dead_code, reason = "universal builder API")]
    pub fn bordered(mut self, bordered: bool) -> Self {
        self.bordered = bordered;
        self
    }
}

impl ParentElement for MediaFrame {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for MediaFrame {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = cx.theme();
        let frame = div()
            .relative()
            .overflow_hidden()
            .when_some(self.width, |el, w| el.w(w))
            .when_some(self.height, |el, h| el.h(h))
            .map(|el| match self.radius {
                RadiusRole::Full => el.rounded_full(),
                role => el.rounded(role.resolve(&self.metrics)),
            })
            .bg(self.surface.bg(cx))
            .when(self.bordered, |el| el.border_1().border_color(theme.border))
            .children(self.children);

        media_reveal(self.id, self.already_settled, frame)
    }
}
