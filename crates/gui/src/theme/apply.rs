//! Projecting a [`Palette`] onto our native GPUI [`Theme`] global.

use gpui::App;

use super::config::ThemeSettings;
use super::metrics::Metrics;
use super::tokens::Theme;

/// Install `settings` as the active native [`Theme`] global.
///
/// Call `window.refresh()` afterwards when reapplying to a live window so
/// layout measurements computed against the previous `rem` base re-run.
pub fn apply(settings: &ThemeSettings, is_dark: bool, metrics: Metrics, cx: &mut App) {
    cx.set_global(Theme::from_palette(&settings.palette, is_dark, metrics));
}
