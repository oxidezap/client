//! Prefer complete color glyphs from the platform. Use verified Noto artwork for gaps.

use std::ops::Range;

use unicode_segmentation::UnicodeSegmentation as _;

pub(crate) const FAMILY: &str = "OxideZap Emoji";
/// Match the bundled artwork, rather than offering newer, unsupported glyphs.
pub(crate) const VERSION: emojis::EmojiVersion = emojis::EmojiVersion::new(17, 0);

pub(crate) fn ranges(text: &str) -> Vec<Range<usize>> {
    if text.is_ascii() {
        return Vec::new();
    }
    text.grapheme_indices(true)
        .filter(|(_, cluster)| !cluster.contains('\u{fe0e}') && emojis::get(cluster).is_some())
        .map(|(start, cluster)| start..start + cluster.len())
        .collect()
}

/// A detected emoji grapheme cluster inside a text buffer.
#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(dead_code)]
pub(crate) struct EmojiSpan {
    pub range: Range<usize>,
    pub text: String,
}

/// Draft inspection keeps the exact Unicode text alongside detected emoji spans.
#[allow(dead_code)]
pub(crate) fn spans(text: &str) -> Vec<EmojiSpan> {
    ranges(text)
        .into_iter()
        .map(|range| EmojiSpan {
            text: text[range.clone()].to_owned(),
            range,
        })
        .collect()
}

fn glyph_png<'a>(face: &'a ttf_parser::Face<'a>, glyph: ttf_parser::GlyphId) -> Option<&'a [u8]> {
    let image = face.glyph_raster_image(glyph, u16::MAX)?;
    (image.format == ttf_parser::RasterImageFormat::PNG).then_some(image.data)
}

// A platform may substitute a different emoji font. Glyph IDs from that
// font cannot index the bundled bitmap table.
fn single_glyph(face: &ttf_parser::Face<'_>, text: &str) -> Option<ttf_parser::GlyphId> {
    let mut chars = text.trim_end_matches('\u{fe0f}').chars();
    let first = chars.next()?;
    if chars.next().is_some() {
        return None;
    }
    face.glyph_index(first)
}

#[derive(Default)]
struct ArtworkCache {
    images: indexmap::IndexMap<String, crate::retained_image::RetainedImage>,
    /// Clusters whose artwork could not be extracted or decoded. Rich
    /// text hides the glyph only while artwork is expected; a known
    /// miss must fall back to the Unicode text instead of a blank gap.
    missing: std::collections::HashSet<String>,
}
impl gpui::Global for ArtworkCache {}

/// Whether this cluster is already known to have no drawable artwork.
pub(crate) fn artwork_missing(text: &str, cx: &gpui::App) -> bool {
    cx.try_global::<ArtworkCache>()
        .is_some_and(|cache| cache.missing.contains(text))
}

/// Record that a cluster's artwork could not be drawn, so the next
/// render shows the Unicode glyph instead of hiding it. Says whether
/// this call is the one that learned it: only then is a repaint owed,
/// or a known miss would refresh the window on every paint forever.
pub(crate) fn mark_artwork_missing(text: &str, cx: &mut gpui::App) -> bool {
    let cache = cx.default_global::<ArtworkCache>();
    if cache.missing.contains(text) {
        return false;
    }
    if cache.missing.len() >= 256 {
        cache.missing.clear();
    }
    cache.missing.insert(text.to_owned())
}

const ANCHOR: &str = "OxideZap Emoji Anchor";

#[derive(Default)]
struct Coverage(std::cell::RefCell<std::collections::HashMap<String, bool>>);
impl gpui::Global for Coverage {}

pub(super) fn install(cx: &mut gpui::App) {
    cx.set_global(Coverage::default());
}

pub(crate) fn fallbacks() -> gpui::FontFallbacks {
    static FONTS: std::sync::LazyLock<gpui::FontFallbacks> = std::sync::LazyLock::new(|| {
        gpui::FontFallbacks::from_fonts(vec![
            "Apple Color Emoji".into(),
            "Segoe UI Emoji".into(),
            "Noto Color Emoji".into(),
            FAMILY.into(),
            "IBM Plex Sans".into(),
            "Open Sans".into(),
            "Lilex".into(),
            "OxideZap Fallback".into(),
        ])
    });
    FONTS.clone()
}

fn system_font() -> gpui::Font {
    // The anchor supplies GPUI's 'm' metric without taking the first digit
    // of a keycap or the text form of a symbol away from the emoji font.
    let mut font = gpui::font(ANCHOR);
    font.fallbacks = Some(fallbacks());
    font
}

fn color_glyph(line: &gpui::LineLayout) -> Option<(gpui::FontId, gpui::GlyphId)> {
    let [run] = line.runs.as_slice() else {
        return None;
    };
    let [glyph] = &run.glyphs[..] else {
        return None;
    };
    (glyph.id.0 != 0 && glyph.is_emoji && line.width > gpui::Pixels::ZERO)
        .then_some((run.font_id, glyph.id))
}

fn supports(system: &gpui::WindowTextSystem, text: &str, size: gpui::Pixels) -> bool {
    let runs = [gpui::TextRun {
        len: text.len(),
        font: system_font(),
        ..Default::default()
    }];
    let line = system.layout_line(text, size, &runs, None);
    color_glyph(&line).is_some()
}

enum Presentation {
    System,
    Artwork(&'static [u8]),
    Text,
}

impl Presentation {
    fn family(&self) -> &'static str {
        match self {
            Self::System => ANCHOR,
            Self::Artwork(_) => FAMILY,
            Self::Text => crate::platform::fonts::FONT_UI,
        }
    }
}

fn resolve(text: &str, size: gpui::Pixels, cx: &gpui::App) -> Presentation {
    let Some(coverage) = cx.try_global::<Coverage>() else {
        return Presentation::Text;
    };
    let cached = coverage.0.borrow().get(text).copied();
    let system = cached.unwrap_or_else(|| {
        // A temporary layout cache never retains a line for each picker entry.
        let supported = supports(
            &gpui::WindowTextSystem::new(cx.text_system().clone()),
            text,
            size,
        );
        let mut cache = coverage.0.borrow_mut();
        if cache.len() >= 4096 {
            cache.clear();
        }
        cache.insert(text.to_owned(), supported);
        supported
    });
    if system {
        return Presentation::System;
    }
    if let Some(bytes) = crate::platform::fonts::emoji_bytes(cx) {
        return Presentation::Artwork(bytes);
    }
    crate::platform::fonts::request_emoji(text, cx);
    Presentation::Text
}

// GPUI applies a family override only to runs contained in its byte range.
// Split at the cluster edges, preserving selection and rich-text highlights.
fn split_highlights(
    highlights: &[(Range<usize>, gpui::HighlightStyle)],
    clusters: &[Range<usize>],
) -> Vec<(Range<usize>, gpui::HighlightStyle)> {
    let mut result = Vec::with_capacity(highlights.len() + clusters.len() * 2);
    let mut edges = clusters.iter().flat_map(|r| [r.start, r.end]).peekable();
    let mut cursor = 0;
    for (range, style) in highlights {
        while let Some(&edge) = edges.peek().filter(|&&e| e <= range.end) {
            edges.next();
            if edge > cursor {
                if cursor < range.start && edge > range.start {
                    cursor = range.start;
                }
                let current = if edge <= range.start {
                    gpui::HighlightStyle::default()
                } else {
                    *style
                };
                result.push((cursor..edge, current));
                cursor = edge;
            }
        }
        if cursor < range.end {
            result.push((cursor.max(range.start)..range.end, *style));
            cursor = range.end;
        }
    }
    for edge in edges {
        if cursor < edge {
            result.push((cursor..edge, gpui::HighlightStyle::default()));
            cursor = edge;
        }
    }
    result
}

pub(crate) fn styled(
    text: gpui::SharedString,
    highlights: Vec<(Range<usize>, gpui::HighlightStyle)>,
    clusters: &[Range<usize>],
    size: gpui::Pixels,
    cx: &gpui::App,
) -> gpui::StyledText {
    if clusters.is_empty() {
        let text = gpui::StyledText::new(text);
        return if highlights.is_empty() {
            text
        } else {
            text.with_highlights(highlights)
        };
    }
    gpui::StyledText::new(text.clone())
        .with_highlights(split_highlights(&highlights, clusters))
        .with_font_family_overrides(clusters.iter().map(|range| {
            (
                range.clone(),
                resolve(&text[range.clone()], size, cx).family().into(),
            )
        }))
}

/// Rich text already splits styles at cluster boundaries. Only hide a run
/// when the message canvas will paint the corresponding bitmap.
pub(crate) fn styled_message(
    text: gpui::SharedString,
    mut highlights: Vec<(Range<usize>, gpui::HighlightStyle)>,
    clusters: &[Range<usize>],
    size: gpui::Pixels,
    cx: &gpui::App,
) -> (gpui::StyledText, Vec<Range<usize>>) {
    let mut artwork = Vec::new();
    let mut styled = gpui::StyledText::new(text.clone());
    if !clusters.is_empty() {
        let mut spans = highlights.iter_mut().peekable();
        styled = styled.with_font_family_overrides(clusters.iter().map(|range| {
            let cluster = &text[range.clone()];
            let presentation = resolve(cluster, size, cx);
            if matches!(presentation, Presentation::Artwork(_)) && !artwork_missing(cluster, cx) {
                artwork.push(range.clone());
                while let Some((span, style)) = spans.next_if(|(span, _)| span.start < range.end) {
                    if span.start >= range.start {
                        style.color = Some(gpui::transparent_black());
                    }
                }
            }
            (range.clone(), presentation.family().into())
        }));
    }
    if !highlights.is_empty() {
        styled = styled.with_highlights(highlights);
    }
    (styled, artwork)
}

pub(crate) fn image(
    text: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<crate::retained_image::RetainedImage> {
    image_with_face(text, crate::platform::fonts::emoji_bytes(cx), window, cx)
}

fn image_with_face(
    text: &str,
    face: Option<&[u8]>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<crate::retained_image::RetainedImage> {
    let face = face?;
    if let Some(cached) = cx
        .default_global::<ArtworkCache>()
        .images
        .get(text)
        .cloned()
    {
        return Some(cached);
    }
    if artwork_missing(text, cx) {
        return None;
    }
    let Ok(face) = ttf_parser::Face::parse(face, 0) else {
        mark_artwork_missing(text, cx);
        return None;
    };
    let extracted = single_glyph(&face, text)
        .or_else(|| {
            let font = gpui::font(FAMILY);
            let bundled = window.text_system().resolve_font(&font);
            let runs = [gpui::TextRun {
                len: text.len(),
                font,
                color: gpui::Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            let line = window
                .text_system()
                .layout_line(text, window.rem_size(), &runs, None);
            let [run] = line.runs.as_slice() else {
                return None;
            };
            let [glyph] = &run.glyphs[..] else {
                return None;
            };
            if run.font_id != bundled || glyph.id.0 == 0 {
                return None;
            }
            Some(ttf_parser::GlyphId(u16::try_from(glyph.id.0).ok()?))
        })
        .and_then(|id| glyph_png(&face, id));
    let Some(png) = extracted else {
        mark_artwork_missing(text, cx);
        return None;
    };
    let image = crate::retained_image::RetainedImage::new(gpui::Image::from_bytes(
        gpui::ImageFormat::Png,
        png.to_vec(),
    ));
    let cache = &mut cx.default_global::<ArtworkCache>().images;
    if cache.len() == 256 {
        cache.shift_remove_index(0);
    }
    cache.insert(text.to_owned(), image.clone());
    Some(image)
}

/// If `text` consists solely of 1 to 3 emoji clusters (ignoring whitespace),
/// returns those clusters so bubbles can display them large and crisp.
pub(crate) fn emoji_only_clusters(text: &str) -> Option<Vec<gpui::SharedString>> {
    let trimmed = text.trim();
    if trimmed.is_empty() || trimmed.is_ascii() {
        return None;
    }
    let mut clusters = Vec::with_capacity(3);
    for cluster in trimmed.graphemes(true) {
        if cluster.chars().all(char::is_whitespace) {
            continue;
        }
        if cluster.contains('\u{fe0e}') || emojis::get(cluster).is_none() {
            return None;
        }
        if clusters.len() == 3 {
            return None;
        }
        clusters.push(gpui::SharedString::from(cluster.to_owned()));
    }
    (!clusters.is_empty()).then_some(clusters)
}

/// Keep each emoji cluster intact when clipping a single-line label.
pub(crate) fn render_inline_text(
    content: String,
    emoji_size: gpui::Pixels,
) -> impl gpui::IntoElement + use<> {
    use gpui::prelude::*;
    let spans = ranges(&content);
    if spans.is_empty() {
        return gpui::div()
            .min_w(gpui::Pixels::ZERO)
            .overflow_hidden()
            .whitespace_nowrap()
            .text_ellipsis()
            .child(content)
            .into_any_element();
    }
    if spans.len() == 1 && spans[0] == (0..content.len()) {
        return Artwork::new(content, emoji_size).into_any_element();
    }
    let mut parts_el: Vec<gpui::AnyElement> = Vec::with_capacity(spans.len() * 2 + 1);
    let mut cursor = 0usize;
    for range in spans {
        if range.start > cursor {
            parts_el.push(
                gpui::div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .child(content[cursor..range.start].to_string())
                    .into_any_element(),
            );
        }
        parts_el.push(
            Artwork::new(
                gpui::SharedString::from(content[range.clone()].to_string()),
                emoji_size,
            )
            .into_any_element(),
        );
        cursor = range.end;
    }
    if cursor < content.len() {
        parts_el.push(
            gpui::div()
                .min_w(gpui::Pixels::ZERO)
                .overflow_hidden()
                .whitespace_nowrap()
                .text_ellipsis()
                .child(content[cursor..].to_string())
                .into_any_element(),
        );
    }
    gpui::div()
        .flex()
        .items_center()
        .min_w(gpui::Pixels::ZERO)
        .overflow_hidden()
        .whitespace_nowrap()
        .children(parts_el)
        .into_any_element()
}

fn picture(
    text: &str,
    size: gpui::Pixels,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Div {
    use gpui::prelude::*;
    let text_size = size * 0.8;
    match resolve(text, text_size, cx) {
        Presentation::System => gpui::div()
            .size(size)
            .flex_shrink_0()
            .flex()
            .items_center()
            .justify_center()
            .font(system_font())
            .text_size(text_size)
            .line_height(size)
            .whitespace_nowrap()
            .child(text.to_owned()),
        Presentation::Artwork(face) => picture_with_face(text, size, Some(face), window, cx),
        Presentation::Text => picture_with_face(text, size, None, window, cx),
    }
}

fn picture_with_face(
    text: &str,
    size: impl Into<gpui::Length> + Clone,
    face: Option<&[u8]>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Div {
    use gpui::prelude::*;
    let artwork = image_with_face(text, face, window, cx);
    gpui::div()
        .size(size)
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .map(|element| match artwork {
            Some(image) => element.child(
                gpui::img(image.source(false))
                    .size_full()
                    .object_fit(gpui::ObjectFit::Contain),
            ),
            // Keep the Unicode grapheme in the text path so the web backend
            // can use Canvas/system fallback after a failed artwork download.
            None => element.child(text.to_owned()),
        })
}

/// A reaction or picker item resolved when it has a window to draw into.
#[derive(gpui::IntoElement)]
pub(crate) struct Artwork {
    text: gpui::SharedString,
    size: gpui::Pixels,
}

impl Artwork {
    pub(crate) fn new(text: impl Into<gpui::SharedString>, size: gpui::Pixels) -> Self {
        Self {
            text: text.into(),
            size,
        }
    }
}

impl gpui::RenderOnce for Artwork {
    fn render(self, window: &mut gpui::Window, cx: &mut gpui::App) -> impl gpui::IntoElement {
        picture(&self.text, self.size, window, cx)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_and_links_keep_their_byte_ranges_across_emoji() {
        let text = "a🇧🇷👩🏽‍💻z1️⃣";
        let clusters = ranges(text);
        let mut boundaries: Vec<_> = text.char_indices().map(|(i, _)| i).collect();
        boundaries.push(text.len());
        let selected = gpui::HighlightStyle {
            background_color: Some(gpui::white()),
            ..Default::default()
        };
        for &a in &boundaries {
            for &b in boundaries.iter().filter(|&&b| b > a) {
                let parts = split_highlights(&[(a..b, selected)], &clusters);
                let mut previous = 0;
                for (range, _) in &parts {
                    assert!(previous <= range.start && !range.is_empty());
                    previous = range.end;
                }
                for cluster in &clusters {
                    for edge in [cluster.start, cluster.end] {
                        assert!(parts.iter().any(|(r, _)| r.start == edge || r.end == edge));
                    }
                }
                for index in 0..text.len() {
                    assert_eq!(
                        parts
                            .iter()
                            .any(|(r, style)| r.contains(&index) && *style == selected),
                        (a..b).contains(&index)
                    );
                }
            }
        }
    }

    #[test]
    fn the_metric_face_never_claims_emoji_bases_or_digits() {
        let face = ttf_parser::Face::parse(
            include_bytes!("../assets/fonts/noto-color-emoji/OxideZapEmojiAnchor.ttf"),
            0,
        )
        .unwrap();
        let m = face.glyph_index('m').unwrap();
        assert!(face.glyph_hor_advance(m).unwrap() > 0);
        for emoji in emojis::iter() {
            assert!(
                face.glyph_index(emoji.as_str().chars().next().unwrap())
                    .is_none()
            );
        }
    }

    #[test]
    fn a_fontless_host_recovers_color_after_registration() {
        use gpui::PlatformTextSystem as _;
        use std::{borrow::Cow, sync::Arc};
        let backend = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            "IBM Plex Sans",
        ));
        backend
            .add_fonts(vec![
                Cow::Borrowed(include_bytes!("../assets/fonts/geist/Geist-Regular.ttf")),
                Cow::Borrowed(include_bytes!(
                    "../assets/fonts/noto-color-emoji/OxideZapEmojiAnchor.ttf"
                )),
            ])
            .unwrap();
        let sys = gpui::WindowTextSystem::new(Arc::new(gpui::TextSystem::new(backend)));
        let samples = ["🇧🇷", "👩🏽‍💻", "1️⃣", "❤️", "😮", "👍"];
        for t in samples {
            assert!(!supports(&sys, t, gpui::px(32.)), "{t}");
        }
        sys.add_fonts(vec![Cow::Borrowed(include_bytes!(
            "../assets/fonts/noto-color-emoji/OxideZapEmoji.ttf"
        ))])
        .unwrap();
        for t in samples {
            assert!(supports(&sys, t, gpui::px(32.)), "{t}");
        }
        for text in ["a", "a🇧🇷", "👍👍", ""] {
            assert!(!supports(&sys, text, gpui::px(32.)));
        }
    }

    #[test]
    #[ignore = "requires a WGPU adapter"]
    fn quick_reactions_paint_six_color_glyphs() {
        use gpui::{AppContext as _, Render, prelude::*, px, size};
        use std::sync::Arc;

        struct Reactions;
        impl Render for Reactions {
            fn render(
                &mut self,
                _: &mut gpui::Window,
                _: &mut gpui::Context<Self>,
            ) -> impl gpui::IntoElement {
                gpui::div().flex().items_center().children(
                    ["👍", "❤️", "😂", "😮", "😢", "🙏"].map(|t| {
                        gpui::div()
                            .size(px(40.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(render_inline_text(t.to_owned(), px(24.)))
                    }),
                )
            }
        }
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
                "IBM Plex Sans",
            )),
            Arc::new(crate::assets::Assets),
            || Ok(Some(Box::new(gpui_wgpu::WgpuHeadlessRenderer::new()?))),
        );
        cx.update(|cx| {
            crate::platform::fonts(cx);
            cx.text_system()
                .add_fonts(vec![std::borrow::Cow::Borrowed(include_bytes!(
                    "../assets/fonts/noto-color-emoji/OxideZapEmoji.ttf"
                ))])
                .unwrap();
        });
        let window = cx
            .open_window(size(px(240.), px(40.)), |_, cx| cx.new(|_| Reactions))
            .unwrap();
        cx.run_until_parked();
        let shot = cx.capture_screenshot(*window).unwrap();
        let width = shot.width() / 6;
        for i in 0..6 {
            let cell =
                image::imageops::crop_imm(&shot, i * width, 0, width, shot.height()).to_image();
            assert!(
                cell.pixels()
                    .filter(|p| p[3] > 0 && p[0].abs_diff(p[2]) > 10)
                    .count()
                    > 5,
                "blank reaction {i}"
            );
        }
    }

    #[gpui::test]
    fn known_missing_artwork_is_reported_for_text_fallback(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            assert!(!artwork_missing("\u{1f600}", cx));
            assert!(mark_artwork_missing("\u{1f600}", cx));
            assert!(artwork_missing("\u{1f600}", cx));
            // Already known: no repaint is owed for learning it again.
            assert!(!mark_artwork_missing("\u{1f600}", cx));
            assert!(!artwork_missing("\u{1f601}", cx));
        });
    }

    /// Exercise the actual missing-download render path with a real renderer.
    #[test]
    #[ignore = "requires a WGPU adapter"]
    fn missing_artwork_renders_the_original_unicode_text() {
        use gpui::{AppContext as _, Render, prelude::*, px, size};
        use std::sync::Arc;

        struct Fallback;
        impl Render for Fallback {
            fn render(
                &mut self,
                window: &mut gpui::Window,
                cx: &mut gpui::Context<Self>,
            ) -> impl IntoElement {
                let sample = "👩🏽‍💻";
                gpui::div().text_color(gpui::white()).children([
                    // Simulate an absent download and a malformed asset. These
                    // must render exactly like the original Unicode below.
                    picture_with_face(sample, px(64.), None, window, cx),
                    picture_with_face(sample, px(64.), Some(&[]), window, cx),
                    gpui::div()
                        .size(px(64.))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(sample),
                ])
            }
        }
        let mut cx = gpui::HeadlessAppContext::with_platform(
            Arc::new(gpui_wgpu::CosmicTextSystem::new("DejaVu Sans")),
            Arc::new(crate::assets::Assets),
            || Ok(Some(Box::new(gpui_wgpu::WgpuHeadlessRenderer::new()?))),
        );
        // The host's text fallback stands in for browser Canvas. Loading the
        // font permits shaping the malformed-asset case, but supplies no PNGs
        // to the image helper in either case.
        cx.update(crate::platform::fonts::fonts);
        let window = cx
            .open_window(size(px(64.), px(192.)), |_, cx| cx.new(|_| Fallback))
            .unwrap();
        cx.run_until_parked();
        let screenshot = cx.capture_screenshot(*window).unwrap();
        let row_height = screenshot.height() / 3;
        let rows: Vec<_> = (0..3)
            .map(|row| {
                image::imageops::crop_imm(
                    &screenshot,
                    0,
                    row * row_height,
                    screenshot.width(),
                    row_height,
                )
                .to_image()
            })
            .collect();
        assert_eq!(
            rows[0], rows[2],
            "absent artwork must render the original Unicode"
        );
        assert_eq!(
            rows[1], rows[2],
            "malformed artwork must render the original Unicode"
        );
        assert!(
            rows[2]
                .pixels()
                .filter(|p| p[0] > 40 || p[1] > 40 || p[2] > 40)
                .count()
                > 20,
            "the text fallback must actually paint visible glyphs"
        );
    }

    #[test]
    #[ignore = "measures the installed system emoji fonts"]
    #[allow(clippy::print_stderr)]
    fn system_emoji_coverage() {
        use gpui::PlatformTextSystem as _;
        use std::sync::Arc;
        let backend = Arc::new(gpui_wgpu::CosmicTextSystem::new("IBM Plex Sans"));
        let mut app = gpui::HeadlessAppContext::new(backend.clone());
        app.update(crate::platform::fonts);
        let system = app.update(|cx| gpui::WindowTextSystem::new(cx.text_system().clone()));
        let mut checked = 0;
        let mut painted = 0;
        for base in emojis::iter().filter(|e| e.emoji_version() <= VERSION) {
            for item in base
                .skin_tones()
                .map(|it| it.collect())
                .unwrap_or_else(|| vec![base])
            {
                let text = item.as_str();
                checked += 1;
                let runs = [gpui::TextRun {
                    len: text.len(),
                    font: system_font(),
                    ..Default::default()
                }];
                let line = system.layout_line(text, gpui::px(32.), &runs, None);
                let Some((font_id, glyph_id)) = color_glyph(&line) else {
                    continue;
                };
                let params = gpui::RenderGlyphParams {
                    font_id,
                    glyph_id,
                    font_size: gpui::px(32.),
                    subpixel_variant: gpui::point(0, 0),
                    scale_factor: 1.,
                    is_emoji: true,
                    subpixel_rendering: false,
                    dilation: 0,
                };
                let bounds = backend.glyph_raster_bounds(&params).unwrap();
                let (_, bytes) = backend.rasterize_glyph(&params, bounds).unwrap();
                assert!(bytes.as_chunks::<4>().0.iter().any(|p| p[3] != 0), "{text}");
                painted += 1;
            }
        }
        eprintln!("platform color glyphs {painted}/{checked}");
    }

    #[test]
    fn every_offered_emoji_has_a_single_bundled_png() {
        use gpui::PlatformTextSystem as _;
        let face = include_bytes!("../assets/fonts/noto-color-emoji/OxideZapEmoji.ttf").as_slice();
        let backend = std::sync::Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            FAMILY,
        ));
        backend
            .add_fonts(vec![std::borrow::Cow::Borrowed(face)])
            .unwrap();
        let direct = backend.font_id(&gpui::font(FAMILY)).unwrap();
        let system =
            gpui::WindowTextSystem::new(std::sync::Arc::new(gpui::TextSystem::new(backend)));
        let parsed = ttf_parser::Face::parse(face, 0).unwrap();
        let mut checked = 0;
        for base in emojis::iter().filter(|e| e.emoji_version() <= VERSION) {
            let variants: Vec<_> = base
                .skin_tones()
                .map(|tones| tones.collect())
                .unwrap_or_else(|| vec![base]);
            for emoji in variants {
                let text = emoji.as_str();
                let runs = [gpui::TextRun {
                    len: text.len(),
                    font: gpui::font(FAMILY),
                    color: gpui::Hsla::default(),
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                }];
                let line = system.layout_line(text, gpui::px(32.), &runs, None);
                assert!(
                    line.runs.iter().all(|run| run.font_id == direct),
                    "{text} used fallback"
                );
                let glyphs: Vec<_> = line.runs.iter().flat_map(|run| &run.glyphs).collect();
                assert_eq!(glyphs.len(), 1, "{text} did not form one emoji");
                let shaped = ttf_parser::GlyphId(glyphs[0].id.0.try_into().unwrap());
                let png = glyph_png(&parsed, shaped).expect(text);
                if let Some(direct) = single_glyph(&parsed, text) {
                    assert_eq!(glyph_png(&parsed, direct), Some(png), "{text}");
                }
                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{text} has no PNG");
                checked += 1;
            }
        }
        assert!(checked > 3500);
        assert!(ttf_parser::Face::parse(&[], 0).is_err());
        assert!(glyph_png(&parsed, ttf_parser::GlyphId(u16::MAX)).is_none());
    }

    #[test]
    fn emoji_ranges_keep_entire_clusters_and_respect_text_presentation() {
        let text = "hi 👩🏽‍💻 🇧🇷 1️⃣ ❤️ ☺\u{fe0e}";
        let found: Vec<_> = ranges(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["👩🏽‍💻", "🇧🇷", "1️⃣", "❤️"]);
        let detected = spans(text);
        assert_eq!(detected.len(), 4);
        assert_eq!(detected[0].text, "👩🏽‍💻");
        assert!(ranges("ordinary 123 text").is_empty());
    }
}
