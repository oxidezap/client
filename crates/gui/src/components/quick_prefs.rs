//! Quick appearance (icon-only travelling switch) and language (floating dropdown) controls.

use std::sync::Arc;

use gpui::{App, Entity, IntoElement, RenderOnce, Window};

use crate::i18n::Language;
use crate::platform::prefs::Preference;
use crate::stores;
use crate::theme::{ActiveProductTheme as _, ThemeMode};
use crate::widgets::{
    Align, ContentBox, Dropdown, DropdownItem, DropdownState, IconName, PillOption, PillToggle,
    Relevancy, Rhythm, Stack, SubElement, Text, TextScale,
};

/// Compact preference block wired directly to [`stores::ui`].
#[derive(IntoElement)]
pub struct QuickPrefsBar {
    language_dropdown: Entity<DropdownState>,
    language_items: Arc<[DropdownItem]>,
}

impl QuickPrefsBar {
    pub fn new(
        language_dropdown: Entity<DropdownState>,
        language_items: Arc<[DropdownItem]>,
    ) -> Self {
        Self {
            language_dropdown,
            language_items,
        }
    }
}

impl SubElement for QuickPrefsBar {}

impl RenderOnce for QuickPrefsBar {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let ui_for_lang = stores::ui(cx);
        Stack::new()
            .rhythm(Rhythm::Relaxed)
            .child(
                ContentBox::row()
                    .align(Align::Center)
                    .rhythm(Rhythm::Normal)
                    .child(
                        ContentBox::column().expand().child(
                            Text::new(crate::tr!(AppearanceLabel))
                                .scale(TextScale::Meta)
                                .relevancy(Relevancy::Muted)
                                .medium(),
                        ),
                    )
                    .child(appearance_toggle(cx, false)),
            )
            .child(
                ContentBox::column()
                    .align(Align::Stretch)
                    .rhythm(Rhythm::Tight)
                    .child(
                        Text::new(crate::tr!(LanguageLabel))
                            .scale(TextScale::Meta)
                            .relevancy(Relevancy::Muted)
                            .medium(),
                    )
                    .child(
                        Dropdown::new(
                            "intro-language-dropdown",
                            self.language_dropdown,
                            self.language_items,
                        )
                        .leading_icon(IconName::Globe)
                        .on_select(move |code, window, cx| {
                            let next = match code.as_ref() {
                                "pt" => Language::Portuguese,
                                "es" => Language::Spanish,
                                _ => Language::English,
                            };
                            ui_for_lang.update(cx, |ui, cx| ui.set_language(next, window, cx));
                            crate::hooks::theme_watch::persist_preference(
                                Preference::Language(next),
                                cx,
                            );
                        }),
                    ),
            )
    }
}

pub fn appearance_toggle(cx: &App, labels: bool) -> PillToggle<ThemeMode> {
    let ui = stores::ui(cx);
    let state = ui.read(cx);
    let options = if labels {
        [
            PillOption::label(
                ThemeMode::System,
                "profile-theme-system",
                crate::tr!(ThemeModeSystem),
            ),
            PillOption::label(
                ThemeMode::Light,
                "profile-theme-light",
                crate::tr!(ThemeModeLight),
            ),
            PillOption::label(
                ThemeMode::Dark,
                "profile-theme-dark",
                crate::tr!(ThemeModeDark),
            ),
        ]
    } else {
        [
            PillOption::icon(ThemeMode::System, "intro-theme-system", IconName::Monitor),
            PillOption::icon(ThemeMode::Light, "intro-theme-light", IconName::Sun),
            PillOption::icon(ThemeMode::Dark, "intro-theme-dark", IconName::Moon),
        ]
    };
    PillToggle::new(cx.product().mode, options)
        .transition(
            state.mode_seq(),
            state.prev_mode_index(),
            state.mode_switch_active(),
        )
        .on_select(move |next, window, cx| {
            ui.update(cx, |ui, cx| ui.set_theme_mode(next, window, cx));
            crate::hooks::theme_watch::persist_preference(Preference::Mode(next), cx);
        })
}
