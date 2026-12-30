//! Register the UI fonts before the first layout. System and Canvas emoji
//! get the first chance to draw each cluster. Missing artwork uses the same
//! verified fallback on desktop and web.

mod on_demand;

const ANCHOR: &[u8] = include_bytes!("../../assets/fonts/noto-color-emoji/OxideZapEmojiAnchor.ttf");
const EMOJI: &str = "OxideZapEmoji.ttf";
static EMOJI_FACE: std::sync::OnceLock<Vec<u8>> = std::sync::OnceLock::new();

pub fn fonts(cx: &mut gpui::App) {
    let mut fonts: Vec<_> = imp::BUNDLED
        .iter()
        .map(|(_, bytes)| std::borrow::Cow::Borrowed(*bytes))
        .collect();
    fonts.push(std::borrow::Cow::Borrowed(ANCHOR));
    if let Err(error) = cx.text_system().add_fonts(fonts) {
        log::error!("could not load UI fonts: {error:#}");
    }
    crate::emoji::install(cx);
    on_demand::install(cx);
}

pub(crate) fn request_emoji(text: &str, cx: &gpui::App) {
    on_demand::request(text, cx);
}

pub(crate) fn emoji_bytes(cx: &gpui::App) -> Option<&'static [u8]> {
    if on_demand::emoji_ready(cx) {
        EMOJI_FACE.get().map(Vec::as_slice)
    } else {
        None
    }
}

/// Primary UI family bundled on both desktop and web (Vercel Geist).
pub const FONT_UI: &str = "Geist";

/// Monospace family bundled on both desktop and web (Vercel Geist Mono).
pub const FONT_MONO: &str = "Geist Mono";

/// The name the web backend resolves `.SystemUIFont` to, and so the family
/// the page has to be able to answer with.
///
/// Written down here rather than read from gpui, which does not export it:
/// `gpui_web` passes it to `CosmicTextSystem::new_without_system_fonts`.
#[cfg(test)]
const WEB_SYSTEM_FONT: &str = "IBM Plex Sans";

#[cfg(any(test, not(target_os = "linux")))]
mod faces;

#[cfg(test)]
use faces::BUNDLED;

#[cfg(not(target_os = "linux"))]
use faces as imp;

#[cfg(target_os = "linux")]
mod imp {
    pub(super) const BUNDLED: &[(&str, &[u8])] = &[(
        "OxideZap text faces",
        include_bytes!(concat!(env!("OUT_DIR"), "/text.ttc")),
    )];

    #[cfg(test)]
    #[test]
    fn collection_rasterizes_each_face_like_the_individual_fonts() {
        use gpui::PlatformTextSystem as _;
        use std::borrow::Cow;
        let load = |faces: &[(&str, &'static [u8])]| {
            let system =
                gpui_wgpu::CosmicTextSystem::new_without_system_fonts(super::WEB_SYSTEM_FONT);
            system
                .add_fonts(
                    faces
                        .iter()
                        .map(|(_, bytes)| Cow::Borrowed(*bytes))
                        .collect(),
                )
                .unwrap();
            system
        };
        let originals = load(super::BUNDLED);
        let collection = load(BUNDLED);
        for family in [
            super::FONT_UI,
            super::FONT_MONO,
            "OxideZap Fallback",
            "IBM Plex Sans",
            "Lilex",
        ] {
            for style in [gpui::FontStyle::Normal, gpui::FontStyle::Italic] {
                for weight in [
                    gpui::FontWeight::NORMAL,
                    gpui::FontWeight::SEMIBOLD,
                    gpui::FontWeight::BOLD,
                ] {
                    let mut font = gpui::font(family);
                    font.weight = weight;
                    font.style = style;
                    let raster = |system: &gpui_wgpu::CosmicTextSystem| {
                        let font_id = system.font_id(&font).unwrap();
                        let params = gpui::RenderGlyphParams {
                            font_id,
                            glyph_id: system.glyph_for_char(font_id, 'ã').unwrap(),
                            font_size: gpui::px(16.),
                            subpixel_variant: gpui::point(0, 0),
                            scale_factor: 1.,
                            is_emoji: false,
                            subpixel_rendering: false,
                            dilation: 0,
                        };
                        let bounds = system.glyph_raster_bounds(&params).unwrap();
                        (bounds, system.rasterize_glyph(&params, bounds).unwrap())
                    };
                    assert_eq!(raster(&originals), raster(&collection), "{font:?}");
                }
            }
        }
    }
}

/// The page's text system, reproduced on the host.
///
/// Not a stand-in: `gpui::TextSystem` over a
/// `CosmicTextSystem::new_without_system_fonts` matches the native half of the
/// web backend, excluding its Canvas emoji/CJK replacement. It uses the same name behind
/// `.SystemUIFont`. So a font a page cannot resolve is a font this cannot
/// resolve either, which is the only way to hold a browser-only failure with
/// a `cargo test`.
#[cfg(test)]
mod tests {
    use super::*;
    use std::borrow::Cow;
    use std::sync::Arc;

    #[test]
    fn startup_fonts_keep_all_previously_covered_characters() {
        use std::collections::BTreeSet;
        let coverage = |fonts: &[(&str, &[u8])]| {
            let mut chars = BTreeSet::new();
            for (_, bytes) in fonts {
                let face = ttf_parser::Face::parse(bytes, 0).unwrap();
                for table in face
                    .tables()
                    .cmap
                    .unwrap()
                    .subtables
                    .into_iter()
                    .filter(|t| t.is_unicode())
                {
                    table.codepoints(|code| {
                        if table.glyph_index(code).is_some() {
                            chars.insert(code);
                        }
                    });
                }
            }
            chars
        };
        let extra: &[(&str, &[u8])] = &[
            (
                "OpenSans",
                include_bytes!("../../assets/fonts/open-sans/OpenSans.ttf"),
            ),
            (
                "IBMPlexSans-Italic",
                include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-Italic.ttf"),
            ),
            (
                "IBMPlexSans-SemiBold",
                include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBold.ttf"),
            ),
            (
                "IBMPlexSans-SemiBoldItalic",
                include_bytes!("../../assets/fonts/ibm-plex-sans/IBMPlexSans-SemiBoldItalic.ttf"),
            ),
            (
                "Lilex-Bold",
                include_bytes!("../../assets/fonts/lilex/Lilex-Bold.ttf"),
            ),
            (
                "Lilex-BoldItalic",
                include_bytes!("../../assets/fonts/lilex/Lilex-BoldItalic.ttf"),
            ),
            (
                "Lilex-Italic",
                include_bytes!("../../assets/fonts/lilex/Lilex-Italic.ttf"),
            ),
            (
                "OpenSans-Italic",
                include_bytes!("../../assets/fonts/open-sans/OpenSans-Italic.ttf"),
            ),
        ];
        assert!(coverage(extra).is_subset(&coverage(BUNDLED)));
        assert!(BUNDLED.iter().map(|(_, data)| data.len()).sum::<usize>() < 900_000);
    }

    #[test]
    fn no_emoji_download_on_web_startup() {
        let html = include_str!("../../../../web/index.html");
        assert!(html.contains(EMOJI));
        assert!(
            !html
                .split("<link")
                .filter_map(|t| t.split('>').next())
                .any(|tag| tag.contains(EMOJI) && tag.contains("preload"))
        );
    }

    fn a_page_without_fonts() -> gpui::TextSystem {
        gpui::TextSystem::new(Arc::new(
            gpui_wgpu::CosmicTextSystem::new_without_system_fonts(WEB_SYSTEM_FONT),
        ))
    }

    /// A `WindowTextSystem` rather than the `TextSystem` under it, because
    /// shaping is a window's half of the pair — `layout_line` is where the
    /// line layout cache lives — and it derefs to the other, so every test
    /// that only resolves a family reads the same.
    fn a_page_with_its_fonts() -> gpui::WindowTextSystem {
        let text_system = a_page_without_fonts();
        text_system
            .add_fonts(
                BUNDLED
                    .iter()
                    .map(|(_, bytes)| Cow::Borrowed(*bytes))
                    .collect(),
            )
            .expect("the bundled faces load");
        gpui::WindowTextSystem::new(Arc::new(text_system))
    }

    const EMOJI_FACE: &[u8] =
        include_bytes!("../../assets/fonts/noto-color-emoji/OxideZapEmoji.ttf");

    const ARABIC_FACE: &[u8] = include_bytes!(
        "../../assets/fonts/noto-sans-arabic/NotoSansArabic-Regular.ceea25b464a656dc.ttf"
    );

    fn a_page_with_downloaded_fonts() -> gpui::WindowTextSystem {
        let text_system = a_page_with_its_fonts();
        text_system
            .add_fonts(vec![Cow::Borrowed(EMOJI_FACE), Cow::Borrowed(ARABIC_FACE)])
            .expect("the emoji face loads");
        text_system
    }

    /// What a line of chat shapes to: the glyph ids, in order.
    ///
    /// Glyph 0 is `.notdef` — the tofu box — so this is the whole assertion
    /// both emoji tests make. Shaped through `.SystemUIFont`, which is the
    /// family the theme sets and so the one every one of those chat titles
    /// went through.
    fn glyphs(text_system: &gpui::WindowTextSystem, text: &str) -> Vec<u32> {
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font(".SystemUIFont"),
            color: gpui::Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        text_system
            .layout_line(text, gpui::px(16.0), &runs, None)
            .runs
            .iter()
            .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id.0))
            .collect()
    }

    #[test]
    fn persian_and_mixed_chat_text_have_no_missing_glyphs() {
        let text_system = a_page_with_downloaded_fonts();
        for text in [
            "سلام فارسی پ چ ژ گ ک ی",
            "می\u{200c}روم، پیام شما؟ ۱۲۳۴۵۶۷۸۹۰",
            "Hello سلام 123 ۱۲۳ 🧪 ✅",
        ] {
            let drawn = glyphs(&text_system, text);
            assert!(
                !drawn.is_empty() && drawn.iter().all(|&id| id != 0),
                "{text:?} contains missing glyphs: {drawn:?}"
            );
        }
    }

    #[test]
    fn arabic_fallback_does_not_change_latin_or_emoji() {
        let without_arabic = a_page_without_fonts();
        without_arabic
            .add_fonts(
                BUNDLED
                    .iter()
                    .map(|(_, bytes)| Cow::Borrowed(*bytes))
                    .chain([Cow::Borrowed(EMOJI_FACE)])
                    .collect(),
            )
            .unwrap();
        let without_arabic = gpui::WindowTextSystem::new(Arc::new(without_arabic));
        let with_arabic = a_page_with_downloaded_fonts();
        for text in ["Notes/Save 12:34", "🧪 ✅"] {
            assert_eq!(glyphs(&without_arabic, text), glyphs(&with_arabic, text));
        }
    }

    #[test]
    fn shaped_persian_glyphs_rasterize_to_visible_pixels() {
        use gpui::PlatformTextSystem as _;

        let backend = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            WEB_SYSTEM_FONT,
        ));
        backend
            .add_fonts(
                BUNDLED
                    .iter()
                    .map(|(_, bytes)| Cow::Borrowed(*bytes))
                    .collect(),
            )
            .unwrap();
        backend.add_fonts(vec![Cow::Borrowed(ARABIC_FACE)]).unwrap();
        let text_system =
            gpui::WindowTextSystem::new(Arc::new(gpui::TextSystem::new(backend.clone())));
        let text = "سلام";
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font(".SystemUIFont"),
            color: gpui::Hsla::default(),
            background_color: None,
            underline: None,
            strikethrough: None,
        }];
        let line = text_system.layout_line(text, gpui::px(16.0), &runs, None);
        assert!(!line.runs.is_empty());
        for run in &line.runs {
            for glyph in &run.glyphs {
                assert_ne!(glyph.id.0, 0);
                let params = gpui::RenderGlyphParams {
                    font_id: run.font_id,
                    glyph_id: glyph.id,
                    font_size: gpui::px(16.0),
                    subpixel_variant: gpui::point(0, 0),
                    scale_factor: 1.0,
                    is_emoji: glyph.is_emoji,
                    subpixel_rendering: false,
                    dilation: 0,
                };
                let bounds = backend.glyph_raster_bounds(&params).unwrap();
                let (_, pixels) = backend.rasterize_glyph(&params, bounds).unwrap();
                assert!(pixels.iter().any(|&value| value != 0));
            }
        }
    }

    /// Every family the page asks for by default, resolved without falling
    /// off the end of the stack. `.SystemUIFont` is what the theme sets,
    /// `.ZedSans` and `.ZedMono` are what gpui's own fallback stack names,
    /// and "DejaVu Sans Mono" is gpui-component's default mono family here —
    /// which no page has, so it is the one that proves the fallback chain
    /// still lands somewhere rather than panicking.
    #[test]
    fn the_families_a_page_asks_for_all_resolve() {
        let text_system = a_page_with_its_fonts();
        for family in [
            ".SystemUIFont",
            ".ZedSans",
            ".ZedMono",
            "DejaVu Sans Mono",
            FONT_UI,
            "IBM Plex Sans",
            FONT_MONO,
        ] {
            // `resolve_font` panics when nothing in the stack answers, which
            // is the production failure itself rather than a proxy for it.
            text_system.resolve_font(&gpui::font(family));
        }
    }

    #[test]
    fn ui_and_mono_text_shape_with_zero_missing_glyphs() {
        let text_system = a_page_with_downloaded_fonts();
        let shape_with = |text: &str, mut font: gpui::Font| -> Vec<u32> {
            font.fallbacks = Some(gpui::FontFallbacks::from_fonts(vec![
                "IBM Plex Sans".into(),
                FONT_MONO.into(),
                crate::emoji::FAMILY.into(),
            ]));
            let runs = [gpui::TextRun {
                len: text.len(),
                font,
                color: gpui::Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            text_system
                .layout_line(text, gpui::px(15.0), &runs, None)
                .runs
                .iter()
                .flat_map(|run| run.glyphs.iter().map(|glyph| glyph.id.0))
                .collect()
        };

        let ui_sample = "Configurações · Conversas · Não lidas · Áudio & vídeo — … ×";
        for weight in [
            gpui::FontWeight::NORMAL,
            gpui::FontWeight::MEDIUM,
            gpui::FontWeight::SEMIBOLD,
            gpui::FontWeight::BOLD,
        ] {
            let mut font = gpui::font(FONT_UI);
            font.weight = weight;
            let ids = shape_with(ui_sample, font);
            assert!(
                !ids.is_empty() && ids.iter().all(|&id| id != 0),
                "Akatab ({weight:?}) had missing glyphs in {ui_sample:?}: {ids:?}"
            );
        }

        let mut italic = gpui::font(FONT_UI);
        italic.style = gpui::FontStyle::Italic;
        let italic_ids = shape_with("Mensagem em itálico · 12:34", italic);
        assert!(
            !italic_ids.is_empty() && italic_ids.iter().all(|&id| id != 0),
            "italic prose had missing glyphs: {italic_ids:?}"
        );

        let mono_sample = "12:34 · 99+ · Esc ↑ ↓ → · 16px";
        let mono_ids = shape_with(mono_sample, gpui::font(FONT_MONO));
        assert!(
            !mono_ids.is_empty() && mono_ids.iter().all(|&id| id != 0),
            "Lilex had missing glyphs in {mono_sample:?}: {mono_ids:?}"
        );
    }

    /// The other half, and the reason the module exists: with nothing added,
    /// the very first family the window asks for takes the frame down. A
    /// browser has no fonts to fall back to and gpui no longer brings any.
    #[test]
    #[should_panic(expected = "failed to resolve font")]
    fn a_page_that_adds_no_fonts_cannot_draw_at_all() {
        a_page_without_fonts().resolve_font(&gpui::font(".SystemUIFont"));
    }

    /// The failure in the screenshot, held as a test: a page carrying only
    /// the two text families shapes an emoji to `.notdef`, which is the box
    /// that was drawn where a chat's name had one.
    #[test]
    fn without_the_emoji_face_an_emoji_is_a_tofu_box() {
        let drawn = glyphs(&a_page_with_its_fonts(), "\u{1f9ea}");
        assert!(
            drawn.iter().all(|&id| id == 0),
            "IBM Plex Sans and Lilex are not supposed to cover emoji, but shaped {drawn:?}"
        );
    }

    /// And the fix. Nothing configures a fallback for it: cosmic-text's own
    /// iterator ends by walking every face in the database — the script and
    /// common lists are empty on a target that is neither unix, macOS nor
    /// Windows — so a face that is *loaded* is a face that answers.
    #[test]
    fn the_fetched_face_is_what_draws_an_emoji() {
        let text_system = a_page_with_downloaded_fonts();
        // A test tube, a flag (two regional indicators), a document and a
        // tick: the four shapes the reported window had a box for.
        for emoji in ["🧪", "🇧🇷", "📄", "✅", "👩🏽‍💻", "👨‍👩‍👧‍👦", "1️⃣", "❤️"]
        {
            let drawn = glyphs(&text_system, emoji);
            assert!(
                !drawn.is_empty() && drawn.iter().all(|&id| id != 0),
                "{emoji:?} still shapes to {drawn:?}"
            );
        }
    }

    #[test]
    fn bundled_emoji_rasterizes_in_color_without_any_system_fonts() {
        use gpui::PlatformTextSystem as _;
        let backend = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            WEB_SYSTEM_FONT,
        ));
        backend
            .add_fonts(
                BUNDLED
                    .iter()
                    .map(|(_, bytes)| Cow::Borrowed(*bytes))
                    .chain([Cow::Borrowed(EMOJI_FACE)])
                    .collect(),
            )
            .unwrap();
        let requested = gpui::font(crate::emoji::FAMILY);
        let direct = backend
            .font_id(&requested)
            .expect("emoji family must resolve without fallback");
        assert!(backend.glyph_for_char(direct, 'm').is_some());
        let system = gpui::WindowTextSystem::new(Arc::new(gpui::TextSystem::new(backend.clone())));
        let mut preview = image::RgbaImage::new(360, 72);
        for (ix, text) in ["😀", "❤️", "👩🏽‍💻", "🇧🇷", "👍🏿"].into_iter().enumerate()
        {
            let runs = [gpui::TextRun {
                len: text.len(),
                font: gpui::font(crate::emoji::FAMILY),
                color: gpui::Hsla::default(),
                background_color: None,
                underline: None,
                strikethrough: None,
            }];
            let line = system.layout_line(text, gpui::px(40.), &runs, None);
            let mut color_pixels = 0;
            for run in &line.runs {
                assert_eq!(
                    run.font_id, direct,
                    "emoji must use the explicitly requested face"
                );
                for glyph in &run.glyphs {
                    assert!(
                        glyph.is_emoji && glyph.id.0 != 0,
                        "{text} must use the color path"
                    );
                    let params = gpui::RenderGlyphParams {
                        font_id: run.font_id,
                        glyph_id: glyph.id,
                        font_size: gpui::px(40.),
                        subpixel_variant: gpui::point(0, 0),
                        scale_factor: 1.,
                        is_emoji: true,
                        subpixel_rendering: false,
                        dilation: 0,
                    };
                    let bounds = backend.glyph_raster_bounds(&params).unwrap();
                    let (size, pixels) = backend.rasterize_glyph(&params, bounds).unwrap();
                    for (pixel_ix, pixel) in pixels.as_chunks::<4>().0.iter().enumerate() {
                        if pixel[3] != 0 && (pixel[0] != pixel[1] || pixel[1] != pixel[2]) {
                            color_pixels += 1;
                        }
                        let x = ix as u32 * 72 + pixel_ix as u32 % size.width.0 as u32;
                        let y = pixel_ix as u32 / size.width.0 as u32;
                        if x < preview.width() && y < preview.height() {
                            preview.put_pixel(
                                x,
                                y,
                                image::Rgba([pixel[2], pixel[1], pixel[0], pixel[3]]),
                            );
                        }
                    }
                }
            }
            assert!(color_pixels > 20, "{text} rendered without color artwork");
        }
        if let Some(path) = std::env::var_os("OXIDEZAP_EMOJI_PREVIEW") {
            preview.save(path).unwrap();
        }
    }

    /// The text around them is still Plex, which is the risk of a last-resort
    /// fallback that covers punctuation and digits of its own: a face added
    /// for emoji must not start answering for the Latin the page is written
    /// in.
    #[test]
    fn the_fetched_face_does_not_take_over_ordinary_text() {
        let plain = "Notes/Save 12:34";
        assert_eq!(
            glyphs(&a_page_with_its_fonts(), plain),
            glyphs(&a_page_with_downloaded_fonts(), plain),
            "the emoji face changed how ordinary text shapes"
        );
    }

    /// The name the page fetches is the name the bundle copies in. Nothing
    /// else connects the two: `web/index.html` names the file, trunk copies
    /// it flat, and this string is what asks for it back.
    #[test]
    fn the_page_asks_for_the_file_the_bundle_carries() {
        let index = include_str!("../../../../web/index.html");
        assert!(
            index.contains(EMOJI),
            "web/index.html no longer copies {EMOJI} into the bundle"
        );
    }

    /// Each file is a font, and each is the face its name claims: an empty or
    /// truncated asset loads as a database with nothing in it, which the two
    /// tests above would not notice as long as another bundled face was intact.
    #[test]
    fn every_bundled_face_is_a_font_on_its_own() {
        for (name, bytes) in BUNDLED {
            assert!(bytes.len() > 1024, "{name} is too small to be a font");
            let text_system = a_page_without_fonts();
            text_system
                .add_fonts(vec![Cow::Borrowed(*bytes)])
                .unwrap_or_else(|e| panic!("{name} did not load: {e}"));
            let family = if name.starts_with("GeistMono") {
                FONT_MONO
            } else if name.starts_with("Geist") {
                FONT_UI
            } else if name.starts_with("OxideZapFallback") {
                "OxideZap Fallback"
            } else if name.starts_with("Akatab") {
                "Akatab"
            } else if name.starts_with("Lilex") {
                "Lilex"
            } else {
                "IBM Plex Sans"
            };
            text_system.resolve_font(&gpui::font(family));
        }
    }
    #[test]
    fn downloaded_font_refreshes_cached_persian_and_preserves_context() {
        use gpui::PlatformTextSystem as _;
        #[derive(Default)]
        struct Sink(std::sync::Mutex<Vec<gpui::MissingGlyph>>);
        impl gpui::MissingGlyphSink for Sink {
            fn report(&self, glyphs: Vec<gpui::MissingGlyph>) {
                self.0.lock().unwrap().extend(glyphs);
            }
        }
        let sink = Arc::new(Sink::default());
        let backend = Arc::new(gpui_wgpu::CosmicTextSystem::new_without_system_fonts(
            WEB_SYSTEM_FONT,
        ));
        backend.set_missing_glyph_sink(Some(sink.clone()));
        let system = gpui::TextSystem::new(backend);
        // Load only non-Open-Sans bundled faces so Persian glyphs are initially
        // missing and we exercise the on-demand download refresh path.
        system
            .add_fonts(
                BUNDLED
                    .iter()
                    .filter(|(name, _)| !name.starts_with("OxideZapFallback"))
                    .map(|(_, b)| Cow::Borrowed(*b))
                    .collect(),
            )
            .unwrap();
        let window = gpui::WindowTextSystem::new(Arc::new(system));
        let text = "سلام فارسی";
        assert!(glyphs(&window, text).contains(&0));
        assert!(glyphs(&window, text).contains(&0));
        let runs = [gpui::TextRun {
            len: text.len(),
            font: gpui::font(".SystemUIFont"),
            ..Default::default()
        }];
        let wrapped_before = window
            .shape_text(
                text.into(),
                gpui::px(16.0),
                &runs,
                Some(gpui::px(60.0)),
                None,
            )
            .unwrap();
        assert!(
            wrapped_before
                .iter()
                .flat_map(|line| line.runs())
                .flat_map(|run| &run.glyphs)
                .any(|glyph| glyph.id.0 == 0)
        );
        let reported = sink
            .0
            .lock()
            .unwrap()
            .iter()
            .map(|g| g.grapheme().to_owned())
            .collect::<Vec<_>>();
        assert!(reported.iter().any(|g| g == "س"));
        window.add_fonts(vec![Cow::Borrowed(ARABIC_FACE)]).unwrap();
        let after = glyphs(&window, text);
        assert!(!after.is_empty() && after.iter().all(|g| *g != 0));
        let wrapped_after = window
            .shape_text(
                text.into(),
                gpui::px(16.0),
                &runs,
                Some(gpui::px(60.0)),
                None,
            )
            .unwrap();
        assert!(
            wrapped_after
                .iter()
                .flat_map(|line| line.runs())
                .flat_map(|run| &run.glyphs)
                .all(|glyph| glyph.id.0 != 0 && text.is_char_boundary(glyph.index))
        );
        println!("missing reports: {reported:?}; cached line after install: {after:?}");
        let joined = glyphs(&window, "سلام");
        let isolated = "سلام"
            .chars()
            .flat_map(|c| glyphs(&window, &c.to_string()))
            .collect::<Vec<_>>();
        println!("whole run {joined:?}; isolated letters {isolated:?}");
        assert_ne!(
            joined, isolated,
            "independent characters must not substitute contextual shaping"
        );
    }
}
