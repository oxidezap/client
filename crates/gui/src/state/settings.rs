//! Settings screen state.

use gpui::{App, Context, WeakEntity, Window};

use oxidezap_core::LogLevel;

use super::WhatsAppApp;
use super::notices::Tone;
use crate::session::StorageUsage;
use crate::theme::{ActiveProductTheme as _, ThemeSettings, config};
use log::{error, info};

/// A destination in the settings nav.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SettingsSection {
    Account,
    #[default]
    Appearance,
    Notifications,
    AudioVideo,
    Privacy,
    Storage,
    Plugins,
    Advanced,
}

impl SettingsSection {
    pub const ALL: [Self; 8] = [
        Self::Account,
        Self::Appearance,
        Self::Notifications,
        Self::AudioVideo,
        Self::Privacy,
        Self::Storage,
        Self::Plugins,
        Self::Advanced,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Account => crate::tr!(Account),
            Self::Appearance => crate::tr!(Appearance),
            Self::Notifications => crate::tr!(NotificationsText),
            Self::AudioVideo => crate::tr!(AudioVideo),
            Self::Privacy => crate::tr!(PrivacyKeys),
            Self::Storage => crate::tr!(StorageMedia),
            Self::Plugins => crate::tr!(PluginsText),
            Self::Advanced => crate::tr!(Advanced),
        }
    }

    pub fn id(self) -> &'static str {
        match self {
            Self::Account => "account",
            Self::Appearance => "appearance",
            Self::Notifications => "notifications",
            Self::AudioVideo => "audio-video",
            Self::Privacy => "privacy",
            Self::Storage => "storage",
            Self::Plugins => "plugins",
            Self::Advanced => "advanced",
        }
    }
}

/// What the Settings screen is showing and editing.
pub struct SettingsState {
    pub section: SettingsSection,
    pub draft: ThemeSettings,
    pub original: ThemeSettings,
}

impl SettingsState {
    pub fn new(current: ThemeSettings) -> Self {
        Self {
            section: SettingsSection::default(),
            draft: current.clone(),
            original: current,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.draft.preset != self.original.preset
            || self.draft.mode != self.original.mode
            || self.draft.overrides != self.original.overrides
            || self.draft.palette != self.original.palette
            || self.draft.density != self.original.density
            || self.draft.font_size != self.original.font_size
            || self.draft.language != self.original.language
    }

    pub fn config_location(&self) -> Option<String> {
        config::config_location()
    }

    pub fn draft_json(&self) -> String {
        config::preview(&self.draft)
    }
}

/// The Settings screen, and the answers it is the only thing that shows.
pub struct Settings {
    open: Option<SettingsState>,
    storage: Option<StorageUsage>,
    log_level_asked: Option<LogLevel>,
    account_epoch: usize,
    pub(super) devices: super::call_devices::DeviceUi,
    pub(super) call_devices: oxidezap_core::CallDevicePreferences,
}

impl Settings {
    pub fn new() -> Self {
        Self {
            open: None,
            storage: None,
            log_level_asked: (crate::platform::log_store::is_ours()
                && oxidezap_logging::forced().is_none())
            .then(oxidezap_logging::stored)
            .flatten(),
            account_epoch: 0,
            call_devices: Default::default(),
            devices: Default::default(),
        }
    }

    pub fn state(&self) -> Option<&SettingsState> {
        self.open.as_ref()
    }

    pub fn is_open(&self) -> bool {
        self.open.is_some()
    }

    pub fn show(&mut self, state: SettingsState, cx: &mut Context<Self>) {
        self.open = Some(state);
        cx.notify();
    }

    pub fn close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.open.take().is_some() {
            self.devices.cancel_prepared_call();
            cx.notify();
            return true;
        }
        false
    }

    pub fn set_section(
        &mut self,
        section: SettingsSection,
        cx: &mut Context<Self>,
    ) -> Option<SettingsSection> {
        let open = self.open.as_mut()?;
        if open.section == section {
            return None;
        }
        open.section = section;
        cx.notify();
        Some(section)
    }

    pub fn storage(&self) -> Option<StorageUsage> {
        self.storage
    }

    pub fn epoch(&self) -> usize {
        self.account_epoch
    }

    pub fn measured(&mut self, usage: StorageUsage, epoch: usize, cx: &mut Context<Self>) {
        if self.take_measurement(usage, epoch) {
            cx.notify();
        }
    }

    fn take_measurement(&mut self, usage: StorageUsage, epoch: usize) -> bool {
        if self.account_epoch != epoch {
            return false;
        }
        self.storage = Some(usage);
        true
    }

    pub fn log_level_asked(&self) -> Option<LogLevel> {
        self.log_level_asked
    }

    pub fn remember_log_level(&mut self, level: LogLevel) {
        self.log_level_asked = Some(level);
    }

    pub fn forget(&mut self, cx: &mut Context<Self>) {
        self.depart();
        cx.notify();
    }

    fn depart(&mut self) {
        self.storage = None;
        self.devices.depart();
        self.account_epoch = self.account_epoch.wrapping_add(1);
    }

    pub fn adopt_reloaded_theme(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = &mut self.open else {
            return;
        };
        let system_is_dark = cx.product().system_is_dark();
        let loaded = cx.product().settings();
        if settings.is_dirty() {
            settings.draft.resolve_for_appearance(system_is_dark);
            settings.original.resolve_for_appearance(system_is_dark);
            let draft = settings.draft.clone();
            crate::theme::install(draft, cx);
            return;
        }
        settings.draft = loaded.clone();
        settings.original = loaded;
        cx.notify();
    }

    pub fn set_preset(
        &mut self,
        preset: crate::theme::Preset,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let system_is_dark = cx.product().system_is_dark();
        if let Some(settings) = &mut self.open {
            settings.draft.preset = preset;
            settings.draft.overrides = crate::theme::config::ThemeOverrides::default();
            settings.draft.resolve_for_appearance(system_is_dark);
        }
        self.apply_draft(window, cx);
    }

    #[allow(
        dead_code,
        reason = "called by M3b Appearance brightness mode selector"
    )]
    pub fn set_mode(
        &mut self,
        mode: crate::theme::ThemeMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let system_is_dark = cx.product().system_is_dark();
        if let Some(settings) = &mut self.open {
            settings.draft.mode = mode;
            settings.draft.resolve_for_appearance(system_is_dark);
        }
        self.apply_draft(window, cx);
    }

    pub fn set_language(
        &mut self,
        language: crate::i18n::Language,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = &mut self.open {
            settings.draft.language = language;
        }
        self.apply_draft(window, cx);
    }

    pub fn set_density(
        &mut self,
        density: crate::theme::metrics::Density,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(settings) = &mut self.open {
            settings.draft.density = density;
        }
        self.apply_draft(window, cx);
    }

    pub fn step_font_size(&mut self, delta: f32, window: &mut Window, cx: &mut Context<Self>) {
        use crate::theme::config::{MAX_FONT_SIZE, MIN_FONT_SIZE};
        let Some(settings) = &mut self.open else {
            return;
        };
        let next = (settings.draft.font_size + delta).clamp(MIN_FONT_SIZE, MAX_FONT_SIZE);
        if (next - settings.draft.font_size).abs() < f32::EPSILON {
            return;
        }
        settings.draft.font_size = next;
        self.apply_draft(window, cx);
    }

    pub fn apply_draft(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = &self.open else {
            return;
        };
        let draft = settings.draft.clone();
        crate::theme::install(draft, cx);
        window.refresh();
        cx.notify();
    }

    pub fn revert(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = &mut self.open else {
            return;
        };
        settings.draft = settings.original.clone();
        self.apply_draft(window, cx);
    }

    pub fn save(&mut self, cx: &mut Context<Self>) {
        let Some(settings) = &mut self.open else {
            return;
        };
        match crate::theme::config::save(&settings.draft) {
            Ok(location) => {
                info!("Wrote theme to {location}");
                settings.draft.problems.clear();
                settings.original = settings.draft.clone();
            }
            Err(err) => {
                error!("Could not save the theme: {err}");
                settings.draft.problems = vec![crate::tr!(save_failed, err)];
            }
        }
        cx.notify();
    }

    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let loaded = crate::theme::config::load();
        crate::theme::install(loaded.clone(), cx);
        if let Some(settings) = &mut self.open {
            settings.draft = loaded.clone();
            settings.original = loaded;
        }
        window.refresh();
        cx.notify();
    }
}

impl Default for Settings {
    fn default() -> Self {
        Self::new()
    }
}

impl WhatsAppApp {
    /// The Settings screen, when it is open.
    pub fn settings<'a>(&self, cx: &'a App) -> Option<&'a SettingsState> {
        self.settings.read(cx).state()
    }

    /// Whether a Settings screen is up.
    pub fn showing_settings(&self, cx: &App) -> bool {
        self.settings.read(cx).is_open()
    }

    pub(super) fn adopt_reloaded_theme(&mut self, cx: &mut gpui::App) {
        self.settings
            .update(cx, |settings, cx| settings.adopt_reloaded_theme(cx));
    }

    /// What the store and the media cache occupy, as last measured.
    pub fn storage_usage(&self, cx: &App) -> Option<StorageUsage> {
        self.settings.read(cx).storage()
    }

    /// Ask the daemon to measure again.
    pub fn refresh_storage_usage(&mut self, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let waiting = client.storage_usage();
        #[cfg(target_family = "wasm")]
        let account = client.account();
        let settings = self.settings.clone();
        let epoch = settings.read(cx).epoch();
        cx.spawn(async move |_: WeakEntity<Self>, cx| {
            #[cfg_attr(not(target_family = "wasm"), allow(unused_mut))]
            let Ok(mut usage) = waiting.await else {
                return;
            };
            #[cfg(target_family = "wasm")]
            {
                let (avatar_bytes, avatar_files) =
                    crate::session::avatar::avatar_cache_usage(account).await;
                usage.media_bytes = usage.media_bytes.saturating_add(avatar_bytes);
                usage.media_files = usage.media_files.saturating_add(avatar_files);
            }
            settings.update(cx, |settings, cx| settings.measured(usage, epoch, cx));
        })
        .detach();
    }

    pub fn stop_daemon_with_window(&self) {
        if !crate::platform::background::stops_daemon_on_exit() {
            return;
        }
        info!("the window is closing and the daemon is not meant to outlive it");
        match self.control() {
            Some(control) => control.shutdown_daemon(),
            None => crate::session::terminate_started_daemon(),
        }
    }

    /// Choose whether closing the window leaves the daemon running.
    pub fn set_keep_running(&mut self, keep: bool, cx: &mut Context<Self>) {
        if let Err(error) = crate::platform::background::set_keep_running(keep) {
            error!("could not remember the background choice: {error}");
            self.notify_user(error, Tone::Problem, cx);
        }
        cx.notify();
    }

    pub fn set_log_level(&mut self, level: LogLevel, cx: &mut Context<Self>) {
        oxidezap_logging::apply(level);
        self.settings
            .update(cx, |settings, _| settings.remember_log_level(level));
        let told_the_daemon = self.control().map(|client| client.set_log_level(level));

        let keeps_its_own = crate::platform::log_store::is_ours();
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            if !keeps_its_own {
                let daemon_answered = match told_the_daemon {
                    Some(answer) => answer.await.is_ok(),
                    None => false,
                };
                if daemon_answered {
                    return;
                }
            }
            if let Err(e) = crate::platform::log_store::remember(cx).await {
                log::warn!("the log level was changed but not stored: {e}");
                let _ = entity.update(cx, |app, cx| {
                    app.notify_user(
                        crate::tr!(LoggingAtThatLevelNowButTheChoiceWillNotSurviveARestart),
                        Tone::Problem,
                        cx,
                    );
                });
            }
        })
        .detach();
        cx.notify();
    }

    pub fn resend_log_level(&self, cx: &App) {
        let (Some(level), Some(client)) =
            (self.settings.read(cx).log_level_asked(), self.control())
        else {
            return;
        };
        let _answered = client.set_log_level(level);
    }

    /// Preferences saved for calls on this machine.
    pub fn call_device_preferences(&self, cx: &App) -> oxidezap_core::CallDevicePreferences {
        self.settings.read(cx).call_devices.clone()
    }

    /// Delete the cached media and re-measure.
    pub fn clear_media_cache(&mut self, cx: &mut Context<Self>) {
        let Some(client) = &self.client else {
            return;
        };
        let account = client.account();
        let cleared = client.clear_media_cache();
        let entity = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            if cleared.await.is_err() {
                return;
            }
            if let Err(error) = crate::session::avatar::clear_cache_storage(Some(account)).await {
                log::warn!("browser avatar cache clear failed: {error}");
                let _ = entity.update(cx, |app, cx| {
                    app.notify_user(
                        crate::tr!(
                            SomeCachedProfilePhotosCouldNotBeClearedFreeBrowserStorageAndTryAgain
                        ),
                        Tone::Problem,
                        cx,
                    );
                    app.refresh_storage_usage(cx);
                });
                return;
            }
            let _ = entity.update(cx, |app, cx| {
                app.avatar_manager.clear();
                app.last_avatar_window_fingerprint = None;
                crate::session::clear_image_sources();
                app.refresh_storage_usage(cx);
                cx.notify();
            });
        })
        .detach();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::i18n::Language;
    use crate::theme::metrics::Density;
    use crate::theme::{Preset, Rgb, ThemeMode};
    use gpui::{AppContext as _, IntoElement, Render, TestAppContext, div, px, size};

    #[test]
    fn settings_state_tracks_dirty_fields_and_serializes_draft() {
        let base = ThemeSettings::default();
        let mut state = SettingsState::new(base);
        assert!(!state.is_dirty());
        assert!(state.draft_json().contains("font_size"));

        // Toggling System -> Dark marks dirty even when System currently resolves dark.
        state.draft.mode = ThemeMode::Dark;
        assert!(state.is_dirty());
        state.draft.mode = state.original.mode;
        assert!(!state.is_dirty());

        state.draft.density = Density::Compact;
        assert!(state.is_dirty());
        state.draft.density = state.original.density;
        assert!(!state.is_dirty());

        state.draft.language = Language::Portuguese;
        assert!(state.is_dirty());
    }

    #[gpui::test]
    fn settings_entity_draft_step_revert_and_epoch_guard(cx: &mut TestAppContext) {
        cx.update(|cx| {
            gpui_component::init(cx);
            crate::theme::init(cx);
        });

        struct Dummy;
        impl Render for Dummy {
            fn render(&mut self, _: &mut Window, _: &mut gpui::Context<Self>) -> impl IntoElement {
                div()
            }
        }

        let handle = cx.open_window(size(px(800.0), px(600.0)), |_, _| Dummy);
        let settings_entity = cx.update(|cx| cx.new(|_| Settings::new()));

        handle
            .update(cx, |_, window, cx| {
                settings_entity.update(cx, |settings, cx| {
                    let mut initial = cx.product().settings();
                    initial
                        .overrides
                        .colors
                        .insert("ring".to_string(), Rgb(0xff8800));
                    initial.resolve_for_appearance(cx.product().system_is_dark());
                    settings.show(SettingsState::new(initial.clone()), cx);
                    assert!(settings.is_open());

                    // Changing brightness mode preserves overrides.
                    settings.set_mode(ThemeMode::Light, window, cx);
                    assert!(!cx.product().is_dark());
                    assert_eq!(
                        settings.state().unwrap().draft.overrides.colors.get("ring"),
                        Some(&Rgb(0xff8800))
                    );
                    assert_eq!(cx.product().palette.ring, Rgb(0xff8800));

                    // Changing preset clears overrides.
                    settings.set_preset(Preset::FluentCobalt, window, cx);
                    assert!(settings.state().unwrap().draft.overrides.is_empty());

                    settings.set_density(Density::Compact, window, cx);
                    settings.step_font_size(2.0, window, cx);
                    settings.set_language(Language::Portuguese, window, cx);
                    assert!(settings.state().unwrap().is_dirty());

                    // Step beyond max clamps safely.
                    settings.step_font_size(500.0, window, cx);
                    assert_eq!(
                        settings.state().unwrap().draft.font_size,
                        crate::theme::config::MAX_FONT_SIZE
                    );

                    // Revert restores original state.
                    settings.revert(window, cx);
                    assert!(!settings.state().unwrap().is_dirty());
                    assert_eq!(settings.state().unwrap().draft.preset, initial.preset);
                    assert_eq!(settings.state().unwrap().draft.mode, initial.mode);
                    assert_eq!(settings.state().unwrap().draft.density, initial.density);
                    assert_eq!(settings.state().unwrap().draft.language, initial.language);

                    // Storage epoch guard ignores stale measurement after depart().
                    let epoch = settings.epoch();
                    settings.depart();
                    assert!(!settings.take_measurement(
                        StorageUsage {
                            database_bytes: 100,
                            media_bytes: 200,
                            media_files: 2,
                        },
                        epoch,
                    ));
                    assert!(settings.take_measurement(
                        StorageUsage {
                            database_bytes: 100,
                            media_bytes: 200,
                            media_files: 2,
                        },
                        settings.epoch(),
                    ));
                });
            })
            .unwrap();
    }
}
