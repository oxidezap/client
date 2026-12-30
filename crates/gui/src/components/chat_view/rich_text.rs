//! WhatsApp rich-text renderer backed by [`gpui::StyledText`].
//!
//! Supports `*bold*`, `_italic_`, `~strikethrough~`, `` `inline code` ``,
//! ```` ```fenced blocks``` ````, `> blockquotes`, clickable-styled URLs,
//! normalized `@mentions` (collapsing `@@name` → `@name`), and large crisp
//! emoji-only messages. Using `StyledText` lets GPUI wrap lines natively all
//! the way to the trailing inner edge of the message bubble.

use std::cell::RefCell;
use std::ops::Range;
use std::sync::Arc;

use gpui::{
    App, FontWeight, HighlightStyle, Hsla, InteractiveText, IntoElement, ParentElement as _,
    SharedString, StrikethroughStyle, Styled as _, StyledText, UnderlineStyle, div,
    prelude::FluentBuilder as _,
};
use indexmap::IndexMap;
use oxidezap_core::{find_message_links, parse_rich_text};

use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};

const MAX_RICH_TEXT_CACHE_ENTRIES: usize = 512;

/// Collapse WhatsApp's occasional double-`@` prefix (`@@ayroque10` → `@ayroque10`).
pub fn normalize_mentions(text: &str) -> String {
    if !text.contains("@@") {
        return text.to_string();
    }
    let mut out = String::with_capacity(text.len());
    let mut prev_at = false;
    for ch in text.chars() {
        if ch == '@' {
            if !prev_at {
                out.push('@');
            }
            prev_at = true;
        } else {
            out.push(ch);
            prev_at = false;
        }
    }
    out
}

/// Find `@mention` byte ranges inside `text` (must not be preceded by an alphanumeric char).
pub fn find_mention_ranges(text: &str) -> Vec<Range<usize>> {
    let mut ranges = Vec::new();
    let bytes = text.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'@' {
            let valid_start = i == 0
                || !text[..i]
                    .chars()
                    .next_back()
                    .is_some_and(char::is_alphanumeric);
            if valid_start {
                let start = i;
                let mut end = i + 1;
                while end < bytes.len() {
                    let ch = text[end..].chars().next().unwrap_or(' ');
                    if ch.is_whitespace()
                        || matches!(ch, ',' | ';' | ':' | '!' | '?' | ')' | ']' | '}' | '"')
                    {
                        break;
                    }
                    end += ch.len_utf8();
                }
                if end > start + 1 {
                    ranges.push(start..end);
                    i = end;
                    continue;
                }
            }
        }
        let step = text[i..].chars().next().map_or(1, char::len_utf8);
        i += step;
    }
    ranges
}

#[derive(Clone, Copy, Default)]
struct StyleBits {
    bold: bool,
    italic: bool,
    strike: bool,
    code: bool,
    link: bool,
    mention: bool,
    emoji: bool,
}

impl StyleBits {
    fn is_plain(self) -> bool {
        !self.bold
            && !self.italic
            && !self.strike
            && !self.code
            && !self.link
            && !self.mention
            && !self.emoji
    }

    fn bits(self) -> [bool; 7] {
        [
            self.bold,
            self.italic,
            self.strike,
            self.code,
            self.link,
            self.mention,
            self.emoji,
        ]
    }

    fn from_bits([bold, italic, strike, code, link, mention, emoji]: [bool; 7]) -> Self {
        Self {
            bold,
            italic,
            strike,
            code,
            link,
            mention,
            emoji,
        }
    }

    fn to_highlight(
        self,
        link_color: Hsla,
        mention_color: Hsla,
        code_bg: Hsla,
        strike_color: Hsla,
    ) -> HighlightStyle {
        let mut style = HighlightStyle::default();
        if self.bold || self.mention {
            style.font_weight = Some(FontWeight::SEMIBOLD);
        }
        if self.italic {
            style.font_style = Some(gpui::FontStyle::Italic);
        }
        if self.strike {
            style.strikethrough = Some(StrikethroughStyle {
                thickness: gpui::Pixels::from(1.0),
                color: Some(strike_color),
            });
        }
        if self.code {
            style.background_color = Some(code_bg);
        }
        if self.link {
            style.color = Some(link_color);
            style.underline = Some(UnderlineStyle {
                thickness: gpui::Pixels::from(1.0),
                color: Some(link_color.opacity(0.6)),
                wavy: false,
            });
        } else if self.mention {
            style.color = Some(mention_color);
        }
        style
    }
}

/// Merge overlapping emphasis, link, and mention ranges into sorted, disjoint
/// UTF-8-safe `(range, StyleBits)` tuples using an O(N log N) sweep line.
fn merge_style_spans(
    text_len: usize,
    raw: Vec<(Range<usize>, StyleBits)>,
) -> Vec<(Range<usize>, StyleBits)> {
    if raw.is_empty() || text_len == 0 {
        return Vec::new();
    }
    let mut events: Vec<(usize, bool, StyleBits)> = Vec::with_capacity(raw.len() * 2);
    for (r, bits) in raw {
        let s = r.start.min(text_len);
        let e = r.end.min(text_len);
        if s < e {
            events.push((s, false, bits));
            events.push((e, true, bits));
        }
    }
    if events.is_empty() {
        return Vec::new();
    }
    // Closings before openings at the same offset.
    events.sort_unstable_by_key(|(at, closing, _)| (*at, std::cmp::Reverse(*closing)));

    let mut depth = [0usize; 7];
    let mut out: Vec<(Range<usize>, StyleBits)> = Vec::new();
    let mut i = 0;
    while i < events.len() {
        let from = events[i].0;
        while i < events.len() && events[i].0 == from {
            let (_, closing, style) = events[i];
            for (count, on) in depth.iter_mut().zip(style.bits()) {
                if on {
                    *count = if closing { *count - 1 } else { *count + 1 };
                }
            }
            i += 1;
        }
        let Some(&(to, _, _)) = events.get(i) else {
            break;
        };
        if from >= to {
            continue;
        }
        let combined = StyleBits::from_bits(depth.map(|c| c > 0));
        if combined.is_plain() {
            continue;
        }
        match out.last_mut() {
            Some((last_range, last_bits))
                if last_range.end == from
                    && last_bits.bold == combined.bold
                    && last_bits.italic == combined.italic
                    && last_bits.strike == combined.strike
                    && last_bits.code == combined.code
                    && last_bits.link == combined.link
                    && last_bits.mention == combined.mention
                    && !combined.emoji
                    && !last_bits.emoji =>
            {
                last_range.end = to;
            }
            _ => out.push((from..to, combined)),
        }
    }
    out
}

#[cfg(test)]
fn merge_highlights(
    text_len: usize,
    raw: Vec<(Range<usize>, StyleBits)>,
    link_color: Hsla,
    mention_color: Hsla,
    code_bg: Hsla,
    strike_color: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    merge_style_spans(text_len, raw)
        .into_iter()
        .map(|(r, bits)| {
            (
                r,
                bits.to_highlight(link_color, mention_color, code_bg, strike_color),
            )
        })
        .collect()
}

struct CachedParagraph {
    emoji: Arc<[Range<usize>]>,
    text: SharedString,
    spans: Vec<(Range<usize>, StyleBits)>,
    link_ranges: Vec<Range<usize>>,
    link_urls: Vec<String>,
    link_hash: u64,
}

enum CachedBlock {
    Code(CachedParagraph),
    Quote(CachedParagraph),
    Paragraph(CachedParagraph),
}

struct CachedRichDoc {
    emoji_only: Option<Vec<SharedString>>,
    blocks: Vec<CachedBlock>,
}

thread_local! {
    static RICH_TEXT_CACHE: RefCell<IndexMap<(u64, usize), Arc<CachedRichDoc>>> =
        RefCell::new(IndexMap::new());
}

fn hash_str_fnv1a(s: &str) -> u64 {
    let mut hash: u64 = 1469598103934665603;
    for b in s.as_bytes() {
        hash ^= *b as u64;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

fn parse_cached_paragraph(raw: &str) -> CachedParagraph {
    let parsed = parse_rich_text(raw);
    let text = parsed.text.clone();
    let mut spans: Vec<(Range<usize>, StyleBits)> = Vec::new();
    let mut link_ranges: Vec<Range<usize>> = Vec::new();
    let mut link_urls: Vec<String> = Vec::new();

    for (range, emp) in parsed.runs() {
        spans.push((
            range,
            StyleBits {
                bold: emp.bold,
                italic: emp.italic,
                strike: emp.strikethrough,
                code: emp.code,
                link: false,
                mention: false,
                emoji: false,
            },
        ));
    }
    for link in find_message_links(&text) {
        link_ranges.push(link.range.clone());
        link_urls.push(link.target);
        spans.push((
            link.range,
            StyleBits {
                link: true,
                ..StyleBits::default()
            },
        ));
    }
    for m_range in find_mention_ranges(&text) {
        spans.push((
            m_range,
            StyleBits {
                mention: true,
                ..StyleBits::default()
            },
        ));
    }

    make_paragraph(text, spans, link_ranges, link_urls)
}

fn make_paragraph(
    text: String,
    mut spans: Vec<(Range<usize>, StyleBits)>,
    link_ranges: Vec<Range<usize>>,
    link_urls: Vec<String>,
) -> CachedParagraph {
    let emoji = crate::emoji::ranges(&text);
    spans.extend(emoji.iter().cloned().map(|range| {
        (
            range,
            StyleBits {
                emoji: true,
                ..Default::default()
            },
        )
    }));
    let merged = merge_style_spans(text.len(), spans);
    let link_hash = if link_ranges.is_empty() {
        0
    } else {
        hash_str_fnv1a(&text)
    };
    CachedParagraph {
        emoji: emoji.into(),
        text: SharedString::from(text),
        spans: merged,
        link_ranges,
        link_urls,
        link_hash,
    }
}

fn get_or_parse_doc(raw: &str) -> Arc<CachedRichDoc> {
    let key = (hash_str_fnv1a(raw), raw.len());
    if let Some(hit) = RICH_TEXT_CACHE.with(|cell| {
        let mut map = cell.borrow_mut();
        if let Some(doc) = map.shift_remove(&key) {
            map.insert(key, doc.clone());
            Some(doc)
        } else {
            None
        }
    }) {
        return hit;
    }

    let normalized = normalize_mentions(raw);
    let doc = if let Some(clusters) = crate::emoji::emoji_only_clusters(&normalized) {
        Arc::new(CachedRichDoc {
            emoji_only: Some(clusters.into_iter().collect()),
            blocks: Vec::new(),
        })
    } else {
        let blocks = split_blocks(&normalized)
            .into_iter()
            .map(|b| match b {
                TextBlock::Code(code) => {
                    CachedBlock::Code(make_paragraph(code.to_owned(), vec![], vec![], vec![]))
                }
                TextBlock::Quote(q) => CachedBlock::Quote(parse_cached_paragraph(q)),
                TextBlock::Paragraph(p) => CachedBlock::Paragraph(parse_cached_paragraph(p)),
            })
            .collect();
        Arc::new(CachedRichDoc {
            emoji_only: None,
            blocks,
        })
    };

    RICH_TEXT_CACHE.with(|cell| {
        let mut map = cell.borrow_mut();
        map.insert(key, doc.clone());
        while map.len() > MAX_RICH_TEXT_CACHE_ENTRIES {
            map.shift_remove_index(0);
        }
    });
    doc
}

enum TextBlock<'a> {
    Code(&'a str),
    Quote(&'a str),
    Paragraph(&'a str),
}

fn split_blocks(text: &str) -> Vec<TextBlock<'_>> {
    let mut blocks = Vec::new();
    let mut rest = text;

    while !rest.is_empty() {
        if let Some(fence_start) = rest.find("```") {
            if fence_start > 0 {
                push_line_blocks(&rest[..fence_start], &mut blocks);
            }
            let after_open = &rest[fence_start + 3..];
            if let Some(fence_end) = after_open.find("```") {
                let code = after_open[..fence_end].trim_matches('\n');
                blocks.push(TextBlock::Code(code));
                rest = &after_open[fence_end + 3..];
                if rest.starts_with('\n') {
                    rest = &rest[1..];
                }
            } else {
                push_line_blocks(rest, &mut blocks);
                break;
            }
        } else {
            push_line_blocks(rest, &mut blocks);
            break;
        }
    }

    blocks
}

fn push_line_blocks<'a>(chunk: &'a str, out: &mut Vec<TextBlock<'a>>) {
    let mut para_start: Option<usize> = None;
    let mut cursor = 0;

    for line in chunk.split_inclusive('\n') {
        let trimmed = line.strip_suffix('\n').unwrap_or(line);
        if let Some(quoted) = trimmed.strip_prefix("> ") {
            if let Some(start) = para_start.take() {
                let p = chunk[start..cursor].trim_end_matches('\n');
                if !p.is_empty() {
                    out.push(TextBlock::Paragraph(p));
                }
            }
            out.push(TextBlock::Quote(quoted));
        } else if para_start.is_none() {
            para_start = Some(cursor);
        }
        cursor += line.len();
    }

    if let Some(start) = para_start {
        let p = chunk[start..].trim_end_matches('\n');
        if !p.is_empty() {
            out.push(TextBlock::Paragraph(p));
        }
    }
}

// Keep the original UTF-8 offsets for wrapping, bidirectional text and link hit
// testing. The shaper positions each cluster, even on systems without color glyphs.
fn paint_emoji(
    layout: &gpui::TextLayout,
    text: &str,
    ranges: &[Range<usize>],
    window: &mut gpui::Window,
    cx: &mut App,
) {
    use gpui::{Bounds, Corners, Pixels, TextAlign, point, size};
    let bounds = layout.bounds();
    let height = layout.line_height();
    let align = window.text_style().text_align;
    let mut start = 0;
    let mut top = bounds.top();
    for line in layout.line_layouts() {
        let mut wraps = line.wrap_boundaries().iter().peekable();
        let mut origin = Pixels::ZERO;
        for (ri, run) in line.runs().iter().enumerate() {
            for (gi, glyph) in run.glyphs.iter().enumerate() {
                if wraps
                    .peek()
                    .is_some_and(|b| b.run_ix == ri && b.glyph_ix == gi)
                {
                    wraps.next();
                    origin = glyph.position.x;
                    top += height;
                }
                let Ok(index) = ranges.binary_search_by_key(&(start + glyph.index), |r| r.start)
                else {
                    continue;
                };
                let cluster = &text[ranges[index].clone()];
                if crate::emoji::artwork_missing(cluster, cx) {
                    continue;
                }
                let right = wraps.peek().map_or(line.unwrapped_layout.width, |b| {
                    line.runs()[b.run_ix].glyphs[b.glyph_ix].position.x
                });
                let extra = bounds.size.width - (right - origin);
                let left = bounds.left() + glyph.position.x - origin
                    + match align {
                        TextAlign::Center => extra * 0.5,
                        TextAlign::Right => extra,
                        TextAlign::Left => Pixels::ZERO,
                    };
                let side = line.font_size();
                let target =
                    Bounds::new(point(left, top + (height - side) * 0.5), size(side, side));
                if !window.content_mask().bounds.intersects(&target) {
                    continue;
                }
                let Some(image) = crate::emoji::image(cluster, window, cx) else {
                    window.refresh();
                    continue;
                };
                match image.use_data(false, window, cx) {
                    Some(Ok(decoded)) => {
                        let image_bounds =
                            gpui::ObjectFit::Contain.get_bounds(target, decoded.size(0));
                        let _ = window.paint_image(
                            target,
                            image_bounds,
                            Corners::default(),
                            decoded,
                            0,
                            false,
                        );
                    }
                    Some(Err(_)) if crate::emoji::mark_artwork_missing(cluster, cx) => {
                        window.refresh()
                    }
                    _ => {}
                }
            }
        }
        start += line.len() + 1;
        top += height;
    }
}

fn render_cached_paragraph(
    p: &CachedParagraph,
    fg: Hsla,
    text_size: gpui::Pixels,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let artwork = !p.emoji.is_empty() && crate::platform::fonts::emoji_bytes().is_some();
    let link_color = theme.ring;
    let mention_color = theme.primary;
    let code_bg = theme.inset;

    let styled = if p.spans.is_empty() {
        StyledText::new(p.text.clone())
    } else {
        let highlights: Vec<(Range<usize>, HighlightStyle)> = p
            .spans
            .iter()
            .map(|(r, bits)| {
                let mut style = bits.to_highlight(link_color, mention_color, code_bg, fg);
                if artwork && bits.emoji && !crate::emoji::artwork_missing(&p.text[r.clone()], cx) {
                    style.color = Some(gpui::transparent_black());
                }
                (r.clone(), style)
            })
            .collect();
        StyledText::new(p.text.clone()).with_highlights(highlights)
    };

    let styled = if artwork {
        styled.with_font_family_overrides(
            p.emoji
                .iter()
                .cloned()
                .map(|range| (range, crate::emoji::FAMILY.into())),
        )
    } else {
        styled
    };
    let layout = styled.layout().clone();
    let text_el = if p.link_ranges.is_empty() {
        styled.into_any_element()
    } else {
        let link_urls = p.link_urls.clone();
        InteractiveText::new(
            SharedString::from(format!("rich-links-{:x}", p.link_hash)),
            styled,
        )
        .on_click(p.link_ranges.clone(), move |ix, _, cx| {
            if let Some(url) = link_urls.get(ix) {
                cx.open_url(url);
            }
        })
        .into_any_element()
    };

    div()
        .w_full()
        .min_w(gpui::Pixels::ZERO)
        .overflow_hidden()
        .relative()
        .text_size(text_size)
        .line_height(if text_size == cx.product().metrics.text_secondary() {
            cx.product().metrics.line_height_secondary()
        } else {
            text_size * 1.35
        })
        .text_color(fg)
        .child(text_el)
        .when(artwork, |el| {
            let text = p.text.clone();
            let emoji = p.emoji.clone();
            el.child(
                gpui::canvas(
                    |_, _, _| (),
                    move |_, _, window, cx| paint_emoji(&layout, &text, &emoji, window, cx),
                )
                .absolute()
                .inset_0()
                .size_full(),
            )
        })
        .into_any_element()
}

/// Render a message body with full WhatsApp rich formatting, emoji-only sizing,
/// normalized `@mentions`, and native edge-to-edge line wrapping.
pub fn render_rich_message_body(raw: &str, from_me: bool, fg: Hsla, cx: &App) -> gpui::AnyElement {
    let metrics = cx.product().metrics;
    render_rich_message_body_sized(raw, from_me, fg, metrics.text_secondary(), false, cx)
}

/// Render WhatsApp rich text at an explicit font size & optional horizontal centering
/// (used for full-bleed coloured Text Status slides).
pub fn render_rich_message_body_sized(
    raw: &str,
    _from_me: bool,
    fg: Hsla,
    text_size: gpui::Pixels,
    centered: bool,
    cx: &App,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let metrics = cx.product().metrics;
    let doc = get_or_parse_doc(raw);

    if let Some(clusters) = &doc.emoji_only {
        return div()
            .flex()
            .items_center()
            .when(centered, |el| el.justify_center())
            .gap(metrics.space_xs())
            .children(
                clusters
                    .iter()
                    .map(|c| crate::emoji::Artwork::new(c.to_string(), text_size * 1.4)),
            )
            .into_any_element();
    }

    if doc.blocks.len() == 1
        && let CachedBlock::Paragraph(p) = &doc.blocks[0]
    {
        return div()
            .w_full()
            .min_w(gpui::Pixels::ZERO)
            .text_size(text_size)
            .when(centered, |el| el.text_center())
            .child(render_cached_paragraph(p, fg, text_size, cx))
            .into_any_element();
    }

    div()
        .w_full()
        .min_w(gpui::Pixels::ZERO)
        .text_size(text_size)
        .when(centered, |el| el.text_center())
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .children(doc.blocks.iter().map(|block| {
            match block {
                CachedBlock::Code(code) => div()
                    .min_w(gpui::Pixels::ZERO)
                    .px(metrics.space_sm())
                    .py(metrics.space_xs())
                    .rounded(theme.radius_sm)
                    .bg(theme.inset)
                    .border_1()
                    .border_color(theme.border_subtle)
                    .font_family(theme.mono_font_family.clone())
                    .text_size(metrics.text_small())
                    .text_color(fg)
                    .child(render_cached_paragraph(code, fg, metrics.text_small(), cx))
                    .into_any_element(),
                CachedBlock::Quote(q) => div()
                    .min_w(gpui::Pixels::ZERO)
                    .pl(metrics.space_sm())
                    .border_l_2()
                    .border_color(theme.border_hover)
                    .when(!q.text.is_empty(), |el| {
                        el.child(render_cached_paragraph(q, fg.opacity(0.85), text_size, cx))
                    })
                    .into_any_element(),
                CachedBlock::Paragraph(p) => render_cached_paragraph(p, fg, text_size, cx),
            }
        }))
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formatted_emoji_keep_cluster_boundaries_and_link_offsets() {
        let p = parse_cached_paragraph("*bold 👍* 👩🏽‍💻 https://example.org/ ❤️");
        let glyphs: Vec<_> = p.emoji.iter().map(|r| &p.text[r.clone()]).collect();
        assert_eq!(glyphs, ["👍", "👩🏽‍💻", "❤️"]);
        assert!(
            p.spans
                .iter()
                .any(|(range, bits)| bits.bold && bits.emoji && &p.text[range.clone()] == "👍")
        );
        assert_eq!(&p.text[p.link_ranges[0].clone()], "https://example.org/");
        assert!(parse_cached_paragraph("hello").emoji.is_empty());
    }

    #[test]
    fn normalizes_double_at_mentions() {
        assert_eq!(normalize_mentions("@@ayroque10 hi"), "@ayroque10 hi");
        assert_eq!(normalize_mentions("@@@bob"), "@bob");
        assert_eq!(normalize_mentions("email a@b.com"), "email a@b.com");
    }

    #[test]
    fn finds_mentions_without_touching_emails() {
        let m = find_mention_ranges("hi @alice and bob@test.com, @charlie!");
        assert_eq!(m.len(), 2);
        assert_eq!(
            &"hi @alice and bob@test.com, @charlie!"[m[0].clone()],
            "@alice"
        );
        assert_eq!(
            &"hi @alice and bob@test.com, @charlie!"[m[1].clone()],
            "@charlie"
        );
    }

    #[test]
    fn merges_overlapping_highlights_disjointly() {
        let c = Hsla::default();
        let merged = merge_highlights(
            20,
            vec![
                (
                    0..10,
                    StyleBits {
                        bold: true,
                        ..StyleBits::default()
                    },
                ),
                (
                    5..15,
                    StyleBits {
                        italic: true,
                        ..StyleBits::default()
                    },
                ),
            ],
            c,
            c,
            c,
            c,
        );
        assert_eq!(merged.len(), 3);
        assert_eq!(merged[0].0, 0..5);
        assert_eq!(merged[1].0, 5..10);
        assert_eq!(merged[2].0, 10..15);
        assert!(merged[1].1.font_weight.is_some());
        assert!(merged[1].1.font_style.is_some());
    }

    #[test]
    fn cached_rich_doc_returns_consistent_blocks_and_spans() {
        let sample = "Hello *Meta AI*! Check https://example.com and @@user";
        let first = get_or_parse_doc(sample);
        let second = get_or_parse_doc(sample);
        assert!(Arc::ptr_eq(&first, &second));
        assert!(first.emoji_only.is_none());
        assert_eq!(first.blocks.len(), 1);
        match &first.blocks[0] {
            CachedBlock::Paragraph(p) => {
                assert_eq!(
                    p.text.as_ref(),
                    "Hello Meta AI! Check https://example.com and @user"
                );
                assert_eq!(p.link_urls, vec!["https://example.com"]);
                assert!(!p.spans.is_empty());
            }
            _ => panic!("expected paragraph block"),
        }
    }
}
