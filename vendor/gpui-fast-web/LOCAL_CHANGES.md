# Canvas readback and emoji fallback

Source: `gpui-fast-web` 0.1.25 from crates.io, SHA-256
`211590ebcf4bf3d81fe6dcab6fb7dc94ab17d6689d7a30fa83bf08e6c611d7bf`.
The Apache-2.0 license and published manifest are retained. The crate-local
lockfile is omitted because the root lockfile resolves this dependency.

In `src/canvas_text.rs`, with
`web_sys_unstable_apis`, web-sys 0.3.108 takes integer coordinates and sizes
for `OffscreenCanvasRenderingContext2d::get_image_data`. The published backend
passes floats and fails to compile for our web target. Convert the unsigned
sizes with checked `try_into` and pass integer origins.

The browser cache in `src/glyph_cache.rs` exposes slot zero as glyph ID
one. This reserves ID zero for a missing glyph while keeping internal
storage contiguous.

`src/text_system.rs` checks color coverage before replacing a missing glyph.
Canvas can measure a missing-character box and assign one synthetic ID
to several separately painted symbols. The probe requires visible color
within one emoji cell. For sequences it compares the pixels to the base
character and checks whether breaking a joiner or flag widens the result.
Ambiguous or monochrome output leaves the original glyphs available to the
application's fallback loader. The probe caches its decision by Canvas glyph
ID, which already identifies the font and presentation.

When updating GPUI, check all three files against upstream. Remove the patch
when the published backend supports the binding, reserves zero or distinguishes
Canvas glyph IDs, and checks emoji coverage. Run the workspace
`canvas_emoji` integration test and a shared-memory GUI build. The test uses
the vendored backend with deterministic Canvas measurements and pixels.

## Touch long-press is a secondary press, not page selection

`src/events.rs` cancels the browser's touch defaults on the canvas
(`touchstart`/`touchmove`/`touchend`, non-passive) and `contextmenu` /
`selectstart` on the document (the IME mirror exempt), because
cancelling `pointerdown` alone left Android/iOS long-press selecting
the page instead of reaching GPUI. A stationary touch held past the
long-press duration — or one the browser fired `contextmenu` for —
releases as `TouchPhase::Cancelled`, so an unclaimed long-press can
never synthesize a primary click; pans still end normally. The IME
mirror (`src/ime_mirror.rs`) is `pointer-events: none` so a press
cannot land on it. When updating GPUI, check whether upstream web
input already suppresses browser selection/callout and long-hold tap
synthesis before dropping this.
