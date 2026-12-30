//! `theme.json`: the palette as data rather than code.
//!
//! The file is a set of overrides on top of a named preset and brightness mode,
//! never a whole palette. That is what makes it safe to hand-edit: a key the
//! user deletes, misspells or fills with nonsense falls back to the preset
//! instead of leaving a role undefined, so no edit can produce an unreadable
//! window.
//!
//! Loading therefore never fails. [`load`] always returns a usable
//! [`ThemeSettings`]; everything it could not honour comes back alongside it in
//! [`ThemeSettings::problems`] for Settings to show.

use crate::platform::prefs;
use std::collections::BTreeMap;

pub use prefs::Revision;

use serde::{Deserialize, Serialize};

use super::metrics::Density;
use super::palette::{Palette, Preset, Rgb, ThemeMode};

/// Base font size in logical pixels, which `Root` turns into the window's
/// `rem` — so this is the application's zoom control, not just body type.
/// Set 25% above the 16px reference so the whole app breathes cleanly across
/// displays while `viewport_fit` scales down automatically on smaller viewports.
pub const DEFAULT_FONT_SIZE: f32 = 20.0;
/// Bounds on the base font. Below the floor the 1px hairlines and focus rings
/// stop resolving; above the ceiling a 1200px window can no longer show both
/// panes.
pub const MIN_FONT_SIZE: f32 = 11.0;
pub const MAX_FONT_SIZE: f32 = 24.0;

/// The file exactly as it is written on disk.
///
/// Every field is optional so that a two-line file is as valid as a complete
/// one. `deny_unknown_fields` is deliberate at this level: a misspelled
/// *section* is worth reporting, where a misspelled colour inside `colors` is
/// handled per key so one typo cannot discard the rest.
#[derive(Debug, Default, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct ThemeFile {
    /// Preset to start from. Omitted means the product default (`"geist"`).
    pub preset: Option<String>,
    /// The preset's name before it was renamed from `extends`:
    /// every document written before the rename carries it, so
    /// it is still read (and never written back) instead of
    /// failing the whole document and discarding the language,
    /// font size, density and colours alongside it. When both
    /// are present, `preset` wins.
    #[serde(default, skip_serializing)]
    pub extends: Option<String>,
    /// Defaults to the legacy preset’s brightness when specified, otherwise `"system"`.
    pub mode: Option<String>,
    /// `compact` or `comfortable`.
    pub density: Option<String>,
    /// Base font size in pixels; the whole rem scale follows it.
    pub font_size: Option<f32>,
    /// UI language tag. Missing or unsupported tags use English.
    pub language: Option<String>,
    /// Colour roles to override, by the names in [`PALETTE_KEYS`].
    pub colors: BTreeMap<String, String>,
    /// Messaging-specific colours, addressed separately from general UI roles.
    pub brand: BTreeMap<String, String>,
}

/// Validated user overrides preserved across OS/window light-dark transitions.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ThemeOverrides {
    pub colors: BTreeMap<String, Rgb>,
    pub brand: BTreeMap<String, Rgb>,
}

impl ThemeOverrides {
    pub fn is_empty(&self) -> bool {
        self.colors.is_empty() && self.brand.is_empty()
    }
}

/// A resolved, always-valid theme.
#[derive(Debug, Clone)]
pub struct ThemeSettings {
    pub preset: Preset,
    pub mode: ThemeMode,
    pub palette: Palette,
    pub overrides: ThemeOverrides,
    pub density: Density,
    pub font_size: f32,
    pub language: crate::i18n::Language,
    /// What the file asked for that could not be honoured, in the order the
    /// keys appear. Empty means the file was fully applied — or absent.
    pub problems: Vec<String>,
}

impl Default for ThemeSettings {
    fn default() -> Self {
        let preset = Preset::default();
        let mode = ThemeMode::default();
        Self {
            preset,
            mode,
            palette: preset.palette(mode.resolves_dark(true)),
            overrides: ThemeOverrides::default(),
            density: Density::default(),
            font_size: DEFAULT_FONT_SIZE,
            language: crate::i18n::Language::default(),
            problems: Vec::new(),
        }
    }
}

pub(crate) fn legacy_mode(name: Option<&str>) -> Option<ThemeMode> {
    match name {
        Some("tokyo-night" | "tokyo-night-storm") => Some(ThemeMode::Dark),
        Some("tokyo-night-light") => Some(ThemeMode::Light),
        _ => None,
    }
}

impl ThemeSettings {
    /// Resolve a parsed file assuming a dark window ground.
    #[allow(
        dead_code,
        reason = "used by pure tests and callers without window polarity"
    )]
    pub fn resolve(file: &ThemeFile) -> Self {
        Self::resolve_with_appearance(file, true)
    }

    /// Resolve a parsed file against the live OS/window dark polarity,
    /// reporting whatever it could not apply.
    pub fn resolve_with_appearance(file: &ThemeFile, system_is_dark: bool) -> Self {
        let mut problems = Vec::new();

        // Before brightness was independent, the extends value encoded it.
        let legacy = file.extends.as_deref().filter(|_| file.preset.is_none());
        let preset = match file.preset.as_deref().or(legacy) {
            Some("tokyo-night-light") if legacy.is_some() => Preset::TokyoNight,
            None => Preset::default(),
            Some(name) => match name.parse::<Preset>() {
                Ok(preset) => preset,
                Err(err) => {
                    problems.push(err.to_string());
                    Preset::default()
                }
            },
        };

        let mode = match file.mode.as_deref() {
            None => legacy_mode(legacy).unwrap_or_default(),
            Some(name) => match name.parse::<ThemeMode>() {
                Ok(mode) => mode,
                Err(err) => {
                    problems.push(err.to_string());
                    ThemeMode::default()
                }
            },
        };

        let overrides = ThemeOverrides {
            colors: parse_overrides(&file.colors, PALETTE_KEYS, "colors", &mut problems),
            brand: parse_overrides(&file.brand, BRAND_KEYS, "brand", &mut problems),
        };

        let density = match file.density.as_deref() {
            None => Density::default(),
            Some(name) => match name.parse::<Density>() {
                Ok(density) => density,
                Err(err) => {
                    problems.push(err.to_string());
                    Density::default()
                }
            },
        };

        let font_size = match file.font_size {
            None => DEFAULT_FONT_SIZE,
            Some(size) if size.is_finite() && (MIN_FONT_SIZE..=MAX_FONT_SIZE).contains(&size) => {
                size
            }
            Some(size) => {
                problems.push(format!(
                    "font_size {size} is outside {MIN_FONT_SIZE}–{MAX_FONT_SIZE}; using {DEFAULT_FONT_SIZE}"
                ));
                DEFAULT_FONT_SIZE
            }
        };

        let mut settings = Self {
            preset,
            mode,
            palette: preset.palette(mode.resolves_dark(system_is_dark)),
            overrides,
            density,
            font_size,
            language: file
                .language
                .as_deref()
                .map(crate::i18n::Language::parse)
                .unwrap_or_default(),
            problems,
        };
        settings.resolve_for_appearance(system_is_dark);
        settings
    }

    /// Re-resolve [`Self::palette`] from `preset` + `mode` + `overrides` for
    /// the current OS/window dark polarity, auto-resolving paired `on_*` inks
    /// whenever a fill is overridden without an explicit `on_*` override.
    pub fn resolve_for_appearance(&mut self, system_is_dark: bool) {
        let is_dark = self.mode.resolves_dark(system_is_dark);
        let mut palette = self.preset.palette(is_dark);

        apply_parsed_overrides(&mut palette, &self.overrides.colors, PALETTE_KEYS);
        apply_parsed_overrides(&mut palette, &self.overrides.brand, BRAND_KEYS);

        if self.overrides.colors.contains_key("primary")
            && !self.overrides.colors.contains_key("on_primary")
        {
            palette.on_primary = palette.on(palette.primary);
        }
        if self.overrides.brand.contains_key("message_sent")
            && !self.overrides.brand.contains_key("on_message_sent")
        {
            palette.on_message_sent = palette.on(palette.message_sent);
        }
        if self.overrides.brand.contains_key("message_received")
            && !self.overrides.brand.contains_key("on_message_received")
        {
            palette.on_message_received = palette.on(palette.message_received);
        }
        if self.overrides.brand.contains_key("unread_badge")
            && !self.overrides.brand.contains_key("on_unread_badge")
        {
            palette.on_unread_badge = palette.on(palette.unread_badge);
        }

        self.palette = palette;
    }

    /// The file that would reproduce these settings, written as overrides on
    /// the preset and mode so only real departures from them are recorded.
    pub fn to_file(&self) -> ThemeFile {
        let serialize_map = |map: &BTreeMap<String, Rgb>| -> BTreeMap<String, String> {
            map.iter()
                .map(|(name, value)| (name.clone(), value.to_string()))
                .collect()
        };

        ThemeFile {
            preset: Some(self.preset.id().to_string()),
            extends: None,
            mode: Some(self.mode.id().to_string()),
            density: Some(self.density.id().to_string()),
            font_size: Some(self.font_size),
            language: Some(self.language.code().to_string()),
            colors: serialize_map(&self.overrides.colors),
            brand: serialize_map(&self.overrides.brand),
        }
    }
}

/// One writable colour role, so the key list, the override pass and the
/// read-back all derive from one table and cannot drift.
pub struct PaletteKey {
    pub name: &'static str,
    #[cfg_attr(
        not(test),
        expect(dead_code, reason = "read by every_key_in_the_table_is_writable test")
    )]
    get: fn(&Palette) -> Rgb,
    set: fn(&mut Palette, Rgb),
}

macro_rules! palette_keys {
    ($($name:literal => $field:ident),* $(,)?) => {
        &[$(PaletteKey {
            name: $name,
            get: |palette| palette.$field,
            set: |palette, value| palette.$field = value,
        }),*]
    };
}

/// Semantic roles, in the order Settings lists them.
pub const PALETTE_KEYS: &[PaletteKey] = palette_keys![
    "rail" => rail,
    "background" => background,
    "sidebar" => sidebar,
    "secondary" => secondary,
    "input" => input,
    "elevated" => elevated,
    "foreground" => foreground,
    "muted_foreground" => muted_foreground,
    "subtle_foreground" => subtle_foreground,
    "faint_foreground" => faint_foreground,
    "border" => border,
    "border_subtle" => border_subtle,
    "list_hover" => list_hover,
    "list_active" => list_active,
    "primary" => primary,
    "primary_strong" => primary_strong,
    "on_primary" => on_primary,
    "ring" => ring,
    "danger" => danger,
    "warning" => warning,
    "success" => success,
    "info" => info,
    "online" => online,
    "scrim" => scrim,
    "on_scrim" => on_scrim,
];

/// Authorship & messaging colours, addressed under `brand` rather than `colors`.
pub const BRAND_KEYS: &[PaletteKey] = palette_keys![
    "message_sent" => message_sent,
    "on_message_sent" => on_message_sent,
    "message_received" => message_received,
    "on_message_received" => on_message_received,
    "unread_badge" => unread_badge,
    "on_unread_badge" => on_unread_badge,
    "read_tick" => read_tick,
];

fn parse_overrides(
    overrides: &BTreeMap<String, String>,
    keys: &[PaletteKey],
    section: &str,
    problems: &mut Vec<String>,
) -> BTreeMap<String, Rgb> {
    let mut parsed = BTreeMap::new();
    for (name, raw) in overrides {
        let Some(_) = keys.iter().find(|key| key.name == name) else {
            problems.push(format!("{section}.{name} is not a known colour role"));
            continue;
        };
        match raw.parse::<Rgb>() {
            Ok(colour) => {
                parsed.insert(name.clone(), colour);
            }
            Err(err) => problems.push(format!("{section}.{name}: {err}")),
        }
    }
    parsed
}

fn apply_parsed_overrides(
    palette: &mut Palette,
    overrides: &BTreeMap<String, Rgb>,
    keys: &[PaletteKey],
) {
    for (name, &colour) in overrides {
        if let Some(key) = keys.iter().find(|key| key.name == name) {
            (key.set)(palette, colour);
        }
    }
}

/// Where the theme document is kept, in words a person can act on.
///
/// `None` means there is nowhere to keep one, which is not an error: the
/// product default applies and Settings reports the theme as unavailable
/// rather than offering to edit something that cannot exist.
pub fn config_location() -> Option<String> {
    prefs::location()
}

/// Read and resolve the theme document. A missing one is the default; an
/// unreadable or malformed one is the default plus a problem to show.
pub fn load() -> ThemeSettings {
    load_for_appearance(true)
}

/// Read and resolve the theme document against the live window polarity.
pub fn load_for_appearance(system_is_dark: bool) -> ThemeSettings {
    match prefs::read() {
        Ok(Some(raw)) => parse_for_appearance(&raw, system_is_dark),
        Ok(None) => {
            let mut settings = ThemeSettings::default();
            settings.resolve_for_appearance(system_is_dark);
            settings
        }
        Err(problem) => {
            let mut settings = ThemeSettings {
                problems: vec![problem],
                ..ThemeSettings::default()
            };
            settings.resolve_for_appearance(system_is_dark);
            settings
        }
    }
}

/// Resolve theme text assuming a dark ground.
#[allow(dead_code, reason = "used by tests and standalone validators")]
pub fn parse(raw: &str) -> ThemeSettings {
    parse_for_appearance(raw, true)
}

/// Resolve theme text against `system_is_dark`, so hot-reload validates
/// against the live window polarity.
pub fn parse_for_appearance(raw: &str, system_is_dark: bool) -> ThemeSettings {
    match serde_json::from_str::<ThemeFile>(raw) {
        Ok(file) => ThemeSettings::resolve_with_appearance(&file, system_is_dark),
        Err(err) => {
            let mut settings = ThemeSettings {
                problems: vec![format!("line {}: {}", err.line(), err)],
                ..ThemeSettings::default()
            };
            settings.resolve_for_appearance(system_is_dark);
            settings
        }
    }
}

/// Write settings back, wherever they are kept.
///
/// Returns where they landed, for the message that says so.
///
/// # Errors
///
/// Nowhere to keep them, or keeping them failed.
pub fn save(settings: &ThemeSettings) -> Result<String, String> {
    let mut json = serde_json::to_string_pretty(&settings.to_file())
        .map_err(|err| format!("this theme cannot be written: {err}"))?;
    json.push('\n');
    prefs::write(&json)?;
    Ok(prefs::location().unwrap_or_else(|| "the theme store".to_string()))
}

/// The theme as it would be written, for showing rather than saving.
pub fn preview(settings: &ThemeSettings) -> String {
    serde_json::to_string_pretty(&settings.to_file())
        .unwrap_or_else(|err| format!("// this theme cannot be written: {err}"))
}

/// The document's current version, used to notice an edit made outside the
/// app. Compared, never interpreted — see [`prefs::Revision`].
pub fn revision() -> Option<prefs::Revision> {
    prefs::revision()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::theme::palette::{EMERALD_DARK, EMERALD_LIGHT, GEIST_DARK};

    fn resolve(raw: &str) -> ThemeSettings {
        parse(raw)
    }

    #[test]
    fn old_and_unsupported_language_preferences_fall_back_to_english() {
        use crate::i18n::Language;
        for raw in [r#"{}"#, r#"{"language":"fr","font_size":18}"#] {
            let settings = resolve(raw);
            assert_eq!(settings.language, Language::English);
            assert!(settings.problems.is_empty());
        }
        let settings = resolve(r#"{"language":"pt-BR","font_size":18}"#);
        assert_eq!(settings.language, Language::Portuguese);
        assert_eq!(settings.font_size, 18.0);
        let saved = serde_json::to_string(&settings.to_file()).unwrap();
        assert_eq!(parse(&saved).language, Language::Portuguese);
    }

    #[test]
    fn legacy_tokyo_night_keeps_the_selected_colors_and_language() {
        let settings = parse_for_appearance(
            r##"{
            "extends":"tokyo-night",
            "colors":{"background":"#1d1f1f","sidebar":"#161717"},
            "brand":{"message_sent":"#144d37"},
            "density":"compact","font_size":18.0,"language":"pt"
        }"##,
            false,
        );
        assert!(settings.problems.is_empty(), "{:?}", settings.problems);
        assert_eq!(settings.palette.background, Rgb(0x1d1f1f));
        assert_eq!(settings.palette.sidebar, Rgb(0x161717));
        assert_eq!(settings.palette.message_sent, Rgb(0x144d37));
        assert_eq!(settings.language.code(), "pt");
        assert_eq!(settings.font_size, 18.);
        assert_eq!(settings.density, Density::Compact);
        assert!(settings.mode.resolves_dark(false));
    }

    #[test]
    fn old_theme_names_preserve_brightness_unless_overridden() {
        for (name, preset, mode) in [
            ("tokyo-night", Preset::TokyoNight, ThemeMode::Dark),
            (
                "tokyo-night-storm",
                Preset::TokyoNightStorm,
                ThemeMode::Dark,
            ),
            ("tokyo-night-light", Preset::TokyoNight, ThemeMode::Light),
        ] {
            let raw = serde_json::json!({"extends": name}).to_string();
            let settings = resolve(&raw);
            assert!(settings.problems.is_empty());
            assert_eq!((settings.preset, settings.mode), (preset, mode));
            let saved = serde_json::to_string(&settings.to_file()).unwrap();
            assert_eq!(resolve(&saved).palette, settings.palette);
            let explicit = serde_json::json!({"extends": name, "mode":"system"}).to_string();
            assert_eq!(resolve(&explicit).mode, ThemeMode::System);
        }
    }

    #[test]
    fn a_document_from_before_the_preset_rename_still_loads() {
        // Every document written before `extends` became
        // `preset` carries the old field: it must migrate,
        // keeping the rest of the settings, not fail whole
        // and reset language, font size, density and colours.
        let settings = resolve(
            r##"{
                "extends": "fluent-cobalt",
                "mode": "dark",
                "density": "compact",
                "font_size": 18,
                "language": "pt-BR",
                "colors": { "primary": "#00a884" }
            }"##,
        );
        assert!(settings.problems.is_empty(), "{:?}", settings.problems);
        assert_eq!(settings.preset, Preset::FluentCobalt);
        assert_eq!(settings.density, Density::Compact);
        assert_eq!(settings.font_size, 18.0);
        assert_eq!(settings.language, crate::i18n::Language::Portuguese);
        assert_eq!(settings.palette.primary, Rgb(0x00a884));

        // An old preset that no longer exists falls back on
        // its own; the neighbours still apply. When both
        // spellings are present the new one wins, and writing
        // back never resurrects the old field.
        let settings = resolve(r##"{ "extends": "dracula", "font_size": 18 }"##);
        assert_eq!(settings.preset, Preset::Geist);
        assert_eq!(settings.font_size, 18.0);
        assert_eq!(settings.problems.len(), 1);
        let settings = resolve(r##"{ "extends": "dracula", "preset": "fluent-cobalt" }"##);
        assert!(settings.problems.is_empty(), "{:?}", settings.problems);
        assert_eq!(settings.preset, Preset::FluentCobalt);
        let written = serde_json::to_string(&settings.to_file()).unwrap();
        assert!(!written.contains("extends"), "{written}");
    }

    #[test]
    fn nothing_configured_is_the_product_default() {
        let settings = ThemeSettings::default();
        assert_eq!(settings.preset, Preset::Geist);
        assert_eq!(settings.mode, ThemeMode::System);
        assert_eq!(settings.palette, GEIST_DARK);
        assert!(settings.overrides.is_empty());
        assert!(settings.problems.is_empty(), "absence is not a problem");
    }

    #[test]
    fn applies_the_documented_example() {
        let settings = resolve(
            r##"{
                "preset": "emerald",
                "mode": "dark",
                "density": "comfortable",
                "font_size": 16.0,
                "language": "en",
                "colors": {
                    "primary": "#00a884",
                    "background": "#070c10",
                    "border_subtle": "#151f26"
                },
                "brand": {
                    "message_sent": "#004538",
                    "on_message_sent": "#e9edef",
                    "unread_badge": "#00a884"
                }
            }"##,
        );
        assert!(settings.problems.is_empty(), "{:?}", settings.problems);
        assert_eq!(settings.preset, Preset::Emerald);
        assert_eq!(settings.mode, ThemeMode::Dark);
        assert_eq!(settings.palette.primary, Rgb(0x00a884));
        assert_eq!(settings.palette.message_sent, Rgb(0x004538));
        assert_eq!(settings.palette.on_message_sent, Rgb(0xe9edef));
        assert_eq!(settings.density, Density::Comfortable);
    }

    #[test]
    fn missing_keys_fall_back_to_the_preset_and_polarity() {
        let dark = parse_for_appearance(r##"{ "preset": "fluent-cobalt" }"##, true);
        assert_eq!(dark.palette, Preset::FluentCobalt.palette(true));

        let light = parse_for_appearance(r##"{ "preset": "fluent-cobalt" }"##, false);
        assert_eq!(light.palette, Preset::FluentCobalt.palette(false));
    }

    #[test]
    fn system_mode_switches_polarity_while_preserving_overrides() {
        let mut settings = parse_for_appearance(
            r##"{
                "preset": "emerald",
                "mode": "system",
                "colors": { "ring": "#ff8800" },
                "brand": { "read_tick": "#00bbff" }
            }"##,
            true,
        );
        assert_eq!(settings.palette.background, EMERALD_DARK.background);
        assert_eq!(settings.palette.ring, Rgb(0xff8800));
        assert_eq!(settings.palette.read_tick, Rgb(0x00bbff));

        settings.resolve_for_appearance(false);
        assert_eq!(settings.palette.background, EMERALD_LIGHT.background);
        assert_eq!(settings.palette.ring, Rgb(0xff8800));
        assert_eq!(settings.palette.read_tick, Rgb(0x00bbff));
    }

    #[test]
    fn on_tokens_auto_resolve_when_fill_is_overridden_without_explicit_on() {
        let auto = parse_for_appearance(
            r##"{
                "preset": "emerald",
                "mode": "light",
                "colors": { "primary": "#f5f5f5" },
                "brand": {
                    "message_sent": "#111111",
                    "message_received": "#101820",
                    "unread_badge": "#fafafa"
                }
            }"##,
            false,
        );
        assert!(auto.problems.is_empty());
        assert!(Palette::contrast(auto.palette.on_primary, auto.palette.primary) >= 4.5);
        assert!(Palette::contrast(auto.palette.on_message_sent, auto.palette.message_sent) >= 4.5);
        assert!(
            Palette::contrast(
                auto.palette.on_message_received,
                auto.palette.message_received
            ) >= 4.5
        );
        assert!(Palette::contrast(auto.palette.on_unread_badge, auto.palette.unread_badge) >= 4.5);

        let explicit = parse_for_appearance(
            r##"{
                "preset": "emerald",
                "mode": "light",
                "colors": { "primary": "#111111", "on_primary": "#fde047" },
                "brand": { "message_sent": "#111111", "on_message_sent": "#a7f3d0" }
            }"##,
            false,
        );
        assert_eq!(explicit.palette.on_primary, Rgb(0xfde047));
        assert_eq!(explicit.palette.on_message_sent, Rgb(0xa7f3d0));
    }

    #[test]
    fn a_bad_colour_does_not_discard_its_neighbours() {
        let settings =
            resolve(r##"{ "colors": { "primary": "not a colour", "danger": "#ff0000" } }"##);
        assert_eq!(settings.palette.danger, Rgb(0xff0000));
        assert_eq!(
            settings.palette.primary, GEIST_DARK.primary,
            "the unparseable key falls back rather than blanking the role"
        );
        assert_eq!(settings.problems.len(), 1);
    }

    #[test]
    fn unknown_role_is_reported_not_fatal() {
        let settings = resolve(r##"{ "colors": { "bakcground": "#000000" } }"##);
        assert_eq!(settings.palette, GEIST_DARK);
        assert!(settings.problems[0].contains("bakcground"));
    }

    #[test]
    fn malformed_json_still_yields_a_usable_theme() {
        let settings = resolve("{ this is not json");
        assert_eq!(settings.palette, GEIST_DARK);
        assert_eq!(settings.problems.len(), 1);
    }

    #[test]
    fn unknown_preset_and_mode_fall_back_and_are_reported() {
        let settings = resolve(r##"{ "preset": "dracula", "mode": "sepia" }"##);
        assert_eq!(settings.preset, Preset::Geist);
        assert_eq!(settings.mode, ThemeMode::System);
        assert_eq!(settings.problems.len(), 2);
        assert!(settings.problems[0].contains("dracula"));
        assert!(settings.problems[1].contains("sepia"));
    }

    #[test]
    fn font_size_outside_its_bounds_is_refused() {
        let settings = resolve(r##"{ "font_size": 96 }"##);
        assert_eq!(settings.font_size, DEFAULT_FONT_SIZE);
        assert_eq!(settings.problems.len(), 1);
    }

    #[test]
    fn settings_round_trip_through_the_file() {
        let mut settings = ThemeSettings {
            preset: Preset::MidnightOled,
            mode: ThemeMode::Light,
            palette: Preset::MidnightOled.palette(false),
            overrides: ThemeOverrides {
                colors: BTreeMap::from([("ring".to_string(), Rgb(0xff00ff))]),
                brand: BTreeMap::from([("read_tick".to_string(), Rgb(0x112233))]),
            },
            density: Density::Compact,
            font_size: 18.0,
            language: crate::i18n::Language::Portuguese,
            problems: Vec::new(),
        };
        settings.resolve_for_appearance(true);

        let json = serde_json::to_string(&settings.to_file()).unwrap();
        let reloaded = parse_for_appearance(&json, true);

        assert!(reloaded.problems.is_empty(), "{:?}", reloaded.problems);
        assert_eq!(reloaded.preset, settings.preset);
        assert_eq!(reloaded.mode, settings.mode);
        assert_eq!(reloaded.overrides, settings.overrides);
        assert_eq!(reloaded.palette, settings.palette);
        assert_eq!(reloaded.density, settings.density);
        assert_eq!(reloaded.font_size, settings.font_size);
        assert_eq!(reloaded.language, settings.language);
    }

    #[test]
    fn only_real_departures_from_the_preset_are_written() {
        let settings = ThemeSettings::default();
        let file = settings.to_file();
        assert!(
            file.colors.is_empty() && file.brand.is_empty(),
            "an untouched preset should not be spelled out key by key"
        );
    }

    #[test]
    fn the_viewers_ground_can_be_moved_by_hand() {
        let settings =
            resolve(r##"{"preset":"emerald","colors":{"scrim":"#101010","on_scrim":"#f0f0f0"}}"##);
        assert_eq!(settings.problems, Vec::<String>::new());
        assert_eq!(settings.palette.scrim, Rgb(0x101010));
        assert_eq!(settings.palette.on_scrim, Rgb(0xf0f0f0));

        let written = settings.to_file();
        assert_eq!(
            written.colors.get("scrim").map(String::as_str),
            Some("#101010")
        );
    }

    #[test]
    fn every_key_in_the_table_is_writable() {
        for key in PALETTE_KEYS.iter().chain(BRAND_KEYS) {
            let mut palette = EMERALD_DARK;
            (key.set)(&mut palette, Rgb(0x123456));
            assert_eq!((key.get)(&palette), Rgb(0x123456), "{}", key.name);
        }
    }
}
