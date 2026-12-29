//! Native GPUI theme global — zero dependency on `gpui-component`.
//!
//! Every widget, component, and screen resolves colours, fonts, and base radii
//! exclusively through [`ActiveTheme::theme`] (`cx.theme()`), keeping the
//! entire interface reactive to preset, mode (`Light`/`Dark`/`System`), and
//! font-size changes.

use gpui::{App, Global, Hsla, Pixels, SharedString, rgb};

use super::metrics::Metrics;
use super::palette::{Palette, Rgb};
use crate::platform::fonts::{FONT_MONO, FONT_UI};

fn hsla(colour: Rgb) -> Hsla {
    rgb(colour.0).into()
}

/// Resolved light/dark polarity of the active window theme.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResolvedMode {
    Light,
    Dark,
}

impl ResolvedMode {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

/// Semantic design tokens installed as a GPUI [`Global`].
#[derive(Debug, Clone)]
pub struct Theme {
    pub mode: ResolvedMode,
    pub font_family: SharedString,
    pub mono_font_family: SharedString,
    pub font_size: Pixels,

    // Surfaces (back to front)
    pub canvas: Hsla,
    pub rail: Hsla,
    pub background: Hsla,
    pub surface: Hsla,
    pub elevated: Hsla,
    pub inset: Hsla,
    pub list_hover: Hsla,
    pub list_active: Hsla,

    // Inks (highest to lowest relevancy)
    pub foreground: Hsla,
    pub secondary_foreground: Hsla,
    pub muted_foreground: Hsla,
    pub subtle_foreground: Hsla,

    // Borders & focus
    pub border: Hsla,
    pub border_subtle: Hsla,
    pub border_hover: Hsla,
    pub ring: Hsla,

    // Accent & semantic roles
    pub primary: Hsla,
    pub primary_hover: Hsla,
    pub primary_active: Hsla,
    pub primary_foreground: Hsla,
    pub primary_soft: Hsla,
    pub success: Hsla,
    pub warning: Hsla,
    pub danger: Hsla,
    pub danger_active: Hsla,
    pub danger_foreground: Hsla,
    pub info: Hsla,
    pub online: Hsla,
    pub scrim: Hsla,
    pub on_scrim: Hsla,

    // Radii derived from rem Metrics
    pub radius_sm: Pixels,
    pub radius_md: Pixels,
    pub radius_lg: Pixels,
}

impl Global for Theme {}

impl Theme {
    pub fn from_palette(palette: &Palette, is_dark: bool, metrics: Metrics) -> Self {
        let primary = hsla(palette.primary);
        let primary_strong = hsla(palette.primary_strong);
        let danger = hsla(palette.danger);
        let danger_fg = hsla(palette.on_primary);
        let soft_alpha = if is_dark { 0.18 } else { 0.12 };

        let border_subtle = if is_dark && palette.border_subtle == palette.elevated {
            hsla(palette.border)
        } else {
            hsla(palette.border_subtle)
        };
        let border_hover = hsla(
            palette
                .border
                .mix(palette.foreground, if is_dark { 0.22 } else { 0.16 }),
        );

        Self {
            mode: if is_dark {
                ResolvedMode::Dark
            } else {
                ResolvedMode::Light
            },
            font_family: FONT_UI.into(),
            mono_font_family: FONT_MONO.into(),
            font_size: metrics.text_body(),

            canvas: hsla(palette.background),
            rail: hsla(palette.rail),
            background: hsla(palette.background),
            surface: hsla(palette.sidebar),
            elevated: hsla(palette.elevated),
            inset: hsla(palette.secondary),
            list_hover: hsla(palette.list_hover),
            list_active: hsla(palette.list_active),

            foreground: hsla(palette.foreground),
            secondary_foreground: hsla(palette.muted_foreground),
            muted_foreground: hsla(palette.subtle_foreground),
            subtle_foreground: hsla(palette.faint_foreground),

            border: hsla(palette.border),
            border_subtle,
            border_hover,
            ring: hsla(palette.ring),

            primary,
            primary_hover: primary.opacity(0.88),
            primary_active: primary_strong,
            primary_foreground: hsla(palette.on_primary),
            primary_soft: primary.opacity(soft_alpha),
            success: hsla(palette.success),
            warning: hsla(palette.warning),
            danger,
            danger_active: danger.opacity(0.85),
            danger_foreground: danger_fg,
            info: hsla(palette.info),
            online: hsla(palette.online),
            scrim: hsla(palette.scrim),
            on_scrim: hsla(palette.on_scrim),

            // Architectural Vercel Geist corner radii derived from rem Metrics.
            radius_sm: metrics.radius_sm() * 0.75,
            radius_md: metrics.radius_sm(),
            radius_lg: metrics.radius_md(),
        }
    }
}

/// Access the active native [`Theme`] global from any `App` context.
pub trait ActiveTheme {
    fn theme(&self) -> &Theme;
}

impl ActiveTheme for App {
    fn theme(&self) -> &Theme {
        self.global::<Theme>()
    }
}
