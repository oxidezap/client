/// Base UI, prose-fallback, and monospace families registered before the
/// first frame on both desktop and `wasm32-unknown-unknown`. Script fonts are
/// assets loaded by `on_demand`, never bytes embedded in the production WASM.
pub(crate) const BUNDLED: &[(&str, &[u8])] = &[
    (
        "Geist",
        include_bytes!("../../../assets/fonts/geist/Geist-Regular.ttf"),
    ),
    (
        "GeistMono",
        include_bytes!("../../../assets/fonts/geist/GeistMono-Regular.ttf"),
    ),
    (
        "OxideZapFallback",
        include_bytes!("../../../assets/fonts/open-sans/OxideZapFallback.ttf"),
    ),
    (
        "IBMPlexSans-Regular",
        include_bytes!("../../../assets/fonts/ibm-plex-sans/IBMPlexSans-Regular.ttf"),
    ),
    (
        "Lilex-Regular",
        include_bytes!("../../../assets/fonts/lilex/Lilex-Regular.ttf"),
    ),
];
