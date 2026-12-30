use gpui::{
    App, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    StatefulInteractiveElement as _, Styled as _, Window, div, prelude::FluentBuilder as _, svg,
};

use crate::i18n::Language;
use crate::platform::prefs::Preference;
use crate::stores;
use crate::theme::{self, ActiveProductTheme as _, ActiveTheme as _, Preset, metrics::Density};
use crate::widgets::{
    Button, Divider, Heading, IconName, PillOption, PillToggle, Relevancy, Text, TextScale,
};

fn change(edit: Preference, window: &mut Window, cx: &mut App) {
    stores::ui(cx).update(cx, |ui, cx| {
        let mut settings = cx.product().settings();
        match edit {
            Preference::Mode(mode) => return ui.set_theme_mode(mode, window, cx),
            Preference::Language(language) => return ui.set_language(language, window, cx),
            Preference::Preset(preset) => settings.preset = preset,
            Preference::Density(density) => settings.density = density,
            Preference::FontSize(size) => settings.font_size = size,
        }
        let previous = stores::UiStore::snapshot_colors(cx);
        theme::install(settings, cx);
        ui.apply_reloaded_theme(previous, cx);
        window.refresh();
    });
    crate::hooks::theme_watch::persist_preference(edit, cx);
}

pub fn render_settings(cx: &App) -> impl IntoElement + use<> {
    let t = cx.theme();
    let product = cx.product();
    let m = product.metrics;
    let size = product.base_font_size();
    let label = |text: &'static str| {
        Text::new(text)
            .scale(TextScale::Meta)
            .medium()
            .relevancy(Relevancy::Muted)
    };
    let language = PillToggle::new(
        Language::current(),
        [
            PillOption::label(Language::English, "lang-en", "English"),
            PillOption::label(Language::Portuguese, "lang-pt", "Português"),
            PillOption::label(Language::Spanish, "lang-es", "Español"),
        ],
    )
    .full_width()
    .on_select(|value, w, cx| change(Preference::Language(value), w, cx));
    let density = PillToggle::new(
        m.density(),
        [
            PillOption::label(Density::Compact, "density-compact", crate::tr!(Compact)),
            PillOption::label(
                Density::Comfortable,
                "density-comfortable",
                crate::tr!(Comfortable),
            ),
        ],
    )
    .full_width()
    .on_select(|value, w, cx| change(Preference::Density(value), w, cx));
    let font_step = |id: &'static str, title: &'static str, delta: f32| {
        let next = (size + delta).clamp(theme::config::MIN_FONT_SIZE, theme::config::MAX_FONT_SIZE);
        Button::new(id, title)
            .secondary()
            .disabled(next == size)
            .on_click(move |w, cx| change(Preference::FontSize(next), w, cx))
    };
    let fonts = div()
        .flex()
        .items_center()
        .justify_between()
        .child(label(crate::tr!(BaseFontSize)))
        .child(
            div()
                .flex()
                .items_center()
                .gap(m.space_md())
                .child(font_step("smaller-text", "−", -1.0))
                .child(Text::new(size.to_string()))
                .child(font_step("larger-text", "+", 1.0)),
        );
    let hover = t.list_hover;
    let presets = div()
        .debug_selector(|| "settings-presets".into())
        .flex()
        .flex_col()
        .gap(m.space_xs())
        .children(Preset::ALL.chunks(2).map(|pair| {
            div()
                .flex()
                .gap(m.space_sm())
                .children(pair.iter().copied().map(|preset| {
                    let active = product.preset == preset;
                    let palette = preset.palette(product.is_dark());
                    div()
                        .id(preset.id())
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .gap(m.space_sm())
                        .p(m.space_md())
                        .rounded(t.radius_md)
                        .border_1()
                        .border_color(if active { t.ring } else { t.border_subtle })
                        .bg(if active { t.list_active } else { t.elevated })
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover))
                        .on_click(move |_, w, cx| change(Preference::Preset(preset), w, cx))
                        .child(
                            div()
                                .size(m.icon_small())
                                .flex_shrink_0()
                                .rounded_full()
                                .bg(product.hsla(palette.primary))
                                .border_1()
                                .border_color(t.border),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(m.text_secondary())
                                .text_color(t.foreground)
                                .child(preset.label()),
                        )
                        .when(active, |button| {
                            button.child(
                                svg()
                                    .path(IconName::Check.path())
                                    .size(m.icon_small())
                                    .flex_shrink_0()
                                    .text_color(t.primary),
                            )
                        })
                }))
        }));
    div()
        .id("page-settings")
        .size_full()
        .flex()
        .flex_col()
        .min_h(Pixels::ZERO)
        .child(
            div()
                .px(m.space_xl())
                .py(m.space_lg())
                .child(Heading::title(crate::tr!(Settings))),
        )
        .child(Divider::new())
        .child(
            div()
                .id("settings-scroll")
                .flex_1()
                .min_h(Pixels::ZERO)
                .overflow_y_scroll()
                .flex()
                .flex_col()
                .items_center()
                .p(m.space_xl())
                .child(
                    div()
                        .debug_selector(|| "settings-appearance".into())
                        .w_full()
                        .max_w(m.reading_width())
                        .flex_shrink_0()
                        .flex()
                        .flex_col()
                        .gap(m.space_md())
                        .child(label(crate::tr!(LanguageLabel)))
                        .child(language)
                        .child(label(crate::tr!(AppearanceLabel)))
                        .child(super::quick_prefs::appearance_toggle(cx, true).full_width())
                        .child(label(crate::tr!(Density)))
                        .child(density)
                        .child(fonts)
                        .child(Divider::new())
                        .child(label(crate::tr!(ThemePreset)))
                        .child(presets),
                ),
        )
}
