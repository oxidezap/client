//! Appearance settings: theme presets, density, font size, language, and theme.json preview.

use gpui::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Icon, IconName, Selectable as _};

use super::panes::{group, label};
use crate::state::{SettingsState, WhatsAppApp};
use crate::theme::config::{MAX_FONT_SIZE, MIN_FONT_SIZE};
use crate::theme::metrics::Density;
use crate::theme::{ActiveProductTheme as _, Metrics, Palette, Preset};
use crate::ui::ActionButton;

pub fn render(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .w_full()
        .min_w(Pixels::ZERO)
        .flex()
        .flex_col()
        .gap(metrics.space_xxl())
        .max_w(metrics.reading_width())
        .child(render_language(settings, entity.clone(), metrics, cx))
        .child(render_presets(settings, entity.clone(), metrics, cx))
        .child(render_density(settings, entity.clone(), metrics, cx))
        .child(render_font_size(settings, entity.clone(), metrics, cx))
        .child(render_theme_file(settings, entity, metrics, cx))
}

fn render_presets(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let active = settings.draft.preset;
    let is_custom = settings.draft.palette != active.palette();

    group(
        label(crate::tr!(ThemePreset), metrics, cx),
        div()
            .flex()
            .flex_wrap()
            .gap(metrics.space_lg())
            .children(Preset::ALL.into_iter().map(|preset| {
                render_preset_card(
                    preset,
                    preset == active && !is_custom,
                    entity.clone(),
                    metrics,
                    cx,
                )
            }))
            .when(is_custom, |el| el.child(render_custom_card(metrics, cx))),
        metrics,
    )
}

fn render_preset_card(
    preset: Preset,
    is_selected: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let palette = preset.palette();

    Button::new(SharedString::from(format!("preset-{}", preset.id())))
        .ghost()
        .selected(is_selected)
        .w(metrics.preset_card_width())
        .h_auto()
        .p(metrics.space_md())
        .rounded(metrics.radius_lg())
        .border_1()
        .map(|el| {
            if is_selected {
                el.border_color(cx.theme().primary)
                    .bg(cx.theme().list_active)
            } else {
                el.border_color(cx.theme().border)
            }
        })
        .child(
            div()
                .w_full()
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .child(render_swatch(&palette, metrics, cx))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_md())
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().foreground)
                        .child(preset.label())
                        .when(is_selected, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(metrics.icon_small())
                                    .text_color(cx.theme().primary),
                            )
                        }),
                ),
        )
        .cursor_pointer()
        .on_click(move |_, window, cx| {
            entity.update(cx, |app, cx| app.set_theme_preset(preset, window, cx));
        })
}

fn render_swatch(palette: &Palette, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let product = cx.product();
    let hsla = |c| product.hsla(c);
    let bar = |colour: Hsla, width: f32| {
        div()
            .h(metrics.space_sm())
            .w(gpui::relative(width))
            .rounded_full()
            .bg(colour)
    };

    div()
        .w_full()
        .h(metrics.preset_preview_height())
        .rounded(metrics.radius_md())
        .overflow_hidden()
        .flex()
        .border_1()
        .border_color(hsla(palette.border))
        .bg(hsla(palette.background))
        .child(
            div()
                .w(gpui::relative(0.32))
                .h_full()
                .bg(hsla(palette.sidebar)),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .p(metrics.space_md())
                .flex()
                .flex_col()
                .justify_center()
                .gap(metrics.space_sm())
                .child(bar(hsla(palette.message_received), 0.7))
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .child(bar(hsla(palette.message_sent), 0.55)),
                )
                .child(bar(hsla(palette.primary), 0.3)),
        )
}

fn render_custom_card(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .w(metrics.preset_card_width())
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .p(metrics.space_md())
        .rounded(metrics.radius_lg())
        .border_1()
        .border_color(cx.theme().primary)
        .bg(cx.theme().list_active)
        .child(
            div()
                .w_full()
                .h(metrics.preset_preview_height())
                .rounded(metrics.radius_md())
                .flex()
                .flex_col()
                .items_center()
                .justify_center()
                .gap(metrics.space_xs())
                .bg(cx.theme().background)
                .border_1()
                .border_color(cx.theme().border)
                .child(
                    Icon::new(IconName::Palette)
                        .size(metrics.icon())
                        .text_color(cx.theme().primary),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(EditedByHand)),
                ),
        )
        .child(
            div()
                .w_full()
                .text_size(metrics.text_small())
                .text_color(cx.theme().foreground)
                .child(crate::tr!(Custom)),
        )
}

fn render_density(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let active = settings.draft.density;

    group(
        label(crate::tr!(Density), metrics, cx),
        div()
            .flex()
            .flex_wrap()
            .gap(metrics.space_md())
            .children(Density::ALL.into_iter().map(|density| {
                let entity = entity.clone();
                Button::new(SharedString::from(format!("density-{}", density.id())))
                    .label(density.label())
                    .outline()
                    .selected(density == active)
                    .px(metrics.space_xl())
                    .py(metrics.space_md())
                    .rounded(metrics.radius_md())
                    .text_size(metrics.text_small())
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        entity.update(cx, |app, cx| app.set_theme_density(density, window, cx));
                    })
            })),
        metrics,
    )
}

fn render_font_size(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let size = settings.draft.font_size;
    let smaller = entity.clone();
    let larger = entity;

    group(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(metrics.space_lg())
            .child(label(crate::tr!(BaseFontSize), metrics, cx))
            .child(
                div()
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics.text_meta())
                    .text_color(cx.theme().foreground)
                    .child(format!("{size:.0}px")),
            ),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .child(
                div()
                    .debug_selector(|| "settings-font-controls".into())
                    .w_full()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(
                        ActionButton::new("font-smaller")
                            .outline()
                            .small(true)
                            .icon(IconName::Minus)
                            .tooltip(crate::tr!(Smaller))
                            .disabled(size <= MIN_FONT_SIZE)
                            .on_click(move |_, window, cx| {
                                smaller.update(cx, |app, cx| app.step_font_size(-1.0, window, cx));
                            }),
                    )
                    .child(render_scale(size, metrics, cx))
                    .child(
                        ActionButton::new("font-larger")
                            .outline()
                            .small(true)
                            .icon(IconName::Plus)
                            .tooltip(crate::tr!(Larger))
                            .disabled(size >= MAX_FONT_SIZE)
                            .on_click(move |_, window, cx| {
                                larger.update(cx, |app, cx| app.step_font_size(1.0, window, cx));
                            }),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "settings-font-description".into())
                    .min_w(Pixels::ZERO)
                    .text_size(metrics.text_small())
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::tr!(SpacingControlsAndIconsScaleWithThisNotJustText)),
            ),
        metrics,
    )
}

fn render_scale(size: f32, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let fraction = ((size - MIN_FONT_SIZE) / (MAX_FONT_SIZE - MIN_FONT_SIZE)).clamp(0.0, 1.0);

    div()
        .flex_1()
        .h(metrics.space_xs())
        .rounded_full()
        .bg(cx.theme().secondary)
        .child(
            div()
                .h_full()
                .w(gpui::relative(fraction))
                .rounded_full()
                .bg(cx.theme().primary),
        )
}

fn render_theme_file(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let path = settings
        .config_location()
        .unwrap_or_else(|| crate::tr!(NowhereToKeepAThemeOnThisPlatform).to_string());
    let problems = settings.draft.problems.clone();
    let is_dirty = settings.is_dirty();

    let save_entity = entity.clone();
    let reload_entity = entity.clone();
    let revert_entity = entity;

    group(
        div()
            .debug_selector(|| "settings-theme-file-header".into())
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap(metrics.space_lg())
            .child(label(crate::tr!(ThemeFile), metrics, cx))
            .child(
                div()
                    .debug_selector(|| "settings-theme-file-actions".into())
                    .flex()
                    .flex_wrap()
                    .gap(metrics.space_md())
                    .when(is_dirty, |el| {
                        el.child(
                            ActionButton::new("theme-revert")
                                .ghost()
                                .small(true)
                                .label(crate::tr!(Revert))
                                .on_click(move |_, window, cx| {
                                    revert_entity
                                        .update(cx, |app, cx| app.revert_theme(window, cx));
                                }),
                        )
                    })
                    .child(
                        ActionButton::new("theme-reload")
                            .outline()
                            .small(true)
                            .label(crate::tr!(Reload))
                            .tooltip(crate::tr!(ReReadTheFileFromDisk))
                            .on_click(move |_, window, cx| {
                                reload_entity.update(cx, |app, cx| app.reload_theme(window, cx));
                            }),
                    )
                    .child(
                        ActionButton::new("theme-save")
                            .primary()
                            .small(true)
                            .label(crate::tr!(Save))
                            .disabled(!is_dirty)
                            .on_click(move |_, _window, cx| {
                                save_entity.update(cx, |app, cx| app.save_theme(cx));
                            }),
                    ),
            ),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .child(
                div()
                    .id("theme-location")
                    .min_w(Pixels::ZERO)
                    .overflow_x_scroll()
                    .p(metrics.space_lg())
                    .rounded(metrics.radius_md())
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(cx.theme().border)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics.text_meta())
                    .text_color(cx.theme().muted_foreground)
                    .child(path),
            )
            .child(
                div()
                    .id("theme-json")
                    .min_w(Pixels::ZERO)
                    .overflow_x_scroll()
                    .max_h(metrics.config_block_height())
                    .overflow_y_scroll()
                    .p(metrics.space_lg())
                    .rounded(metrics.radius_md())
                    .bg(cx.theme().background)
                    .border_1()
                    .border_color(cx.theme().border)
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics.text_micro())
                    .text_color(cx.theme().muted_foreground)
                    .child(settings.draft_json()),
            )
            .when(!problems.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .p(metrics.space_lg())
                        .rounded(metrics.radius_md())
                        .bg(cx.theme().warning.opacity(0.12))
                        .border_1()
                        .border_color(cx.theme().warning.opacity(0.4))
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .text_size(metrics.text_small())
                                .text_color(cx.theme().warning)
                                .child(
                                    Icon::new(IconName::TriangleAlert).size(metrics.icon_small()),
                                )
                                .child(crate::tr!(ThemeWarning)),
                        )
                        .children(problems.into_iter().map(|problem| {
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_micro())
                                .text_color(cx.theme().muted_foreground)
                                .child(problem)
                        })),
                )
            }),
        metrics,
    )
}

fn render_language(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    group(
        label(crate::tr!(Language), metrics, cx),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .child(div().flex().flex_wrap().gap(metrics.space_md()).children(
                crate::i18n::Language::ALL.into_iter().map(|language| {
                    let entity = entity.clone();
                    ActionButton::new(SharedString::from(format!("language-{}", language.code())))
                        .outline()
                        .label(language.name())
                        .selected(settings.draft.language == language)
                        .on_click(move |_, window, cx| {
                            entity.update(cx, |app, cx| app.set_language(language, window, cx));
                        })
                }),
            ))
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::tr!(
                        LanguageChangesApplyImmediatelySaveToKeepThisChoice
                    )),
            ),
        metrics,
    )
}
