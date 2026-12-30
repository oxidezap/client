//! Exercise the patched browser glyph cache with the same GPUI types as the GUI.

#[path = "../../../vendor/gpui-fast-web/src/glyph_cache.rs"]
mod glyph_cache;

use glyph_cache::GlyphCache;
use gpui::{FontId, GlyphId};

#[test]
fn first_canvas_glyph_round_trips_without_using_the_missing_glyph_id() {
    let mut cache = GlyphCache::default();
    let font = FontId(1 << (usize::BITS - 1));
    let id = cache.get_or_insert(font, "👍", true).unwrap();
    assert_ne!(id, GlyphId(0));
    assert!(cache.glyph(font, GlyphId(0)).is_none());
    let glyph = cache.glyph(font, id).unwrap();
    assert!(glyph.color);
    assert_eq!(glyph.text.as_ref(), "👍");
}

extern crate gpui_wgpu as gpui_renderer_wgpu;
#[path = "../../../vendor/gpui-fast-web/src/canvas_fallback.rs"]
mod canvas_fallback;
#[allow(clippy::unnecessary_lazy_evaluations)] // Keep upstream run splitting unchanged.
#[path = "../../../vendor/gpui-fast-web/src/run_replacements.rs"]
mod run_replacements;
#[path = "../../../vendor/gpui-fast-web/src/text_system.rs"]
mod text_system;

// Only the browser drawing calls are replaced. Real GPUI shaping, the
// fallback decision and the missing-glyph path run on a fontless host.
mod canvas_text {
    use gpui::{Bounds, DevicePixels};

    #[derive(Clone, Copy)]
    pub struct CanvasTextMetrics {
        pub advance: f32,
        pub left: f32,
        pub right: f32,
        pub ascent: f32,
        pub descent: f32,
    }

    pub fn measure(text: &str, _: &str) -> anyhow::Result<CanvasTextMetrics> {
        let advance = match text {
            "👩‍💻" | "👩💻" | "👩\u{200b}💻" | "🇧\u{200b}🇷" | "👨\u{200b}💻" => {
                64.
            }
            _ => 32.,
        };
        Ok(CanvasTextMetrics {
            advance,
            left: 0.,
            right: advance,
            ascent: 26.,
            descent: 6.,
        })
    }

    pub fn rasterize(
        text: &str,
        _: &str,
        bounds: Bounds<DevicePixels>,
        _: (f32, f32),
        _: bool,
    ) -> anyhow::Result<Vec<u8>> {
        let pixel = match text {
            "🇧🇷" | "👨‍💻" | "1️⃣" => [5, 75, 230, 255],
            "👨‍🚀" => [120, 15, 30, 255], // Two narrow components have the same total advance.
            "🧪" => [255, 255, 255, 255], // Missing-glyph box in the current fill color.
            "😮" => [0, 0, 0, 0],
            "👍" | "👍🏽" => [10, 45, 210, 255], // Browser ignored the modifier.
            _ => [1, 170, 250, 255],
        };
        Ok(pixel.repeat((bounds.size.width.0 * bounds.size.height.0) as usize))
    }
}

#[test]
fn only_verified_color_clusters_replace_missing_glyphs() {
    use gpui::{PlatformTextSystem as _, TextRun, TextSystem, WindowTextSystem, px};
    use std::{borrow::Cow, sync::Arc};
    let backend = Arc::new(text_system::WebTextSystem::new(
        "Geist",
        canvas_fallback::CanvasFontFallback::Emoji,
    ));
    backend
        .add_fonts(vec![
            Cow::Borrowed(include_bytes!("../assets/fonts/geist/Geist-Regular.ttf")),
            Cow::Borrowed(include_bytes!(
                "../assets/fonts/noto-color-emoji/OxideZapEmojiAnchor.ttf"
            )),
        ])
        .unwrap();
    let backend = Arc::new(TextSystem::new(backend));
    let system = WindowTextSystem::new(backend.clone());
    let line = |text: &str| {
        system.layout_line(
            text,
            px(32.),
            &[TextRun {
                len: text.len(),
                font: gpui::font("OxideZap Emoji Anchor"),
                ..Default::default()
            }],
            None,
        )
    };
    for text in ["👍", "🇧🇷", "👨‍💻", "1️⃣"] {
        let supported = line(text);
        let glyph = &supported.runs[0].glyphs[0];
        assert!(glyph.is_emoji && glyph.id != GlyphId(0), "{text}");
    }
    for text in ["🧪", "😮", "👩‍💻", "👍🏽", "👨‍🚀"] {
        let layout = line(text);
        assert!(
            !layout
                .runs
                .iter()
                .flat_map(|r| &r.glyphs)
                .any(|g| g.is_emoji),
            "{text} should require fallback"
        );
    }

    backend
        .add_fonts(vec![Cow::Borrowed(include_bytes!(
            "../assets/fonts/noto-color-emoji/OxideZapEmoji.ttf"
        ))])
        .unwrap();
    for text in ["🧪", "😮", "👩‍💻", "👍🏽", "👨‍🚀"] {
        let recovered = line(text);
        let glyphs: Vec<_> = recovered.runs.iter().flat_map(|r| &r.glyphs).collect();
        assert_eq!(glyphs.len(), 1, "{text}");
        assert!(glyphs[0].is_emoji && glyphs[0].id != GlyphId(0), "{text}");
    }
}
