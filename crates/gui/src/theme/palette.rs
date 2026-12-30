//! The product palette, brightness modes, and built-in presets.
//!
//! A [`Palette`] is the complete set of colour roles the product draws with,
//! held as plain sRGB values so it can be read from and written back to
//! `theme.json`. Nothing here decides *where* a colour is used — that is
//! [`super::apply`]'s job, which projects a palette onto gpui-component's
//! `Theme` plus the product-only roles in [`super::ProductTheme`].
//!
//! Presets are the fallback floor: a palette is always a preset + [`ThemeMode`]
//! with zero or more overrides on top, so a missing or malformed key can never
//! leave a role undefined.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// An sRGB colour as it appears in `theme.json`.
///
/// Kept as a `u32` rather than an `Hsla` so a round trip through the config
/// file returns the same string the user typed. Conversion to gpui's `Hsla`
/// happens once, at apply time.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rgb(pub u32);

impl Rgb {
    pub const fn new(value: u32) -> Self {
        Self(value)
    }

    /// Blend towards `other` by `t` in `0.0..=1.0`, per channel.
    ///
    /// Used to derive the handful of roles that are a fixed relationship to
    /// another role rather than an independent design decision (a hover state,
    /// a translucent-looking tint over a known background, bubble metadata).
    pub fn mix(self, other: Self, t: f32) -> Self {
        let t = t.clamp(0.0, 1.0);
        let channel = |shift: u32| {
            let a = ((self.0 >> shift) & 0xff) as f32;
            let b = ((other.0 >> shift) & 0xff) as f32;
            (a + (b - a) * t).round().clamp(0.0, 255.0) as u32
        };
        Self((channel(16) << 16) | (channel(8) << 8) | channel(0))
    }

    /// Relative luminance per WCAG 2.1, used to pick a readable foreground.
    pub fn luminance(self) -> f32 {
        let channel = |shift: u32| {
            let c = (((self.0 >> shift) & 0xff) as f32) / 255.0;
            if c <= 0.039_28 {
                c / 12.92
            } else {
                ((c + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * channel(16) + 0.7152 * channel(8) + 0.0722 * channel(0)
    }
}

impl fmt::Display for Rgb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "#{:06x}", self.0 & 0x00ff_ffff)
    }
}

/// Rejects anything that is not `#rgb` or `#rrggbb`, so a typo falls back to
/// the preset value instead of silently rendering black.
impl FromStr for Rgb {
    type Err = ParseColorError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let hex = s.strip_prefix('#').ok_or(ParseColorError)?;
        let value = u32::from_str_radix(hex, 16).map_err(|_| ParseColorError)?;
        match hex.len() {
            // #rgb expands each nibble, matching CSS.
            3 => {
                let expand = |nibble: u32| (nibble << 4) | nibble;
                Ok(Self(
                    (expand((value >> 8) & 0xf) << 16)
                        | (expand((value >> 4) & 0xf) << 8)
                        | expand(value & 0xf),
                ))
            }
            6 => Ok(Self(value)),
            _ => Err(ParseColorError),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ParseColorError;

impl fmt::Display for ParseColorError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("expected a colour like \"#7aa2f7\" or \"#7af\"")
    }
}

impl std::error::Error for ParseColorError {}

impl Serialize for Rgb {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_string())
    }
}

impl<'de> Deserialize<'de> for Rgb {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        raw.parse().map_err(serde::de::Error::custom)
    }
}

/// Brightness preference — defaults to [`ThemeMode::System`] matching the OS/browser.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn id(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::System => crate::tr!(ThemeModeSystem),
            Self::Light => crate::tr!(ThemeModeLight),
            Self::Dark => crate::tr!(ThemeModeDark),
        }
    }

    pub fn resolves_dark(self, window_is_dark: bool) -> bool {
        match self {
            Self::System => window_is_dark,
            Self::Light => false,
            Self::Dark => true,
        }
    }
}

impl FromStr for ThemeMode {
    type Err = UnknownThemeModeError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|mode| mode.id() == s)
            .ok_or_else(|| UnknownThemeModeError(s.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownThemeModeError(pub String);

impl fmt::Display for UnknownThemeModeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "unknown mode \"{}\"; expected \"system\", \"light\", or \"dark\"",
            self.0
        )
    }
}

impl std::error::Error for UnknownThemeModeError {}

/// Every colour role the product draws with.
///
/// Roles are named for what they mean, not where they sit: `elevated` is "a
/// surface above a card", not "the popover background", so the same value can
/// serve a popover, a menu and a title bar without three keys drifting apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Palette {
    /// Outermost navigation rail / mobile bottom bar background.
    pub rail: Rgb,
    /// Deepest surface: the conversation timeline canvas well.
    pub background: Rgb,
    /// Panel surface: sidebar, headers, composer dock, settings nav.
    pub sidebar: Rgb,
    /// Card surface sitting on a panel: grouped cards, document tiles, chips.
    pub secondary: Rgb,
    /// Interactive text field surface: search input, composer field.
    pub input: Rgb,
    /// Elevated surface: popovers, menus, floating call card, modals.
    pub elevated: Rgb,

    /// Body text.
    pub foreground: Rgb,
    /// Secondary text that must still be comfortably readable.
    pub muted_foreground: Rgb,
    /// Metadata and monospace detail — timestamps, counters, hints.
    pub subtle_foreground: Rgb,
    /// Dimmest ink: shortcut chrome, drag handles, disabled glyphs.
    pub faint_foreground: Rgb,

    /// Structural pane boundaries, active cards, modal frames.
    pub border: Rgb,
    /// Inner dividers, header rules, inactive pill outlines, incoming bubble edge.
    pub border_subtle: Rgb,
    /// Row hover.
    pub list_hover: Rgb,
    /// Selected row.
    pub list_active: Rgb,

    /// Principal action and selection emphasis.
    pub primary: Rgb,
    /// Pressed / strong accent emphasis.
    pub primary_strong: Rgb,
    /// High-contrast foreground ink over [`Self::primary`].
    pub on_primary: Rgb,
    /// Keyboard focus ring. Deliberately distinct from `primary` so focus
    /// never reads as selection.
    pub ring: Rgb,
    pub danger: Rgb,
    pub warning: Rgb,
    pub success: Rgb,
    pub info: Rgb,

    /// The wash a fullscreen picture sits on, and the ink that reads on it.
    pub scrim: Rgb,
    pub on_scrim: Rgb,

    /// Outgoing bubble and its primary text ink.
    pub message_sent: Rgb,
    pub on_message_sent: Rgb,
    /// Incoming bubble and its primary text ink.
    pub message_received: Rgb,
    pub on_message_received: Rgb,

    /// Unread badge pill fill and counter ink.
    pub unread_badge: Rgb,
    pub on_unread_badge: Rgb,
    /// Read / played double-check indicator.
    pub read_tick: Rgb,
    /// Online presence dot / active indicator.
    pub online: Rgb,

    /// Hues assigned to people — group senders, avatars, active speakers.
    ///
    /// Order is part of the contract: an identity maps to an index, so
    /// reordering repaints everyone. Extending the end is safe.
    ///
    /// Not in `PALETTE_KEYS`, deliberately, so a `theme.json` cannot move
    /// them.
    pub speakers: [Rgb; 7],
}

impl Palette {
    /// WCAG 2.1 contrast ratio between two sRGB colours.
    pub fn contrast(a: Rgb, b: Rgb) -> f32 {
        let (x, y) = (a.luminance(), b.luminance());
        (x.max(y) + 0.05) / (x.min(y) + 0.05)
    }

    /// The foreground that reads on `surface`, chosen by *measuring* the
    /// theme's light/dark inks rather than guessing from a fixed threshold.
    pub fn on(&self, surface: Rgb) -> Rgb {
        [self.background, self.foreground, self.elevated]
            .into_iter()
            .max_by(|&a, &b| Self::contrast(a, surface).total_cmp(&Self::contrast(b, surface)))
            .unwrap_or(self.foreground)
    }

    /// The stable hue for an identity, so the same person keeps their colour
    /// across the member list, their bubbles and the call grid.
    pub fn speaker(&self, identity: &str) -> Rgb {
        // FNV-1a over the raw bytes: order-sensitive and stable across runs,
        // which `DefaultHasher` is explicitly not.
        let hash = identity.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3)
        });
        self.speakers[(hash % self.speakers.len() as u64) as usize]
    }

    /// Metadata ink (timestamps, edited tag, ticks) inside outgoing bubbles.
    pub fn message_sent_meta(&self) -> Rgb {
        self.message_sent.mix(self.on_message_sent, 0.72)
    }

    /// Metadata ink inside incoming bubbles.
    pub fn message_received_meta(&self) -> Rgb {
        self.message_received.mix(self.on_message_received, 0.68)
    }

    /// Link colour guaranteed >= 4.5:1 inside outgoing (`from_me == true`) or
    /// incoming (`from_me == false`) bubbles.
    pub fn bubble_link(&self, from_me: bool) -> Rgb {
        let (surface, on_surface) = if from_me {
            (self.message_sent, self.on_message_sent)
        } else {
            (self.message_received, self.on_message_received)
        };
        if Self::contrast(self.primary, surface) >= 4.5 {
            self.primary
        } else if Self::contrast(self.info, surface) >= 4.5 {
            self.info
        } else {
            on_surface
        }
    }

    /// Embedded quote container ground inside a message bubble.
    pub fn bubble_quote_bg(&self, from_me: bool) -> Rgb {
        let (surface, on_surface) = if from_me {
            (self.message_sent, self.on_message_sent)
        } else {
            (self.message_received, self.on_message_received)
        };
        surface.mix(on_surface, 0.08)
    }

    /// Sender hue inside an embedded quote card, falling back to the bubble's
    /// readable ink when contrast would dip below AA.
    pub fn bubble_quote_speaker(&self, identity: &str, from_me: bool) -> Rgb {
        let quote_bg = self.bubble_quote_bg(from_me);
        let hue = self.speaker(identity);
        if Self::contrast(hue, quote_bg) >= 4.5 {
            hue
        } else if from_me {
            self.on_message_sent
        } else {
            self.on_message_received
        }
    }

    /// Read/played double-check colour inside a bubble, guaranteed >= 3.0:1
    /// non-text contrast against the bubble surface.
    pub fn bubble_read_tick(&self, from_me: bool) -> Rgb {
        let (surface, on_surface) = if from_me {
            (self.message_sent, self.on_message_sent)
        } else {
            (self.message_received, self.on_message_received)
        };
        if Self::contrast(self.read_tick, surface) >= 3.0 {
            self.read_tick
        } else {
            on_surface
        }
    }
}

/// Built-in visual presets adapted from `thrum`'s curated Light & Dark themes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Preset {
    #[default]
    Geist,
    Emerald,
    MicaSlate,
    FluentCobalt,
    AmethystDusk,
    RoseQuartz,
    SageMoss,
    AmberSand,
    BlackTouch,
    MidnightOled,
    TokyoNight,
    TokyoNightStorm,
}

impl Preset {
    /// Every preset, in the order Settings offers them.
    pub const ALL: [Self; 12] = [
        Self::Geist,
        Self::Emerald,
        Self::MicaSlate,
        Self::FluentCobalt,
        Self::AmethystDusk,
        Self::RoseQuartz,
        Self::SageMoss,
        Self::AmberSand,
        Self::BlackTouch,
        Self::MidnightOled,
        Self::TokyoNight,
        Self::TokyoNightStorm,
    ];

    /// The value written to `theme.json`'s `preset` field.
    pub fn id(self) -> &'static str {
        match self {
            Self::Geist => "geist",
            Self::Emerald => "emerald",
            Self::MicaSlate => "mica-slate",
            Self::FluentCobalt => "fluent-cobalt",
            Self::AmethystDusk => "amethyst-dusk",
            Self::RoseQuartz => "rose-quartz",
            Self::SageMoss => "sage-moss",
            Self::AmberSand => "amber-sand",
            Self::BlackTouch => "black-touch",
            Self::MidnightOled => "midnight-oled",
            Self::TokyoNight => "tokyo-night",
            Self::TokyoNightStorm => "tokyo-night-storm",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Geist => "Geist",
            Self::Emerald => "Emerald",
            Self::MicaSlate => "Mica Slate",
            Self::FluentCobalt => "Fluent Cobalt",
            Self::AmethystDusk => "Amethyst Dusk",
            Self::RoseQuartz => "Rose Quartz",
            Self::SageMoss => "Sage Moss",
            Self::AmberSand => "Amber Sand",
            Self::BlackTouch => "Black Touch",
            Self::MidnightOled => "Midnight OLED",
            Self::TokyoNight => "Tokyo Night",
            Self::TokyoNightStorm => "Tokyo Night Storm",
        }
    }

    pub fn palette(self, is_dark: bool) -> Palette {
        palette_for(self, is_dark)
    }
}

impl FromStr for Preset {
    type Err = UnknownPresetError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|preset| preset.id() == s)
            .ok_or_else(|| UnknownPresetError(s.to_string()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnknownPresetError(pub String);

impl fmt::Display for UnknownPresetError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "unknown preset \"{}\"; known presets are ", self.0)?;
        for (i, preset) in Preset::ALL.iter().enumerate() {
            if i > 0 {
                f.write_str(", ")?;
            }
            write!(f, "\"{}\"", preset.id())?;
        }
        Ok(())
    }
}

impl std::error::Error for UnknownPresetError {}

const fn rgb(value: u32) -> Rgb {
    Rgb::new(value)
}

const DARK_SPEAKERS: [Rgb; 7] = [
    rgb(0x7aa2f7),
    rgb(0xbb9af7),
    rgb(0x7dcfff),
    rgb(0x9ece6a),
    rgb(0xff9e64),
    rgb(0xf7768e),
    rgb(0x73daca),
];

const LIGHT_SPEAKERS: [Rgb; 7] = [
    rgb(0x1d5fd1),
    rgb(0x7c3aed),
    rgb(0x0c6b85),
    rgb(0x2f6f24),
    rgb(0x9a4d00),
    rgb(0xbe123c),
    rgb(0x006d59),
];

/// Geist Dark — Vercel true-black high-contrast default dark ground.
pub const GEIST_DARK: Palette = Palette {
    rail: rgb(0x000000),
    background: rgb(0x000000),
    sidebar: rgb(0x09090b),
    secondary: rgb(0x111113),
    input: rgb(0x0a0a0c),
    elevated: rgb(0x0f0f11),

    foreground: rgb(0xfafafa),
    muted_foreground: rgb(0xb8b8be),
    subtle_foreground: rgb(0x94949e),
    faint_foreground: rgb(0x71717a),

    border: rgb(0x3a3a40),
    border_subtle: rgb(0x27272a),
    list_hover: rgb(0x1c1c1f),
    list_active: rgb(0x27272a),

    primary: rgb(0xfafafa),
    primary_strong: rgb(0xffffff),
    on_primary: rgb(0x09090b),
    ring: rgb(0x52a8ff),
    danger: rgb(0xf87171),
    warning: rgb(0xfbbf24),
    success: rgb(0x4ade80),
    info: rgb(0x60a5fa),

    scrim: rgb(0x000000),
    on_scrim: rgb(0xfafafa),

    message_sent: rgb(0x1a1a1d),
    on_message_sent: rgb(0xfafafa),
    message_received: rgb(0x101012),
    on_message_received: rgb(0xfafafa),

    unread_badge: rgb(0xfafafa),
    on_unread_badge: rgb(0x09090b),
    read_tick: rgb(0x60a5fa),
    online: rgb(0x4ade80),

    speakers: DARK_SPEAKERS,
};

/// Geist Light — crisp Vercel light ground.
pub const GEIST_LIGHT: Palette = Palette {
    rail: rgb(0xfafafa),
    background: rgb(0xfafafa),
    sidebar: rgb(0xffffff),
    secondary: rgb(0xf3f3f4),
    input: rgb(0xffffff),
    elevated: rgb(0xffffff),

    foreground: rgb(0x111111),
    muted_foreground: rgb(0x4b4b52),
    subtle_foreground: rgb(0x66666e),
    faint_foreground: rgb(0x888890),

    border: rgb(0xd4d4d8),
    border_subtle: rgb(0xe4e4e7),
    list_hover: rgb(0xf0f0f2),
    list_active: rgb(0xe4e4e7),

    primary: rgb(0x171717),
    primary_strong: rgb(0x000000),
    on_primary: rgb(0xffffff),
    ring: rgb(0x0070f3),
    danger: rgb(0xb91c1c),
    warning: rgb(0x92400e),
    success: rgb(0x166534),
    info: rgb(0x005ec4),

    scrim: rgb(0x000000),
    on_scrim: rgb(0xffffff),

    message_sent: rgb(0x171717),
    on_message_sent: rgb(0xffffff),
    message_received: rgb(0xf3f3f4),
    on_message_received: rgb(0x111111),

    unread_badge: rgb(0x171717),
    on_unread_badge: rgb(0xffffff),
    read_tick: rgb(0x0070f3),
    online: rgb(0x15803d),

    speakers: LIGHT_SPEAKERS,
};

/// Emerald Dark — the default dark ground.
pub const EMERALD_DARK: Palette = Palette {
    rail: rgb(0x0a0f13),
    background: rgb(0x070c10),
    sidebar: rgb(0x0c1217),
    secondary: rgb(0x111a20),
    input: rgb(0x19242b),
    elevated: rgb(0x151f26),

    foreground: rgb(0xe9edef),
    muted_foreground: rgb(0xaebac1),
    subtle_foreground: rgb(0x82949f),
    faint_foreground: rgb(0x60727c),

    border: rgb(0x1d2932),
    border_subtle: rgb(0x151f26),
    list_hover: rgb(0x1b232a),
    list_active: rgb(0x242e36),

    primary: rgb(0x00a884),
    primary_strong: rgb(0x008069),
    on_primary: rgb(0x070c10),
    ring: rgb(0x26b595),
    danger: rgb(0xf87171),
    warning: rgb(0xf59e0b),
    success: rgb(0x4ade80),
    info: rgb(0x38bdf8),

    scrim: rgb(0x05080b),
    on_scrim: rgb(0xf2f4f7),

    message_sent: rgb(0x004538),
    on_message_sent: rgb(0xe9edef),
    message_received: rgb(0x141e25),
    on_message_received: rgb(0xe9edef),

    unread_badge: rgb(0x00a884),
    on_unread_badge: rgb(0x070c10),
    read_tick: rgb(0x53bdeb),
    online: rgb(0x00a884),

    speakers: DARK_SPEAKERS,
};

/// Emerald Light — the default light ground.
pub const EMERALD_LIGHT: Palette = Palette {
    rail: rgb(0xf7f5f3),
    background: rgb(0xeaebeb),
    sidebar: rgb(0xffffff),
    secondary: rgb(0xf5f4f2),
    input: rgb(0xf0efec),
    elevated: rgb(0xffffff),

    foreground: rgb(0x111b21),
    muted_foreground: rgb(0x36444e),
    subtle_foreground: rgb(0x52626c),
    faint_foreground: rgb(0x75838c),

    border: rgb(0xdadcdf),
    border_subtle: rgb(0xe7e8ea),
    list_hover: rgb(0xf3f3f4),
    list_active: rgb(0xebeced),

    primary: rgb(0x00755f),
    primary_strong: rgb(0x005e4c),
    on_primary: rgb(0xffffff),
    ring: rgb(0x005e4c),
    danger: rgb(0xb91c1c),
    warning: rgb(0x9a4d00),
    success: rgb(0x157347),
    info: rgb(0x0369a1),

    scrim: rgb(0x070c10),
    on_scrim: rgb(0xf2f4f7),

    message_sent: rgb(0xd9fdd3),
    on_message_sent: rgb(0x111b21),
    message_received: rgb(0xffffff),
    on_message_received: rgb(0x111b21),

    unread_badge: rgb(0x00755f),
    on_unread_badge: rgb(0xffffff),
    read_tick: rgb(0x0284c7),
    online: rgb(0x00755f),

    speakers: LIGHT_SPEAKERS,
};

const TOKYO_NIGHT: Palette = Palette {
    background: rgb(0x16161e),
    sidebar: rgb(0x1a1b26),
    secondary: rgb(0x1f2335),
    elevated: rgb(0x24283b),

    foreground: rgb(0xc0caf5),
    muted_foreground: rgb(0xa0a6c1),
    subtle_foreground: rgb(0x868eb3),
    faint_foreground: rgb(0x656f9f),

    border: rgb(0x2f334d),
    list_hover: rgb(0x232741),
    list_active: rgb(0x292e42),

    primary: rgb(0x73daca),
    ring: rgb(0x7aa2f7),
    danger: rgb(0xf7768e),
    warning: rgb(0xff9e64),
    success: rgb(0x9ece6a),
    info: rgb(0x7dcfff),

    scrim: rgb(0x0b0d16),
    on_scrim: rgb(0xf2f4fb),
    message_sent: rgb(0x2b4d4a),
    message_received: rgb(0x24283b),

    rail: rgb(0x16161e),
    input: rgb(0x1f2335),
    border_subtle: rgb(0x292e42),
    primary_strong: rgb(0x73daca),
    on_primary: rgb(0x16161e),
    unread_badge: rgb(0x73daca),
    on_unread_badge: rgb(0x16161e),
    online: rgb(0x9ece6a),
    read_tick: rgb(0x7aa2f7),
    ..GEIST_DARK
};
const TOKYO_NIGHT_STORM: Palette = Palette {
    background: rgb(0x1f2335),
    sidebar: rgb(0x24283b),
    secondary: rgb(0x292e42),
    elevated: rgb(0x2f344d),

    foreground: rgb(0xc0caf5),
    muted_foreground: rgb(0xafb5ce),
    subtle_foreground: rgb(0x959cc0),
    faint_foreground: rgb(0x727ca9),

    border: rgb(0x3b4261),
    list_hover: rgb(0x2c3149),
    list_active: rgb(0x343a54),

    rail: rgb(0x1f2335),
    input: rgb(0x292e42),
    border_subtle: rgb(0x343a54),
    ..TOKYO_NIGHT
};
const TOKYO_NIGHT_LIGHT: Palette = Palette {
    background: rgb(0xe1e2e7),
    sidebar: rgb(0xd0d5e3),
    secondary: rgb(0xe9e9ec),
    elevated: rgb(0xf2f3f7),

    foreground: rgb(0x1e3669),
    muted_foreground: rgb(0x3b4877),
    subtle_foreground: rgb(0x525a88),
    faint_foreground: rgb(0x6e75a5),

    border: rgb(0xc4c8da),
    list_hover: rgb(0xd6dae6),
    list_active: rgb(0xc8cddd),

    primary: rgb(0x0d6957),
    ring: rgb(0x2e7de9),
    danger: rgb(0xa73333),
    warning: rgb(0x735833),
    success: rgb(0x4c6431),
    info: rgb(0x056677),

    scrim: rgb(0x0b0d16),
    on_scrim: rgb(0xf2f4fb),
    message_sent: rgb(0xbfe6dc),
    on_message_sent: rgb(0x0b1834),
    message_received: rgb(0xf2f3f7),

    rail: rgb(0xe1e2e7),
    input: rgb(0xe9e9ec),
    border_subtle: rgb(0xc4c8da),
    primary_strong: rgb(0x0d6957),
    on_primary: rgb(0xffffff),
    unread_badge: rgb(0x0d6957),
    on_unread_badge: rgb(0xffffff),
    online: rgb(0x4c6431),
    read_tick: rgb(0x1d5fd1),
    speakers: [
        rgb(0x194fb3),
        rgb(0x6c2ed2),
        rgb(0x095971),
        rgb(0x285e20),
        rgb(0x874100),
        rgb(0xa71034),
        rgb(0x005c4c),
    ],
    ..GEIST_LIGHT
};

fn palette_for(preset: Preset, is_dark: bool) -> Palette {
    if preset == Preset::Geist {
        return if is_dark { GEIST_DARK } else { GEIST_LIGHT };
    }
    let mut p = if is_dark { EMERALD_DARK } else { EMERALD_LIGHT };

    let apply_row_states = |p: &mut Palette| {
        p.list_hover = p
            .sidebar
            .mix(p.foreground, if is_dark { 0.08 } else { 0.05 });
        p.list_active = p
            .sidebar
            .mix(p.foreground, if is_dark { 0.13 } else { 0.08 });
    };

    let apply_tinted_surfaces = |p: &mut Palette,
                                 tint: Rgb,
                                 chat_bg: Rgb,
                                 sidebar_mix: f32,
                                 secondary_mix: f32,
                                 elevated_mix: f32| {
        p.rail = tint;
        p.sidebar = p.sidebar.mix(tint, sidebar_mix);
        p.secondary = p.secondary.mix(tint, secondary_mix);
        p.input = p.input.mix(tint, secondary_mix);
        p.background = chat_bg;
        p.elevated = p.elevated.mix(tint, elevated_mix);
        p.border = p
            .background
            .mix(p.foreground, if is_dark { 0.16 } else { 0.18 });
        p.border_subtle = p
            .background
            .mix(p.foreground, if is_dark { 0.09 } else { 0.10 });
        apply_row_states(p);
    };

    let mut p = match preset {
        Preset::Geist => {
            return if is_dark { GEIST_DARK } else { GEIST_LIGHT };
        }
        Preset::TokyoNight => {
            return if is_dark {
                TOKYO_NIGHT
            } else {
                TOKYO_NIGHT_LIGHT
            };
        }
        Preset::TokyoNightStorm => {
            return if is_dark {
                TOKYO_NIGHT_STORM
            } else {
                TOKYO_NIGHT_LIGHT
            };
        }
        Preset::Emerald => p,
        Preset::MicaSlate => {
            let tint = if is_dark {
                rgb(0x1c2026)
            } else {
                rgb(0xf3f6fa)
            };
            let chat_bg = if is_dark {
                rgb(0x0e1217)
            } else {
                rgb(0xe8eef5)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.65 } else { 0.45 },
                if is_dark { 0.55 } else { 0.35 },
                if is_dark { 0.55 } else { 0.22 },
            );
            p.primary = if is_dark {
                rgb(0x60cdff)
            } else {
                rgb(0x0062b8)
            };
            p.primary_strong = if is_dark {
                rgb(0x93e2ff)
            } else {
                rgb(0x004e94)
            };
            p.on_primary = if is_dark {
                rgb(0x08141c)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x133552)
            } else {
                rgb(0xd6e9ff)
            };
            p.on_message_sent = if is_dark {
                rgb(0xeaf4ff)
            } else {
                rgb(0x0c2238)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::FluentCobalt => {
            let tint = if is_dark {
                rgb(0x111827)
            } else {
                rgb(0xeff4fc)
            };
            let chat_bg = if is_dark {
                rgb(0x0b101d)
            } else {
                rgb(0xe6eefa)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.72 } else { 0.48 },
                if is_dark { 0.62 } else { 0.36 },
                if is_dark { 0.60 } else { 0.24 },
            );
            p.primary = if is_dark {
                rgb(0x60a5fa)
            } else {
                rgb(0x1d4ed8)
            };
            p.primary_strong = if is_dark {
                rgb(0x93c5fd)
            } else {
                rgb(0x1e40af)
            };
            p.on_primary = if is_dark {
                rgb(0x0b1120)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x1e3a8a)
            } else {
                rgb(0xdbeafe)
            };
            p.on_message_sent = if is_dark {
                rgb(0xeff6ff)
            } else {
                rgb(0x172554)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::AmethystDusk => {
            let tint = if is_dark {
                rgb(0x171324)
            } else {
                rgb(0xf6f2fc)
            };
            let chat_bg = if is_dark {
                rgb(0x0f0c1b)
            } else {
                rgb(0xefeaf9)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.75 } else { 0.52 },
                if is_dark { 0.68 } else { 0.38 },
                if is_dark { 0.62 } else { 0.24 },
            );
            p.primary = if is_dark {
                rgb(0xa78bfa)
            } else {
                rgb(0x6d28d9)
            };
            p.primary_strong = if is_dark {
                rgb(0xc4b5fd)
            } else {
                rgb(0x5b21b6)
            };
            p.on_primary = if is_dark {
                rgb(0x140d24)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x3b1d73)
            } else {
                rgb(0xede9fe)
            };
            p.on_message_sent = if is_dark {
                rgb(0xf5f3ff)
            } else {
                rgb(0x2e1065)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::RoseQuartz => {
            let tint = if is_dark {
                rgb(0x201318)
            } else {
                rgb(0xfcf2f4)
            };
            let chat_bg = if is_dark {
                rgb(0x160c11)
            } else {
                rgb(0xf8ebef)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.75 } else { 0.50 },
                if is_dark { 0.65 } else { 0.35 },
                if is_dark { 0.60 } else { 0.22 },
            );
            p.primary = if is_dark {
                rgb(0xfb7185)
            } else {
                rgb(0xbe123c)
            };
            p.primary_strong = if is_dark {
                rgb(0xfda4af)
            } else {
                rgb(0x9f1239)
            };
            p.on_primary = if is_dark {
                rgb(0x200b11)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x6b1830)
            } else {
                rgb(0xffe4e6)
            };
            p.on_message_sent = if is_dark {
                rgb(0xfff1f2)
            } else {
                rgb(0x4c0519)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::SageMoss => {
            let tint = if is_dark {
                rgb(0x111c15)
            } else {
                rgb(0xf1f7f2)
            };
            let chat_bg = if is_dark {
                rgb(0x0b130e)
            } else {
                rgb(0xe8f2ea)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.75 } else { 0.50 },
                if is_dark { 0.65 } else { 0.35 },
                if is_dark { 0.60 } else { 0.22 },
            );
            p.primary = if is_dark {
                rgb(0x4ade80)
            } else {
                rgb(0x157a3a)
            };
            p.primary_strong = if is_dark {
                rgb(0x86efac)
            } else {
                rgb(0x166534)
            };
            p.on_primary = if is_dark {
                rgb(0x0a190f)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x14452b)
            } else {
                rgb(0xdcfce7)
            };
            p.on_message_sent = if is_dark {
                rgb(0xecfdf5)
            } else {
                rgb(0x052e16)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::AmberSand => {
            let tint = if is_dark {
                rgb(0x1e1812)
            } else {
                rgb(0xfaf6f0)
            };
            let chat_bg = if is_dark {
                rgb(0x14100b)
            } else {
                rgb(0xf4eee5)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.75 } else { 0.55 },
                if is_dark { 0.65 } else { 0.40 },
                if is_dark { 0.60 } else { 0.25 },
            );
            p.primary = if is_dark {
                rgb(0xfbbf24)
            } else {
                rgb(0xa14907)
            };
            p.primary_strong = if is_dark {
                rgb(0xfde68a)
            } else {
                rgb(0x853b05)
            };
            p.on_primary = if is_dark {
                rgb(0x211605)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x5c3409)
            } else {
                rgb(0xfef3c7)
            };
            p.on_message_sent = if is_dark {
                rgb(0xfffbeb)
            } else {
                rgb(0x451a03)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
        Preset::BlackTouch => {
            p.rail = if is_dark {
                rgb(0x07080a)
            } else {
                rgb(0xf5f5f6)
            };
            p.sidebar = if is_dark {
                rgb(0x0d0e11)
            } else {
                rgb(0xffffff)
            };
            p.secondary = if is_dark {
                rgb(0x13151a)
            } else {
                rgb(0xf6f6f8)
            };
            p.background = if is_dark {
                rgb(0x060709)
            } else {
                rgb(0xf1f1f3)
            };
            p.elevated = if is_dark {
                rgb(0x171a20)
            } else {
                rgb(0xffffff)
            };
            p.input = if is_dark {
                rgb(0x1b1e24)
            } else {
                rgb(0xeaecef)
            };
            p.primary = if is_dark {
                rgb(0xf4f4f5)
            } else {
                rgb(0x111113)
            };
            p.primary_strong = if is_dark {
                rgb(0xffffff)
            } else {
                rgb(0x000000)
            };
            p.on_primary = if is_dark {
                rgb(0x090a0d)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x23262f)
            } else {
                rgb(0x111113)
            };
            p.on_message_sent = if is_dark {
                rgb(0xf4f4f5)
            } else {
                rgb(0xffffff)
            };
            p.message_received = if is_dark {
                rgb(0x14161b)
            } else {
                rgb(0xffffff)
            };
            p.on_message_received = if is_dark {
                rgb(0xe4e4e7)
            } else {
                rgb(0x111113)
            };
            p.border = if is_dark {
                rgb(0x23262e)
            } else {
                rgb(0xdcdce0)
            };
            p.border_subtle = if is_dark {
                rgb(0x191b22)
            } else {
                rgb(0xe9e9ec)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            apply_row_states(&mut p);
            p
        }
        Preset::MidnightOled => {
            let tint = if is_dark {
                rgb(0x05070a)
            } else {
                rgb(0xf1f7f9)
            };
            let chat_bg = if is_dark {
                rgb(0x030508)
            } else {
                rgb(0xe6f0f4)
            };
            apply_tinted_surfaces(
                &mut p,
                tint,
                chat_bg,
                if is_dark { 0.85 } else { 0.50 },
                if is_dark { 0.70 } else { 0.35 },
                if is_dark { 0.70 } else { 0.25 },
            );
            if is_dark {
                p.sidebar = rgb(0x0a0d12);
                p.secondary = rgb(0x0e131a);
                p.elevated = rgb(0x121822);
                p.input = rgb(0x151c26);
                apply_row_states(&mut p);
            }
            p.primary = if is_dark {
                rgb(0x22d3ee)
            } else {
                rgb(0x0c6b85)
            };
            p.primary_strong = if is_dark {
                rgb(0x67e8f9)
            } else {
                rgb(0x095266)
            };
            p.on_primary = if is_dark {
                rgb(0x041418)
            } else {
                rgb(0xffffff)
            };
            p.message_sent = if is_dark {
                rgb(0x0c3a47)
            } else {
                rgb(0xcffafe)
            };
            p.on_message_sent = if is_dark {
                rgb(0xecfeff)
            } else {
                rgb(0x083344)
            };
            p.unread_badge = p.primary;
            p.on_unread_badge = p.on_primary;
            p
        }
    };
    if preset != Preset::Emerald {
        p.ring = p.primary_strong;
    }
    p
}

/// Authentic solid WhatsApp text-status background colours.
pub const STATUS_TEXT_BACKGROUNDS: [Rgb; 10] = [
    Rgb::new(0x4f8df9), // royal blue
    Rgb::new(0xc09bc7), // lavender
    Rgb::new(0xef6c57), // coral
    Rgb::new(0x25a27a), // emerald
    Rgb::new(0xd9923b), // amber
    Rgb::new(0x2a9d8f), // teal
    Rgb::new(0x7b5ea7), // plum
    Rgb::new(0x546e7a), // slate
    Rgb::new(0xd64550), // crimson
    Rgb::new(0x5c6bc0), // indigo
];

/// High-contrast white ink drawn over solid text-status canvases.
pub const STATUS_TEXT_FG: Rgb = Rgb::new(0xffffff);

/// Close-friends heart accent inside Status privacy.
pub const STATUS_CLOSE_FRIENDS_ACCENT: Rgb = Rgb::new(0x8b5cf6);

/// Always-dark theater card canvas for media statuses so white chrome is readable
/// regardless of whether the app is in Light or Dark mode.
pub const STATUS_VIEWER_CARD_BG: Rgb = Rgb::new(0x111b21);

/// Dark translucent scrim behind the Status Viewer header, caption, and reply bar.
pub const STATUS_VIEWER_BAR_BG: Rgb = Rgb::new(0x0b141a);

/// Dark pill background for the Status Viewer reply input and floating nav buttons.
pub const STATUS_VIEWER_INPUT_BG: Rgb = Rgb::new(0x202c33);

#[cfg(test)]
mod tests {
    use super::*;

    fn contrast(a: Rgb, b: Rgb) -> f32 {
        Palette::contrast(a, b)
    }

    const AA_TEXT: f32 = 4.5;

    #[test]
    fn the_chosen_ink_is_always_the_higher_contrast_one() {
        for preset in Preset::ALL {
            for is_dark in [true, false] {
                let p = preset.palette(is_dark);
                for (surface_name, surface) in [
                    ("primary", p.primary),
                    ("background", p.background),
                    ("elevated", p.elevated),
                    ("secondary", p.secondary),
                    ("danger", p.danger),
                    ("warning", p.warning),
                    ("success", p.success),
                    ("info", p.info),
                ] {
                    let chosen = p.on(surface);
                    for candidate in [p.background, p.foreground, p.elevated] {
                        assert!(
                            contrast(chosen, surface) >= contrast(candidate, surface),
                            "{} ({}): on {surface_name} it picked worse ink",
                            preset.id(),
                            if is_dark { "dark" } else { "light" },
                        );
                    }
                    assert!(
                        contrast(chosen, surface) >= AA_TEXT,
                        "{} ({}): the best ink on {surface_name} is only {:.2}:1",
                        preset.id(),
                        if is_dark { "dark" } else { "light" },
                        contrast(chosen, surface),
                    );
                }
            }
        }
    }

    #[test]
    fn every_ink_and_bubble_role_is_legible_across_all_palettes() {
        for preset in Preset::ALL {
            for is_dark in [true, false] {
                let mode_tag = if is_dark { "dark" } else { "light" };
                let p = preset.palette(is_dark);
                let surfaces = [
                    ("rail", p.rail),
                    ("background", p.background),
                    ("sidebar", p.sidebar),
                    ("secondary", p.secondary),
                    ("input", p.input),
                    ("elevated", p.elevated),
                ];
                let inks = [
                    ("foreground", p.foreground, 7.0),
                    ("muted_foreground", p.muted_foreground, 5.5),
                    ("subtle_foreground", p.subtle_foreground, AA_TEXT),
                    ("faint_foreground", p.faint_foreground, 3.0),
                    ("primary", p.primary, AA_TEXT),
                    ("danger", p.danger, AA_TEXT),
                    ("warning", p.warning, AA_TEXT),
                    ("success", p.success, AA_TEXT),
                    ("info", p.info, AA_TEXT),
                ];
                for (ink_name, ink, floor) in inks {
                    for (surf_name, surface) in surfaces {
                        let ratio = contrast(ink, surface);
                        assert!(
                            ratio >= floor,
                            "{} ({mode_tag}): {ink_name} ({ink}) on {surf_name} ({surface}) is {ratio:.2}:1, below {floor}:1",
                            preset.id(),
                        );
                    }
                }

                // Explicit filled badge/button inks
                let on_primary_ratio = contrast(p.on_primary, p.primary);
                assert!(
                    on_primary_ratio >= AA_TEXT,
                    "{} ({mode_tag}): on_primary on primary is {on_primary_ratio:.2}:1",
                    preset.id(),
                );
                let on_unread_ratio = contrast(p.on_unread_badge, p.unread_badge);
                assert!(
                    on_unread_ratio >= AA_TEXT,
                    "{} ({mode_tag}): on_unread_badge on unread_badge is {on_unread_ratio:.2}:1",
                    preset.id(),
                );

                // Message bubbles, metadata, links, and read ticks
                assert!(
                    contrast(p.on_message_sent, p.message_sent) >= AA_TEXT,
                    "{} ({mode_tag}): on_message_sent contrast {:.2}:1",
                    preset.id(),
                    contrast(p.on_message_sent, p.message_sent),
                );
                assert!(
                    contrast(p.message_sent_meta(), p.message_sent) >= AA_TEXT,
                    "{} ({mode_tag}): message_sent_meta contrast {:.2}:1",
                    preset.id(),
                    contrast(p.message_sent_meta(), p.message_sent),
                );
                assert!(
                    contrast(p.bubble_link(true), p.message_sent) >= AA_TEXT,
                    "{} ({mode_tag}): bubble_link(true) contrast {:.2}:1",
                    preset.id(),
                    contrast(p.bubble_link(true), p.message_sent),
                );
                assert!(
                    contrast(p.bubble_read_tick(true), p.message_sent) >= 3.0,
                    "{} ({mode_tag}): bubble_read_tick(true) contrast {:.2}:1",
                    preset.id(),
                    contrast(p.bubble_read_tick(true), p.message_sent),
                );

                assert!(
                    contrast(p.on_message_received, p.message_received) >= AA_TEXT,
                    "{} ({mode_tag}): on_message_received contrast {:.2}:1",
                    preset.id(),
                    contrast(p.on_message_received, p.message_received),
                );
                assert!(
                    contrast(p.message_received_meta(), p.message_received) >= AA_TEXT,
                    "{} ({mode_tag}): message_received_meta contrast {:.2}:1",
                    preset.id(),
                    contrast(p.message_received_meta(), p.message_received),
                );
                assert!(
                    contrast(p.bubble_link(false), p.message_received) >= AA_TEXT,
                    "{} ({mode_tag}): bubble_link(false) contrast {:.2}:1",
                    preset.id(),
                    contrast(p.bubble_link(false), p.message_received),
                );

                // Speakers on surfaces & quote cards
                for (ix, &speaker) in p.speakers.iter().enumerate() {
                    for (surf_name, surface) in [
                        ("background", p.background),
                        ("sidebar", p.sidebar),
                        ("secondary", p.secondary),
                        ("message_received", p.message_received),
                    ] {
                        let ratio = contrast(speaker, surface);
                        assert!(
                            ratio >= AA_TEXT,
                            "{} ({mode_tag}): speakers[{ix}] ({speaker}) on {surf_name} ({surface}) is {ratio:.2}:1",
                            preset.id(),
                        );
                    }
                }
                for identity in ["alice@s.whatsapp.net", "bob@s.whatsapp.net", "carol@g.us"] {
                    for from_me in [true, false] {
                        let qbg = p.bubble_quote_bg(from_me);
                        let qs = p.bubble_quote_speaker(identity, from_me);
                        let ratio = contrast(qs, qbg);
                        assert!(
                            ratio >= AA_TEXT,
                            "{} ({mode_tag}): bubble_quote_speaker({from_me}) contrast {ratio:.2}:1",
                            preset.id(),
                        );
                    }
                }

                // Surface separation & ring distinction
                assert_ne!(p.background, p.sidebar, "{} ({mode_tag})", preset.id());
                assert_ne!(p.background, p.elevated, "{} ({mode_tag})", preset.id());
                assert_ne!(p.ring, p.primary, "{} ({mode_tag})", preset.id());
            }
        }
    }

    #[test]
    fn the_ink_hierarchy_stays_a_hierarchy() {
        for preset in Preset::ALL {
            for is_dark in [true, false] {
                let p = preset.palette(is_dark);
                let steps = [
                    p.foreground,
                    p.muted_foreground,
                    p.subtle_foreground,
                    p.faint_foreground,
                ];
                for pair in steps.windows(2) {
                    let apart = contrast(pair[0], p.background) / contrast(pair[1], p.background);
                    assert!(
                        apart >= 1.15,
                        "{} ({}): {} and {} are too close ({apart:.2}x)",
                        preset.id(),
                        if is_dark { "dark" } else { "light" },
                        pair[0],
                        pair[1],
                    );
                }
            }
        }
    }

    #[test]
    fn parses_both_hex_forms() {
        assert_eq!("#7aa2f7".parse::<Rgb>().unwrap(), Rgb(0x7aa2f7));
        assert_eq!("#7af".parse::<Rgb>().unwrap(), Rgb(0x77aaff));
    }

    #[test]
    fn rejects_malformed_colours() {
        for bad in ["7aa2f7", "#7aa2f", "#gggggg", "", "#"] {
            assert!(bad.parse::<Rgb>().is_err(), "{bad} should not parse");
        }
    }

    #[test]
    fn colour_round_trips_through_its_string_form() {
        let colour = Rgb(0x004538);
        assert_eq!(colour.to_string().parse::<Rgb>().unwrap(), colour);
    }

    #[test]
    fn mix_reaches_both_endpoints() {
        let a = Rgb(0x000000);
        let b = Rgb(0xffffff);
        assert_eq!(a.mix(b, 0.0), a);
        assert_eq!(a.mix(b, 1.0), b);
        assert_eq!(a.mix(b, 0.5), Rgb(0x808080));
    }

    #[test]
    fn readable_ink_flips_with_surface_luminance() {
        let dark = EMERALD_DARK;
        assert_eq!(dark.on(dark.primary), dark.background);
        assert_eq!(dark.on(dark.background), dark.foreground);

        let light = EMERALD_LIGHT;
        assert_eq!(light.on(light.primary), light.elevated);
        assert_eq!(light.on(light.background), light.foreground);
    }

    #[test]
    fn speaker_hue_is_stable_for_an_identity() {
        let palette = EMERALD_DARK;
        let jid = "5521999999999@s.whatsapp.net";
        assert_eq!(palette.speaker(jid), palette.speaker(jid));
    }

    #[test]
    fn every_preset_and_mode_id_round_trips() {
        for preset in Preset::ALL {
            assert_eq!(preset.id().parse::<Preset>().unwrap(), preset);
        }
        for mode in ThemeMode::ALL {
            assert_eq!(mode.id().parse::<ThemeMode>().unwrap(), mode);
        }
    }

    #[test]
    fn unknown_preset_and_mode_are_rejected() {
        assert!("dracula".parse::<Preset>().is_err());
        assert!("midnight".parse::<ThemeMode>().is_err());
    }
}
