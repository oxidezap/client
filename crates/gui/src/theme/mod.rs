//! Product theme.
//!
//! The palette is registered once into gpui-component's `Theme` global, so
//! every surface — ours and the library's own controls — reads the same tokens
//! through `cx.theme()`. Rendering code must not name a colour directly: a
//! literal in a component is invisible to theme switching and drifts from the
//! rest of the UI the moment either side changes.
//!
//! A handful of roles have no equivalent in gpui-component's `ThemeColor`:
//! the ink for monospace metadata, the two message-bubble colours that encode
//! authorship, and the hues assigned to people. Those live in
//! [`ProductTheme`], reached through [`ActiveProductTheme::product`], and are
//! tokens in exactly the same sense — not an excuse for a literal.
//!
//! Values come from `~/.config/oxidezap/theme.json` layered over a named
//! preset and brightness mode; see [`config`]. Loading cannot fail, so a
//! hand-edited file can never leave the window unreadable.

mod apply;
pub mod config;
pub mod metrics;
pub mod palette;
pub mod tokens;

use gpui::{App, Global, Hsla, Pixels, Size, WindowAppearance, rgb};

pub use config::ThemeSettings;
pub use metrics::Metrics;
pub use palette::{Palette, Preset, Rgb, ThemeMode};
pub use tokens::ActiveTheme;

/// The product tokens that gpui-component's `Theme` has no field for, plus the
/// resolved scale and the provenance Settings needs to explain itself.
pub struct ProductTheme {
    pub palette: Palette,
    /// The scale in force: the base font the user asked for, fitted to the
    /// window. Everything drawn reads this one.
    pub metrics: Metrics,
    /// The base font as it is written in the file, before the window had a
    /// say. Settings shows and saves this — a scale the window imposed is not
    /// a preference to write back.
    base_font_size: f32,
    language: crate::i18n::Language,
    /// What the window's size did to that base. Kept so a theme reload — a
    /// palette edit, a font-size step — does not silently restore a design
    /// scale the screen has no room for.
    fit: f32,
    pub preset: Preset,
    pub mode: ThemeMode,
    overrides: config::ThemeOverrides,
    /// Live dark/light polarity reported by the OS/browser window.
    system_is_dark: bool,
    /// Whatever the config file asked for that could not be honoured. Empty
    /// when the file is absent or fully applied.
    pub problems: Vec<String>,
    /// Where the theme document is kept, or `None` when there is nowhere to
    /// keep one. A description rather than a path: on the web it is not one.
    pub location: Option<String>,
    /// The document's version when the current palette was read from it, so
    /// an edit made outside the app can be noticed without re-parsing every
    /// tick. Moved only by a read: an install of settings this process
    /// already had must carry the old version forward, or it claims to have
    /// read an edit it never looked at.
    pub loaded_at: Option<config::Revision>,
}

impl Global for ProductTheme {}

impl ProductTheme {
    fn from_settings(
        settings: ThemeSettings,
        fit: f32,
        metrics: Metrics,
        loaded_at: Option<config::Revision>,
        system_is_dark: bool,
    ) -> Self {
        let location = config::config_location();
        Self {
            metrics,
            base_font_size: settings.font_size,
            language: settings.language,
            fit,
            palette: settings.palette,
            preset: settings.preset,
            mode: settings.mode,
            overrides: settings.overrides,
            system_is_dark,
            problems: settings.problems,
            location,
            loaded_at,
        }
    }

    pub fn language(&self) -> crate::i18n::Language {
        self.language
    }

    /// Live OS/browser dark polarity observed by the window.
    pub fn system_is_dark(&self) -> bool {
        self.system_is_dark
    }

    /// Effective resolved dark polarity (`mode` resolved against `system_is_dark`).
    pub fn is_dark(&self) -> bool {
        self.mode.resolves_dark(self.system_is_dark)
    }

    /// The settings that produced this theme, for the Settings editor to show
    /// and write back.
    pub fn settings(&self) -> ThemeSettings {
        ThemeSettings {
            preset: self.preset,
            mode: self.mode,
            palette: self.palette,
            overrides: self.overrides.clone(),
            density: self.metrics.density(),
            font_size: self.base_font_size,
            language: self.language,
            problems: self.problems.clone(),
        }
    }

    /// A palette colour as gpui's colour type.
    pub fn hsla(&self, colour: Rgb) -> Hsla {
        rgb(colour.0).into()
    }

    /// Subtle divider / inner hairline border colour.
    pub fn border_subtle(&self) -> Hsla {
        self.hsla(self.palette.border_subtle)
    }

    /// Outermost navigation rail / mobile bottom bar surface.
    pub fn rail(&self) -> Hsla {
        self.hsla(self.palette.rail)
    }

    /// Interactive input field surface.
    pub fn input(&self) -> Hsla {
        self.hsla(self.palette.input)
    }

    /// Soft primary wash calibrated over `sidebar`.
    pub fn primary_soft(&self) -> Hsla {
        let ratio = if self.is_dark() { 0.16 } else { 0.11 };
        self.hsla(self.palette.sidebar.mix(self.palette.primary, ratio))
    }

    pub fn message_sent(&self) -> Hsla {
        self.hsla(self.palette.message_sent)
    }

    pub fn on_message_sent(&self) -> Hsla {
        self.hsla(self.palette.on_message_sent)
    }

    pub fn message_sent_meta(&self) -> Hsla {
        self.hsla(self.palette.message_sent_meta())
    }

    pub fn message_sent_link(&self) -> Hsla {
        self.hsla(self.palette.bubble_link(true))
    }

    pub fn message_received(&self) -> Hsla {
        self.hsla(self.palette.message_received)
    }

    pub fn on_message_received(&self) -> Hsla {
        self.hsla(self.palette.on_message_received)
    }

    pub fn message_received_meta(&self) -> Hsla {
        self.hsla(self.palette.message_received_meta())
    }

    pub fn message_received_link(&self) -> Hsla {
        self.hsla(self.palette.bubble_link(false))
    }

    pub fn bubble_quote_bg(&self, from_me: bool) -> Hsla {
        self.hsla(self.palette.bubble_quote_bg(from_me))
    }

    pub fn bubble_quote_speaker(&self, identity: &str, from_me: bool) -> Hsla {
        self.hsla(self.palette.bubble_quote_speaker(identity, from_me))
    }

    pub fn unread_badge(&self) -> Hsla {
        self.hsla(self.palette.unread_badge)
    }

    /// Verified channel/business badge colour derived from the active palette's `info` role.
    pub fn verified_badge(&self) -> Hsla {
        self.hsla(self.palette.info)
    }

    pub fn on_unread_badge(&self) -> Hsla {
        self.hsla(self.palette.on_unread_badge)
    }

    pub fn read_tick(&self) -> Hsla {
        self.hsla(self.palette.read_tick)
    }

    pub fn bubble_read_tick(&self, from_me: bool) -> Hsla {
        self.hsla(self.palette.bubble_read_tick(from_me))
    }

    pub fn online(&self) -> Hsla {
        self.hsla(self.palette.online)
    }

    /// The hue standing for an identity — a group sender, an avatar, a
    /// participant in a call grid.
    pub fn speaker(&self, identity: &str) -> Hsla {
        self.hsla(self.palette.speaker(identity))
    }

    /// Number of solid WhatsApp text-status background colours.
    pub fn status_bg_count(&self) -> usize {
        palette::STATUS_TEXT_BACKGROUNDS.len()
    }

    /// Solid text-status background colour by index (wrapped modulo count).
    pub fn status_bg(&self, index: usize) -> Hsla {
        let len = palette::STATUS_TEXT_BACKGROUNDS.len();
        self.hsla(palette::STATUS_TEXT_BACKGROUNDS[index % len])
    }

    /// Packed `0xFFRRGGBB` ARGB value matching a composer palette index.
    pub fn status_bg_argb(&self, index: usize) -> u32 {
        let len = palette::STATUS_TEXT_BACKGROUNDS.len();
        0xff00_0000 | palette::STATUS_TEXT_BACKGROUNDS[index % len].0
    }

    /// Convert a WhatsApp message's `background_argb` directly into `Hsla`.
    pub fn status_bg_from_argb(&self, argb: u32) -> Hsla {
        self.hsla(Rgb::new(argb & 0x00ff_ffff))
    }

    /// Deterministic text-status background colour for a message id.
    pub fn status_bg_for_id(&self, id: &str) -> Hsla {
        let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
        for byte in id.bytes() {
            hash ^= u64::from(byte);
            hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
        let len = palette::STATUS_TEXT_BACKGROUNDS.len();
        self.hsla(palette::STATUS_TEXT_BACKGROUNDS[(hash as usize) % len])
    }

    /// Foreground ink for text drawn on a solid text-status canvas.
    pub fn status_fg(&self) -> Hsla {
        self.hsla(palette::STATUS_TEXT_FG)
    }

    /// Full-window theater scrim behind the Status Viewer overlay.
    pub fn status_viewer_scrim(&self) -> Hsla {
        self.hsla(self.palette.scrim)
    }

    /// Close-friends accent colour (WhatsApp purple heart).
    pub fn status_close_friends_accent(&self) -> Hsla {
        self.hsla(palette::STATUS_CLOSE_FRIENDS_ACCENT)
    }

    /// Always-dark theater card background for media statuses.
    pub fn status_viewer_card_bg(&self) -> Hsla {
        self.hsla(palette::STATUS_VIEWER_CARD_BG)
    }

    /// Dark translucent header / caption / footer bar background inside the Status Viewer.
    pub fn status_viewer_bar_bg(&self) -> Hsla {
        self.hsla(palette::STATUS_VIEWER_BAR_BG)
    }

    /// Dark pill fill for the Status Viewer reply input and floating arrows.
    pub fn status_viewer_input_bg(&self) -> Hsla {
        self.hsla(palette::STATUS_VIEWER_INPUT_BG)
    }
}

/// Reading the product tokens off any context that can reach globals.
///
/// Deliberately mirrors gpui-component's `ActiveTheme` so a component reads
/// `cx.theme()` for the shared roles and `cx.product()` for ours, without
/// having to know which is which beyond the name.
pub trait ActiveProductTheme {
    fn product(&self) -> &ProductTheme;
}

impl ActiveProductTheme for App {
    fn product(&self) -> &ProductTheme {
        self.global::<ProductTheme>()
    }
}

/// Load `theme.json` and install it. Call once during startup, after
/// `gpui_component::init`.
pub fn init(cx: &mut App) {
    // Stamped before the read, not after: an edit that lands while the file
    // is being parsed then shows a newer time than this one and is picked up
    // by the next poll, where a stamp taken afterwards would have claimed to
    // have already read it.
    let loaded_at = config::revision();
    let system_is_dark = true;
    let settings = config::load_for_appearance(system_is_dark);
    for problem in &settings.problems {
        log::warn!("theme.json: {problem}");
    }
    install_resolved(settings, 1.0, loaded_at, system_is_dark, cx);
}

/// Synchronize the active theme with the live OS/browser window appearance.
///
/// Returns `true` when the resolved system dark polarity changed and the theme
/// was re-applied.
#[allow(
    dead_code,
    reason = "called by M3a main.rs and root.rs appearance hooks"
)]
pub fn sync_window_appearance(appearance: WindowAppearance, cx: &mut App) -> bool {
    let system_is_dark = matches!(
        appearance,
        WindowAppearance::Dark | WindowAppearance::VibrantDark
    );
    let current = cx.global::<ProductTheme>();
    if current.system_is_dark == system_is_dark {
        return false;
    }
    let (mut settings, fit, loaded_at) = (current.settings(), current.fit, current.loaded_at);
    settings.resolve_for_appearance(system_is_dark);
    install_resolved(settings, fit, loaded_at, system_is_dark, cx);
    true
}

/// Install a resolved theme, replacing whatever is active.
///
/// Used by startup, by the Settings editor, and by [`reload_if_changed`]. The
/// caller refreshes the window: the base font is the rem reference, so frames
/// already laid out against the previous one are stale.
pub fn install(mut settings: ThemeSettings, cx: &mut App) {
    for problem in &settings.problems {
        log::warn!("theme.json: {problem}");
    }
    let current = cx.global::<ProductTheme>();
    // Whatever the window last imposed, carried across. A palette edit is not
    // news about the screen's size, and reinstalling at full scale would put
    // a handheld back into a design it cannot fit until the next resize —
    // which, on a device whose window never resizes, is never.
    let fit = current.fit;
    // And so is the stamp: these settings came from memory — a preset picked
    // in the editor, a font size stepped — not from a read of the file. See
    // [`install_resolved`].
    let loaded_at = current.loaded_at;
    let system_is_dark = current.system_is_dark;
    settings.resolve_for_appearance(system_is_dark);
    install_resolved(settings, fit, loaded_at, system_is_dark, cx);
}

/// Fold a window's size into the design scale.
///
/// The one place a viewport reaches the theme. Called from the root's render
/// pass, because that is where the window's size is a fact rather than an
/// event, and it answers whether anything moved so the caller can refresh a
/// window whose frames were laid out against the previous scale.
pub fn fit_to_viewport(viewport: Size<Pixels>, cx: &mut App) -> bool {
    let fit = metrics::viewport_fit(viewport);
    let current = cx.global::<ProductTheme>();
    if (current.fit - fit).abs() < 0.025 {
        return false;
    }
    let (settings, loaded_at, system_is_dark) = (
        current.settings(),
        current.loaded_at,
        current.system_is_dark,
    );
    install_resolved(settings, fit, loaded_at, system_is_dark, cx);
    true
}

/// Install settings that are already resolved, at a known fit and under a
/// known stamp.
fn install_resolved(
    settings: ThemeSettings,
    fit: f32,
    loaded_at: Option<config::Revision>,
    system_is_dark: bool,
    cx: &mut App,
) {
    if crate::i18n::Language::current() != settings.language {
        settings.language.activate();
    }
    crate::platform::locale::apply(settings.language.code());
    let metrics = Metrics::new(settings.font_size * fit, settings.density);
    let is_dark = settings.mode.resolves_dark(system_is_dark);
    apply::apply(&settings, is_dark, metrics, cx);
    cx.set_global(ProductTheme::from_settings(
        settings,
        fit,
        metrics,
        loaded_at,
        system_is_dark,
    ));
}

/// Update the brightness mode (`Light` / `Dark` / `System`) live.
pub fn set_mode(mode: ThemeMode, cx: &mut App) {
    let mut settings = cx.global::<ProductTheme>().settings();
    if settings.mode == mode {
        return;
    }
    settings.mode = mode;
    install(settings, cx);
}

/// Update the active UI language (`English` / `Portuguese` / `Spanish`) live.
pub fn set_language(language: crate::i18n::Language, cx: &mut App) {
    let mut settings = cx.global::<ProductTheme>().settings();
    if settings.language == language {
        return;
    }
    settings.language = language;
    install(settings, cx);
}

/// Whether there is a `theme.json` worth polling at all.
///
/// No file means nothing can change, and the poll can stop.
pub fn watches_a_file(cx: &App) -> bool {
    cx.global::<ProductTheme>().location.is_some()
}

/// Reinstall the theme if the file changed on disk since it was last read.
///
/// Returns whether the theme was replaced, so the caller knows to refresh.
pub fn reload_if_changed(cx: &mut App) -> bool {
    if cx.global::<ProductTheme>().location.is_none() {
        return false;
    }
    let modified = config::revision();
    if modified == cx.global::<ProductTheme>().loaded_at {
        return false;
    }
    let current = cx.global::<ProductTheme>();
    let fit = current.fit;
    let system_is_dark = current.system_is_dark;
    let settings = config::load_for_appearance(system_is_dark);
    for problem in &settings.problems {
        log::warn!("theme.json: {problem}");
    }
    install_resolved(settings, fit, modified, system_is_dark, cx);
    true
}
