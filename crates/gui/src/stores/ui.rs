//! Lightweight UI preferences, precision transition timestamps, and viewport store.
//!
//! File watching runs in `crate::hooks::theme_watch` so this store stays pure.

use std::sync::Arc;

use gpui::{App, Context, Hsla, ImageSource, Pixels, Window};
use wacore::time::Instant;

use crate::i18n::Language;
use crate::theme::{self, ActiveProductTheme as _, ActiveTheme as _, Metrics, ThemeMode};
use crate::widgets::motion::{FAST_MS, NORMAL_MS, THEME_MS, is_active};

fn mode_index(mode: ThemeMode) -> usize {
    match mode {
        ThemeMode::System => 0,
        ThemeMode::Light => 1,
        ThemeMode::Dark => 2,
    }
}

/// Snapshot of previous theme surface colours for smooth zero-movement colour fades.
#[derive(Debug, Clone, Copy)]
pub struct PreviousThemeColors {
    pub canvas: Hsla,
    pub elevated: Hsla,
    pub border: Hsla,
}

/// Active chat background wallpaper: the default ultra-dense SVG doodle tile
/// or a decoded photo buffer.
#[derive(Clone, Default)]
pub enum ChatWallpaper {
    #[default]
    DefaultDoodle,
    Photo {
        bytes: Arc<Vec<u8>>,
        image: ImageSource,
    },
}

/// Headless store managing live theme mode, UI language, and transition timestamps.
pub struct UiStore {
    language_seq: u64,
    lang_changed_at: Option<Instant>,
    theme_seq: u64,
    theme_changed_at: Option<Instant>,
    mode_seq: u64,
    prev_mode_index: Option<usize>,
    mode_changed_at: Option<Instant>,
    previous_colors: Option<PreviousThemeColors>,
    sidebar_width: Option<Pixels>,
    chat_wallpaper: ChatWallpaper,
    app_lock_enabled: bool,
    app_locked: bool,
    app_lock_password: Option<String>,
}

impl UiStore {
    pub fn new() -> Self {
        Self {
            language_seq: 0,
            lang_changed_at: None,
            theme_seq: 0,
            theme_changed_at: None,
            mode_seq: 0,
            prev_mode_index: None,
            mode_changed_at: None,
            previous_colors: None,
            sidebar_width: None,
            chat_wallpaper: ChatWallpaper::DefaultDoodle,
            app_lock_enabled: false,
            app_locked: false,
            app_lock_password: None,
        }
    }

    pub fn sidebar_width(&self, metrics: Metrics) -> Pixels {
        let min_w = f32::from(metrics.sidebar_width_drag_min());
        let max_w = f32::from(metrics.sidebar_width_drag_max());
        let raw = f32::from(
            self.sidebar_width
                .unwrap_or_else(|| metrics.sidebar_width()),
        );
        Pixels::from(raw.clamp(min_w, max_w))
    }

    /// Hard minimum width for the active chat pane so it never collapses into a sliver.
    pub fn chat_pane_min_width(metrics: Metrics) -> Pixels {
        metrics.sidebar_width()
    }

    pub fn is_narrow_viewport(viewport_w: Pixels, metrics: Metrics) -> bool {
        f32::from(viewport_w)
            < f32::from(
                metrics.nav_rail_width()
                    + metrics.sidebar_width_drag_min()
                    + Self::chat_pane_min_width(metrics)
                    + metrics.space_xl(),
            )
    }

    pub fn effective_sidebar_width(&self, viewport_w: Pixels, metrics: Metrics) -> Pixels {
        let min_w = f32::from(metrics.sidebar_width_drag_min());
        let max_allowed = (f32::from(viewport_w)
            - f32::from(metrics.nav_rail_width())
            - f32::from(Self::chat_pane_min_width(metrics))
            - f32::from(metrics.space_xl()))
        .clamp(min_w, f32::from(metrics.sidebar_width_drag_max()));
        Pixels::from(f32::from(self.sidebar_width(metrics)).clamp(min_w, max_allowed))
    }

    pub fn set_sidebar_width(&mut self, width: Pixels, cx: &mut Context<Self>) {
        if self.sidebar_width != Some(width) {
            self.sidebar_width = Some(width);
            cx.notify();
        }
    }

    pub fn chat_wallpaper_photo(&self) -> Option<ImageSource> {
        match &self.chat_wallpaper {
            ChatWallpaper::DefaultDoodle => None,
            ChatWallpaper::Photo { image, .. } => Some(image.clone()),
        }
    }

    pub fn set_chat_wallpaper_bytes(
        &mut self,
        bytes: Arc<Vec<u8>>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(image) = crate::utils::decode_photo_buffer(&bytes) else {
            return false;
        };
        self.chat_wallpaper = ChatWallpaper::Photo { bytes, image };
        cx.notify();
        true
    }

    pub fn reset_chat_wallpaper(&mut self, cx: &mut Context<Self>) {
        if !matches!(self.chat_wallpaper, ChatWallpaper::DefaultDoodle) {
            self.chat_wallpaper = ChatWallpaper::DefaultDoodle;
            cx.notify();
        }
    }

    pub fn is_app_lock_enabled(&self) -> bool {
        self.app_lock_enabled
    }

    pub fn is_app_locked(&self) -> bool {
        self.app_locked
    }

    pub fn enable_app_lock(&mut self, password: String, cx: &mut Context<Self>) {
        self.app_lock_password = Some(password);
        self.app_lock_enabled = true;
        self.app_locked = false;
        cx.notify();
    }

    pub fn disable_app_lock(&mut self, cx: &mut Context<Self>) {
        self.app_lock_password = None;
        self.app_lock_enabled = false;
        self.app_locked = false;
        cx.notify();
    }

    pub fn lock_app(&mut self, cx: &mut Context<Self>) {
        if self.app_lock_enabled && !self.app_locked {
            self.app_locked = true;
            cx.notify();
        }
    }

    pub fn try_unlock_app(&mut self, candidate: &str, cx: &mut Context<Self>) -> bool {
        if !self.app_locked {
            return true;
        }
        let matches = self
            .app_lock_password
            .as_deref()
            .is_some_and(|pw| pw == candidate);
        if matches {
            self.app_locked = false;
            cx.notify();
        }
        matches
    }

    #[allow(dead_code)]
    pub fn theme_mode(&self, cx: &App) -> ThemeMode {
        cx.product().mode
    }

    #[allow(dead_code)]
    pub fn language(&self, _cx: &App) -> Language {
        Language::current()
    }

    pub fn language_seq(&self) -> u64 {
        self.language_seq
    }

    pub fn lang_transition_active(&self) -> bool {
        is_active(self.lang_changed_at, NORMAL_MS)
    }

    pub fn theme_seq(&self) -> u64 {
        self.theme_seq
    }

    pub fn theme_transition_active(&self) -> bool {
        is_active(self.theme_changed_at, THEME_MS)
    }

    pub fn previous_colors(&self) -> Option<PreviousThemeColors> {
        self.previous_colors
    }

    pub fn mode_seq(&self) -> u64 {
        self.mode_seq
    }

    pub fn prev_mode_index(&self) -> Option<usize> {
        self.prev_mode_index
    }

    pub fn mode_switch_active(&self) -> bool {
        is_active(self.mode_changed_at, FAST_MS + 40)
    }

    pub fn snapshot_colors(cx: &App) -> PreviousThemeColors {
        let theme = cx.theme();
        PreviousThemeColors {
            canvas: theme.canvas,
            elevated: theme.elevated,
            border: theme.border_subtle,
        }
    }

    fn record_theme_change(&mut self, previous: PreviousThemeColors, cx: &App) {
        if cx.theme().canvas != previous.canvas
            || cx.theme().elevated != previous.elevated
            || cx.theme().border_subtle != previous.border
        {
            self.previous_colors = Some(previous);
            self.theme_seq = self.theme_seq.saturating_add(1);
            self.theme_changed_at = Some(Instant::now());
        }
    }

    pub fn set_theme_mode(&mut self, mode: ThemeMode, window: &mut Window, cx: &mut Context<Self>) {
        let old_mode = cx.product().mode;
        if old_mode == mode {
            return;
        }
        self.prev_mode_index = Some(mode_index(old_mode));
        self.mode_seq = self.mode_seq.saturating_add(1);
        self.mode_changed_at = Some(Instant::now());
        let previous = Self::snapshot_colors(cx);
        theme::set_mode(mode, cx);
        self.record_theme_change(previous, cx);
        window.refresh();
        cx.notify();
    }

    pub fn set_language(
        &mut self,
        language: Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if Language::current() == language {
            return;
        }
        theme::set_language(language, cx);
        self.language_seq = self.language_seq.saturating_add(1);
        self.lang_changed_at = Some(Instant::now());
        window.refresh();
        cx.notify();
    }

    /// Record a theme polarity change triggered externally (e.g. OS appearance flip).
    pub fn note_external_theme_change(
        &mut self,
        previous: PreviousThemeColors,
        cx: &mut Context<Self>,
    ) {
        self.record_theme_change(previous, cx);
        cx.notify();
    }

    /// Record a theme reload performed by `crate::hooks::theme_watch`.
    pub fn apply_reloaded_theme(&mut self, previous: PreviousThemeColors, cx: &mut Context<Self>) {
        self.record_theme_change(previous, cx);
        cx.notify();
    }

    /// Whether the viewport should stack two-column regions vertically.
    ///
    /// Threshold derives from `rem` (`Metrics::rem_size()`), never a raw `px` literal.
    pub fn is_compact(window: &Window, cx: &App) -> bool {
        let rem = cx.product().metrics.rem_size();
        let width = f32::from(window.viewport_size().width);
        width < rem * 52.0
    }
}

impl Default for UiStore {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn narrow_viewport_and_effective_sidebar_width_clamp_cleanly() {
        let metrics = Metrics::default();
        let store = UiStore::new();

        // Narrow window switches to single-pane layout before the chat pane collapses.
        assert!(UiStore::is_narrow_viewport(Pixels::from(620.0), metrics));
        // Wide window keeps split-pane layout.
        assert!(!UiStore::is_narrow_viewport(Pixels::from(1100.0), metrics));

        // On a wide viewport the default sidebar width fits comfortably.
        let wide_w = f32::from(store.effective_sidebar_width(Pixels::from(1200.0), metrics));
        assert!(wide_w >= f32::from(metrics.sidebar_width_drag_min()));
        assert!(wide_w <= f32::from(metrics.sidebar_width_drag_max()));

        // On a viewport tight enough to squeeze the chat pane below its floor, sidebar clamps.
        let min_w = f32::from(store.effective_sidebar_width(Pixels::from(620.0), metrics));
        assert_eq!(min_w, f32::from(metrics.sidebar_width_drag_min()));

        // At 720px the chat pane stays at least `chat_pane_min_width`.
        let clamped_w = f32::from(store.effective_sidebar_width(Pixels::from(720.0), metrics));
        assert!(clamped_w >= f32::from(metrics.sidebar_width_drag_min()));
        assert!(clamped_w <= f32::from(metrics.sidebar_width()));
    }
}
