//! The application supplies the emoji design; the UI font supplies ordinary text.

use std::ops::Range;

use gpui_component::input::{InlineToken, InputContent};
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

/// Draft restoration keeps the same Unicode text, with presentation attached.
pub(crate) fn content(text: &str) -> InputContent {
    ranges(text)
        .into_iter()
        .fold(InputContent::new(text.to_owned()), |content, range| {
            let emoji = &text[range.clone()];
            content
                .with_token(range, InlineToken::new("emoji", emoji.to_owned()))
                .expect("emoji spans are disjoint complete graphemes")
        })
}

/// Extract the original PNG for a shaped glyph from the bundled sbix table.
/// Bounds checks keep a missing or truncated web asset from breaking a frame.
fn glyph_png(face: &[u8], glyph: usize) -> Option<&[u8]> {
    fn word(bytes: &[u8], offset: usize) -> Option<usize> {
        Some(u32::from_be_bytes(bytes.get(offset..offset + 4)?.try_into().ok()?) as usize)
    }
    let tables = u16::from_be_bytes(face.get(4..6)?.try_into().ok()?) as usize;
    let entry = (0..tables)
        .map(|ix| 12 + ix * 16)
        .find(|&offset| face.get(offset..offset + 4) == Some(b"sbix"))?;
    let start = word(face, entry + 8)?;
    let table = face.get(start..start.checked_add(word(face, entry + 12)?)?)?;
    let strike = table.get(word(table, 8)?..)?;
    let start = word(strike, 4 + glyph.checked_mul(4)?)?;
    let end = word(strike, 8 + glyph.checked_mul(4)?)?;
    let record = strike.get(start..end)?;
    (record.get(4..8)? == b"png ").then_some(record.get(8..)?)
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

pub(crate) fn image(
    text: &str,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<crate::retained_image::RetainedImage> {
    image_with_face(text, crate::platform::fonts::emoji_bytes(), window, cx)
}

fn image_with_face(
    text: &str,
    face: Option<&[u8]>,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> Option<crate::retained_image::RetainedImage> {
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
    let face = face?;
    let runs = [gpui::TextRun {
        len: text.len(),
        font: gpui::font(FAMILY),
        color: gpui::Hsla::default(),
        background_color: None,
        underline: None,
        strikethrough: None,
    }];
    let line = window
        .text_system()
        .layout_line(text, window.rem_size(), &runs, None);
    let extracted = line
        .runs
        .iter()
        .flat_map(|run| &run.glyphs)
        .find(|glyph| glyph.is_emoji && glyph.id.0 != 0)
        .and_then(|glyph| glyph_png(face, glyph.id.0 as usize));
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

/// Render a single-line string with inline bundled PNG emoji artwork so labels,
/// sender names, quotes, and previews stay sharp across every platform.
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

/// Controls use images, with a bounded cache and the normal image retirement
/// leases. Shaping resolves joiners and modifiers before selecting the PNG.
/// Missing artwork falls back to Unicode text rather than hiding the emoji.
pub(crate) fn picture(
    text: &str,
    size: impl Into<gpui::Length> + Clone,
    window: &mut gpui::Window,
    cx: &mut gpui::App,
) -> gpui::Div {
    picture_with_face(
        text,
        size,
        crate::platform::fonts::emoji_bytes(),
        window,
        cx,
    )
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

/// An emoji drawn from the bundled artwork, for surfaces whose render
/// function has no window to hand [`picture`].
///
/// Reaction chips are the case: they are drawn from the message list's
/// `&App`-only render path, and their emoji set as text in the emoji family
/// came out blank on macOS. As an element of its own it is given the window
/// at render time, and falls back to the Unicode text like [`picture`].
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
    fn every_offered_emoji_has_a_single_bundled_png() {
        use gpui::PlatformTextSystem as _;
        let face = crate::platform::fonts::emoji_bytes().unwrap();
        let backend = std::sync::Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            FAMILY,
        ));
        backend
            .add_fonts(vec![std::borrow::Cow::Borrowed(face)])
            .unwrap();
        let direct = backend.font_id(&gpui::font(FAMILY)).unwrap();
        let system =
            gpui::WindowTextSystem::new(std::sync::Arc::new(gpui::TextSystem::new(backend)));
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
                let png = glyph_png(face, glyphs[0].id.0 as usize).expect(text);
                assert_eq!(&png[..8], b"\x89PNG\r\n\x1a\n", "{text} has no PNG");
                checked += 1;
            }
        }
        assert!(checked > 3500);
        assert!(glyph_png(&[], 0).is_none());
        assert!(glyph_png(face, 100_000).is_none());
    }

    #[test]
    fn emoji_ranges_keep_entire_clusters_and_respect_text_presentation() {
        let text = "hi 👩🏽‍💻 🇧🇷 1️⃣ ❤️ ☺\u{fe0e}";
        let found: Vec<_> = ranges(text).into_iter().map(|r| &text[r]).collect();
        assert_eq!(found, ["👩🏽‍💻", "🇧🇷", "1️⃣", "❤️"]);
        let draft = content(text);
        assert_eq!(draft.text().as_ref(), text);
        assert_eq!(draft.tokens().len(), 4);
        assert!(ranges("ordinary 123 text").is_empty());
    }
}
