//! Quick appearance (icon-only travelling switch) and language (floating dropdown) controls.

use std::sync::Arc;

use gpui::{App, Entity, IntoElement, RenderOnce, Window};

use crate::i18n::Language;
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
        let mode = cx.product().mode;
        let ui_store = stores::ui(cx);
        let (mode_seq, prev_mode_ix, mode_active) = {
            let u = ui_store.read(cx);
            (u.mode_seq(), u.prev_mode_index(), u.mode_switch_active())
        };

        let mode_options = [
            PillOption::icon(ThemeMode::System, "intro-theme-system", IconName::Monitor),
            PillOption::icon(ThemeMode::Light, "intro-theme-light", IconName::Sun),
            PillOption::icon(ThemeMode::Dark, "intro-theme-dark", IconName::Moon),
        ];

        let ui_for_mode = ui_store.clone();
        let ui_for_lang = ui_store;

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
                    .child(
                        PillToggle::new(mode, mode_options)
                            .transition(mode_seq, prev_mode_ix, mode_active)
                            .on_select(move |next, window, cx| {
                                ui_for_mode
                                    .update(cx, |ui, cx| ui.set_theme_mode(next, window, cx));
                            }),
                    ),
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
                        }),
                    ),
            )
    }
}
