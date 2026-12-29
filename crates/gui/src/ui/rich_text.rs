//! Message text, drawn with WhatsApp inline markup, clickable links, and emoji runs.

use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, FontStyle, FontWeight, HighlightStyle, IntoElement, SharedString, StrikethroughStyle,
    StyledText, UnderlineStyle,
};
use gpui_component::ActiveTheme as _;

use crate::theme::ActiveProductTheme as _;

use oxidezap_core::{BusinessContent, Emphasis, LinkSpan, find_links_in, parse_rich_text};

use super::rich_text_selection::{MessageSelection, MessageTextSegment, SelectableRichText};

/// Parsed business message header/footer and button element ids.
#[derive(Clone)]
pub struct BusinessText {
    header: BubbleText,
    footer: BubbleText,
    header_key: MessageSelection,
    footer_key: MessageSelection,
    header_id: SharedString,
    footer_id: SharedString,
    button_ids: Arc<[SharedString]>,
}

impl BusinessText {
    pub fn new(id: &str, content: &BusinessContent) -> Self {
        Self {
            header: BubbleText::of(&content.header),
            footer: BubbleText::of(&content.footer),
            header_key: MessageSelection {
                message_id: Arc::from(id),
                segment: MessageTextSegment::Header,
            },
            footer_key: MessageSelection {
                message_id: Arc::from(id),
                segment: MessageTextSegment::Footer,
            },
            header_id: format!("business-header-{id}").into(),
            footer_id: format!("business-footer-{id}").into(),
            button_ids: content
                .buttons
                .iter()
                .enumerate()
                .map(|(ix, _)| format!("business-button-{id}-{ix}").into())
                .collect(),
        }
    }

    pub fn header(&self) -> &BubbleText {
        &self.header
    }

    pub fn footer(&self) -> &BubbleText {
        &self.footer
    }

    pub fn header_key(&self) -> &MessageSelection {
        &self.header_key
    }

    pub fn footer_key(&self) -> &MessageSelection {
        &self.footer_key
    }

    pub fn header_id(&self) -> &SharedString {
        &self.header_id
    }

    pub fn footer_id(&self) -> &SharedString {
        &self.footer_id
    }

    pub fn button_ids(&self) -> &[SharedString] {
        &self.button_ids
    }

    pub fn link_targets(&self) -> impl Iterator<Item = &SharedString> {
        self.header
            .link_targets()
            .iter()
            .chain(self.footer.link_targets().iter())
    }
}

/// One message's text, parsed once.
#[derive(Clone, Default)]
pub struct BubbleText {
    text: SharedString,
    runs: Arc<[(Range<usize>, Emphasis)]>,
    links: Arc<[LinkSpan]>,
    link_targets: Arc<[SharedString]>,
    emoji: Arc<[Range<usize>]>,
    business: Option<Arc<BusinessText>>,
}

impl BubbleText {
    /// Parse `source` once, for the timeline that will draw it many times.
    pub fn of(source: &str) -> Self {
        Self::from_rich(parse_rich_text(source))
    }

    pub fn captions<'a>(sources: impl Iterator<Item = &'a str>) -> Self {
        let mut rich = oxidezap_core::RichText::default();
        for source in sources.map(str::trim).filter(|s| !s.is_empty()) {
            if !rich.text.is_empty() {
                rich.text.push('\n');
            }
            let offset = rich.text.len();
            let part = parse_rich_text(source);
            rich.text.push_str(&part.text);
            rich.spans.extend(part.spans.into_iter().map(|mut span| {
                span.range = span.range.start + offset..span.range.end + offset;
                span
            }));
        }
        Self::from_rich(rich)
    }

    fn from_rich(rich: oxidezap_core::RichText) -> Self {
        let links: Arc<[LinkSpan]> = find_links_in(&rich).into();
        let emoji = crate::emoji::ranges(&rich.text).into();
        let link_targets: Arc<[SharedString]> = links
            .iter()
            .map(|link| SharedString::from(link.target.as_str()))
            .collect();
        if rich.is_plain() {
            return Self {
                text: rich.text.into(),
                runs: Arc::from([]),
                links,
                link_targets,
                emoji,
                business: None,
            };
        }
        let runs = rich.runs();
        Self {
            text: rich.text.into(),
            runs: runs.into(),
            links,
            link_targets,
            emoji,
            business: None,
        }
    }

    /// Parse every displayed text field once, when a timeline is rebuilt.
    pub fn of_message(message: &oxidezap_core::ChatMessage) -> Self {
        if message.revoked {
            return Self::of(crate::tr!(MessageDeleted));
        }
        let mut parsed = Self::of(&message.content);
        parsed.business = message
            .business
            .as_ref()
            .map(|business| Arc::new(BusinessText::new(&message.id, business)));
        if let Some(business) = &parsed.business {
            parsed.link_targets = parsed
                .link_targets
                .iter()
                .chain(business.link_targets())
                .cloned()
                .collect();
        }
        parsed
    }

    pub fn business(&self) -> Option<&BusinessText> {
        self.business.as_deref()
    }

    /// Whether there is anything to draw.
    pub fn is_empty(&self) -> bool {
        self.text.is_empty()
    }

    /// The parsed text shown in the bubble, with formatting markers removed.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// What each link opens, in link order.
    pub fn link_targets(&self) -> &Arc<[SharedString]> {
        &self.link_targets
    }
}

/// Link contrast context for rendered message text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum RichTextTone {
    #[default]
    Standard,
    IncomingBubble,
    OutgoingBubble,
}

impl RichTextTone {
    pub fn from_me(is_from_me: bool) -> Self {
        if is_from_me {
            Self::OutgoingBubble
        } else {
            Self::IncomingBubble
        }
    }

    fn link_color(self, cx: &App) -> gpui::Hsla {
        match self {
            Self::Standard => cx.theme().link,
            Self::IncomingBubble => cx.product().message_received_link(),
            Self::OutgoingBubble => cx.product().message_sent_link(),
        }
    }
}

/// Message text with its markup applied.
#[allow(dead_code)]
pub fn render_rich_text(
    parsed: &BubbleText,
    selection_key: Arc<str>,
    document_order: u64,
    cx: &App,
) -> impl IntoElement + use<> {
    render_message_segment(parsed, selection_key.into(), document_order, cx)
}

pub fn render_message_segment(
    parsed: &BubbleText,
    selection_key: MessageSelection,
    document_order: u64,
    cx: &App,
) -> impl IntoElement + use<> {
    render_message_segment_with_tone(
        parsed,
        selection_key,
        document_order,
        RichTextTone::Standard,
        cx,
    )
}

pub fn render_message_segment_with_tone(
    parsed: &BubbleText,
    selection_key: MessageSelection,
    document_order: u64,
    tone: RichTextTone,
    cx: &App,
) -> impl IntoElement + use<> {
    if !parsed.links.is_empty() || !parsed.emoji.is_empty() {
        return render_with_links(parsed, selection_key, document_order, tone, cx)
            .into_any_element();
    }
    if parsed.runs.is_empty() {
        return SelectableRichText::new(
            "message-text",
            parsed.text.clone(),
            StyledText::new(parsed.text.clone()),
            Vec::new(),
            Arc::default(),
            Arc::default(),
            selection_key,
            document_order,
        )
        .into_any_element();
    }

    let runs = &parsed.runs;
    let text: SharedString = parsed.text.clone();
    let mono = cx.theme().mono_font_family.clone();
    let metrics = cx.product().metrics;
    let code: Vec<_> = runs
        .iter()
        .filter(|(_, emphasis)| emphasis.code)
        .map(|(range, _)| (range.clone(), mono.clone()))
        .collect();
    let highlights: Vec<_> = runs
        .iter()
        .map(|(range, emphasis)| (range.clone(), style_for(*emphasis, metrics)))
        .collect();

    SelectableRichText::new(
        "message-text",
        text.clone(),
        StyledText::new(text)
            .with_highlights(highlights)
            .with_font_family_overrides(code),
        Vec::new(),
        Arc::default(),
        Arc::default(),
        selection_key,
        document_order,
    )
    .into_any_element()
}

fn style_for(emphasis: Emphasis, metrics: crate::theme::Metrics) -> HighlightStyle {
    HighlightStyle {
        font_weight: emphasis.bold.then_some(FontWeight::BOLD),
        font_style: emphasis.italic.then_some(FontStyle::Italic),
        strikethrough: emphasis.strikethrough.then(|| StrikethroughStyle {
            thickness: metrics.hairline(),
            color: None,
        }),
        ..Default::default()
    }
}

fn render_with_links(
    parsed: &BubbleText,
    selection_key: MessageSelection,
    document_order: u64,
    tone: RichTextTone,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let ink = tone.link_color(cx);
    let mono = cx.theme().mono_font_family.clone();
    let text: SharedString = parsed.text.clone();
    let mut edges = Vec::with_capacity(parsed.runs.len() * 2 + parsed.links.len() * 2 + 2);
    edges.push(0);
    edges.push(text.len());
    for (range, _) in parsed.runs.iter() {
        edges.push(range.start);
        edges.push(range.end);
    }
    for link in parsed.links.iter() {
        edges.push(link.range.start);
        edges.push(link.range.end);
    }
    for range in parsed.emoji.iter() {
        edges.push(range.start);
        edges.push(range.end);
    }
    edges.sort_unstable();
    edges.dedup();
    let mut highlights: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    let mut code: Vec<(Range<usize>, SharedString)> = Vec::new();
    let mut run_ix = 0;
    let mut link_ix = 0;
    let mut emoji_ix = 0;
    for cell in edges.windows(2) {
        let (start, end) = (cell[0], cell[1]);
        if start == end {
            continue;
        }
        while run_ix < parsed.runs.len() && parsed.runs[run_ix].0.end <= start {
            run_ix += 1;
        }
        while link_ix < parsed.links.len() && parsed.links[link_ix].range.end <= start {
            link_ix += 1;
        }
        let emphasis = match parsed.runs.get(run_ix) {
            Some((range, emphasis)) if range.start < end && range.end > start => *emphasis,
            _ => Emphasis::default(),
        };
        let linked = parsed
            .links
            .get(link_ix)
            .is_some_and(|link| link.range.start <= start && start < link.range.end);
        while emoji_ix < parsed.emoji.len() && parsed.emoji[emoji_ix].end <= start {
            emoji_ix += 1;
        }
        let is_emoji = parsed
            .emoji
            .get(emoji_ix)
            .is_some_and(|range| range.start <= start && start < range.end);
        // Hide the glyph only while its artwork is expected to draw: a
        // cluster already known to have no extractable artwork keeps
        // its Unicode text instead of leaving a blank gap.
        let has_emoji_artwork = crate::platform::fonts::emoji_bytes().is_some()
            && parsed
                .emoji
                .get(emoji_ix)
                .is_none_or(|range| !crate::emoji::artwork_missing(&text[range.clone()], cx));
        if emphasis.is_plain() && !linked && !is_emoji {
            continue;
        }
        if is_emoji && has_emoji_artwork {
            let mut style = if linked {
                link_style(emphasis, metrics, ink)
            } else {
                style_for(emphasis, metrics)
            };
            style.color = Some(gpui::transparent_black());
            highlights.push((start..end, style));
            code.push((start..end, crate::emoji::FAMILY.into()));
        } else {
            if linked {
                highlights.push((start..end, link_style(emphasis, metrics, ink)));
            } else {
                highlights.push((start..end, style_for(emphasis, metrics)));
            }
            if is_emoji {
                code.push((start..end, crate::emoji::FAMILY.into()));
            } else if emphasis.code {
                code.push((start..end, mono.clone()));
            }
        }
    }
    let styled = StyledText::new(text.clone())
        .with_highlights(highlights)
        .with_font_family_overrides(code);
    let ranges: Vec<Range<usize>> = parsed.links.iter().map(|link| link.range.clone()).collect();
    let targets = parsed.link_targets.clone();
    SelectableRichText::new(
        "message-text",
        text,
        styled,
        ranges,
        targets,
        parsed.emoji.clone(),
        selection_key,
        document_order,
    )
}

fn link_style(
    emphasis: Emphasis,
    metrics: crate::theme::Metrics,
    ink: gpui::Hsla,
) -> HighlightStyle {
    HighlightStyle {
        color: Some(ink),
        underline: Some(UnderlineStyle {
            thickness: metrics.hairline(),
            color: None,
            wavy: false,
        }),
        ..style_for(emphasis, metrics)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use gpui::TestAppContext;

    #[gpui::test]
    fn rich_text_tone_resolves_bubble_scoped_link_colors(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);

            assert_eq!(RichTextTone::default(), RichTextTone::Standard);
            assert_eq!(RichTextTone::from_me(true), RichTextTone::OutgoingBubble);
            assert_eq!(RichTextTone::from_me(false), RichTextTone::IncomingBubble);

            assert_eq!(RichTextTone::Standard.link_color(cx), cx.theme().link);
            assert_eq!(
                RichTextTone::IncomingBubble.link_color(cx),
                cx.product().message_received_link()
            );
            assert_eq!(
                RichTextTone::OutgoingBubble.link_color(cx),
                cx.product().message_sent_link()
            );

            let parsed = BubbleText::of("Visit https://example.com today");
            let key: MessageSelection = Arc::<str>::from("msg-1").into();
            let _ = render_message_segment(&parsed, key.clone(), 0, cx);
            let _ = render_message_segment_with_tone(
                &parsed,
                key.clone(),
                1,
                RichTextTone::IncomingBubble,
                cx,
            );
            let _ =
                render_message_segment_with_tone(&parsed, key, 2, RichTextTone::OutgoingBubble, cx);
        });
    }
}
