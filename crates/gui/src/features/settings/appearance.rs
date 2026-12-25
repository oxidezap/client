//! Appearance settings: live preview, brightness mode, theme presets, density, font size, language, and theme.json inspector.

use gpui::{
    App, Entity, Hsla, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Icon, IconName, Selectable as _};
use oxidezap_core::MessageStatus;

use super::panes::{group, label};
use crate::state::{SettingsState, WhatsAppApp};
use crate::theme::config::{MAX_FONT_SIZE, MIN_FONT_SIZE};
use crate::theme::metrics::Density;
use crate::theme::{ActiveProductTheme as _, Metrics, Palette, Preset, ThemeMode};
use crate::ui::{
    ActionButton, AvatarNode, Card, Presence, RadiusRole, SpacingScale, StatusTicks, SurfaceRole,
    parts,
};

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
        .child(render_live_preview(settings, metrics, cx))
        .child(render_brightness_mode(
            settings,
            entity.clone(),
            metrics,
            cx,
        ))
        .child(render_presets(settings, entity.clone(), metrics, cx))
        .child(render_density(settings, entity.clone(), metrics, cx))
        .child(render_font_size(settings, entity.clone(), metrics, cx))
        .child(render_language(settings, entity.clone(), metrics, cx))
        .child(render_theme_file(settings, entity, metrics, cx))
}

fn render_live_preview(
    settings: &SettingsState,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let product = cx.product();
    let is_custom = !settings.draft.overrides.is_empty();
    let badge_text = if is_custom {
        format!("{} · {}", crate::tr!(Custom), settings.draft.mode.label())
    } else {
        format!(
            "{} · {}",
            settings.draft.preset.label(),
            settings.draft.mode.label()
        )
    };

    group(
        label(crate::tr!(Preview), metrics, cx),
        div()
            .id("appearance-live-preview")
            .w_full()
            .rounded(metrics.radius_xl())
            .overflow_hidden()
            .bg(theme.background)
            .border_1()
            .border_color(theme.border)
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .bg(theme.sidebar)
                    .border_b_1()
                    .border_color(parts::border_subtle(cx))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(metrics.space_md())
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(metrics.space_md())
                            .min_w(Pixels::ZERO)
                            .child(
                                AvatarNode::new(
                                    "appearance-preview-peer",
                                    "OxideZap",
                                    metrics.avatar_inline(),
                                )
                                .on(theme.sidebar)
                                .presence(Some(Presence::Online)),
                            )
                            .child(
                                parts::detail_stack()
                                    .gap(metrics.space_xxs())
                                    .child(
                                        parts::one_line()
                                            .text_size(metrics.text_secondary())
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.foreground)
                                            .child("OxideZap"),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap(metrics.space_xs())
                                            .child(
                                                div()
                                                    .size(metrics.dot())
                                                    .rounded_full()
                                                    .bg(parts::online(cx)),
                                            )
                                            .child(
                                                div()
                                                    .text_size(metrics.text_micro())
                                                    .font_weight(gpui::FontWeight::MEDIUM)
                                                    .text_color(parts::online(cx))
                                                    .child(crate::tr!(PreviewOnline)),
                                            ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .px(metrics.space_md())
                            .py(metrics.space_xxs())
                            .rounded_full()
                            .bg(parts::primary_soft(cx))
                            .border_1()
                            .border_color(theme.primary.opacity(0.35))
                            .font_family(theme.mono_font_family.clone())
                            .text_size(metrics.text_micro())
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .child(badge_text),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .p(metrics.space_lg())
                    .bg(theme.background)
                    .flex()
                    .flex_col()
                    .gap(metrics.space_md())
                    .child(
                        div().w_full().flex().justify_start().child(
                            div()
                                .max_w(metrics.bubble_max_width_compact())
                                .px(metrics.bubble_padding_x())
                                .py(metrics.bubble_padding_y())
                                .rounded(metrics.radius_lg())
                                .rounded_tl(metrics.radius_bubble_tail())
                                .bg(product.message_received())
                                .border_1()
                                .border_color(parts::border_subtle(cx))
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xxs())
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .line_height(metrics.line_height_body())
                                        .text_color(product.on_message_received())
                                        .child(crate::tr!(PreviewIncoming)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .font_family(theme.mono_font_family.clone())
                                        .text_size(metrics.text_micro())
                                        .line_height(metrics.line_height_meta())
                                        .text_color(product.message_received_meta())
                                        .child("19:42"),
                                ),
                        ),
                    )
                    .child(
                        div().w_full().flex().justify_end().child(
                            div()
                                .max_w(metrics.bubble_max_width_compact())
                                .px(metrics.bubble_padding_x())
                                .py(metrics.bubble_padding_y())
                                .rounded(metrics.radius_lg())
                                .rounded_tr(metrics.radius_bubble_tail())
                                .bg(product.message_sent())
                                .flex()
                                .flex_col()
                                .gap(metrics.space_xxs())
                                .child(
                                    div()
                                        .text_size(metrics.text_body())
                                        .line_height(metrics.line_height_body())
                                        .text_color(product.on_message_sent())
                                        .child(crate::tr!(PreviewOutgoing)),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .justify_end()
                                        .gap(metrics.space_xs())
                                        .child(
                                            div()
                                                .font_family(theme.mono_font_family.clone())
                                                .text_size(metrics.text_micro())
                                                .line_height(metrics.line_height_meta())
                                                .text_color(product.message_sent_meta())
                                                .child("19:43"),
                                        )
                                        .child(
                                            StatusTicks::new(
                                                MessageStatus::Read,
                                                metrics.icon_small(),
                                            )
                                            .on_accent(true),
                                        ),
                                ),
                        ),
                    ),
            ),
        metrics,
    )
}

fn render_brightness_mode(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let active_mode = settings.draft.mode;
    let hover = theme.list_hover;

    group(
        label(crate::tr!(BrightnessMode), metrics, cx),
        div()
            .w_full()
            .p(metrics.space_xs())
            .rounded(metrics.radius_lg())
            .bg(theme.popover)
            .border_1()
            .border_color(parts::border_subtle(cx))
            .flex()
            .items_center()
            .gap(metrics.space_xs())
            .children(ThemeMode::ALL.into_iter().map(|mode| {
                let selected = mode == active_mode;
                let entity = entity.clone();

                div()
                    .id(SharedString::from(format!("theme-mode-{}", mode.id())))
                    .flex_1()
                    .py(metrics.space_sm())
                    .px(metrics.space_md())
                    .rounded(metrics.radius_md())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(metrics.text_small())
                    .font_weight(if selected {
                        gpui::FontWeight::SEMIBOLD
                    } else {
                        gpui::FontWeight::MEDIUM
                    })
                    .map(|el| {
                        if selected {
                            el.bg(theme.primary).text_color(theme.primary_foreground)
                        } else {
                            el.text_color(theme.muted_foreground)
                                .hover(move |s| s.bg(hover))
                        }
                    })
                    .cursor_pointer()
                    .on_click(move |_, window, cx| {
                        entity.update(cx, |app, cx| app.set_theme_mode(mode, window, cx));
                    })
                    .child(mode.label())
            })),
        metrics,
    )
}

fn render_presets(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let active = settings.draft.preset;
    let is_custom = !settings.draft.overrides.is_empty();

    group(
        label(crate::tr!(ThemePreset), metrics, cx),
        div()
            .flex()
            .flex_wrap()
            .gap(metrics.space_md())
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
    let theme = cx.theme();
    let palette = preset.palette(cx.product().is_dark());
    let primary_dot = cx.product().hsla(palette.primary);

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
                el.border_color(theme.primary).bg(theme.list_active)
            } else {
                el.border_color(parts::border_subtle(cx)).bg(theme.popover)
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
                        .gap(metrics.space_sm())
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .child(
                                    div()
                                        .size(metrics.space_md())
                                        .flex_shrink_0()
                                        .rounded_full()
                                        .bg(primary_dot),
                                )
                                .child(
                                    parts::one_line()
                                        .text_size(metrics.text_small())
                                        .font_weight(if is_selected {
                                            gpui::FontWeight::SEMIBOLD
                                        } else {
                                            gpui::FontWeight::MEDIUM
                                        })
                                        .text_color(theme.foreground)
                                        .child(preset.label()),
                                ),
                        )
                        .when(is_selected, |el| {
                            el.child(
                                Icon::new(IconName::Check)
                                    .size(metrics.icon_small())
                                    .flex_shrink_0()
                                    .text_color(theme.primary),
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
    let subtle_border = hsla(palette.border_subtle);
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
        .border_color(subtle_border)
        .bg(hsla(palette.background))
        .child(
            div()
                .w(metrics.space_sm())
                .h_full()
                .bg(hsla(palette.rail))
                .border_r_1()
                .border_color(subtle_border),
        )
        .child(
            div()
                .w(gpui::relative(0.28))
                .h_full()
                .bg(hsla(palette.sidebar))
                .border_r_1()
                .border_color(subtle_border),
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
                .child(
                    bar(hsla(palette.message_received), 0.72)
                        .border_1()
                        .border_color(subtle_border),
                )
                .child(
                    div()
                        .flex()
                        .justify_end()
                        .child(bar(hsla(palette.message_sent), 0.60)),
                )
                .child(bar(hsla(palette.primary), 0.32)),
        )
}

fn render_custom_card(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .w(metrics.preset_card_width())
        .flex()
        .flex_col()
        .gap(metrics.space_md())
        .p(metrics.space_md())
        .rounded(metrics.radius_lg())
        .border_1()
        .border_color(theme.primary)
        .bg(theme.list_active)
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
                .bg(theme.background)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .child(
                    Icon::new(IconName::Palette)
                        .size(metrics.icon())
                        .text_color(theme.primary),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(theme.muted_foreground)
                        .child(crate::tr!(EditedByHand)),
                ),
        )
        .child(
            div()
                .w_full()
                .text_size(metrics.text_small())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(crate::tr!(Custom)),
        )
}

fn render_density(
    settings: &SettingsState,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let active = settings.draft.density;
    let hover = theme.list_hover;

    group(
        label(crate::tr!(Density), metrics, cx),
        div()
            .w_full()
            .flex()
            .flex_wrap()
            .gap(metrics.space_md())
            .children(
                [Density::Comfortable, Density::Compact]
                    .into_iter()
                    .map(|density| {
                        let selected = density == active;
                        let entity = entity.clone();
                        let description = match density {
                            Density::Comfortable => crate::tr!(ComfortableDescription),
                            Density::Compact => crate::tr!(CompactDescription),
                        };
                        let bar_height = match density {
                            Density::Comfortable => metrics.space_sm(),
                            Density::Compact => metrics.space_xs(),
                        };
                        let bar_gap = match density {
                            Density::Comfortable => metrics.space_xs(),
                            Density::Compact => metrics.space_xxs(),
                        };

                        div()
                            .id(SharedString::from(format!("density-{}", density.id())))
                            .flex_1()
                            .min_w(metrics.preset_card_width())
                            .p(metrics.space_lg())
                            .rounded(metrics.radius_lg())
                            .border_1()
                            .map(|el| {
                                if selected {
                                    el.bg(parts::primary_soft(cx)).border_color(theme.primary)
                                } else {
                                    el.bg(theme.popover)
                                        .border_color(parts::border_subtle(cx))
                                        .hover(move |s| s.bg(hover))
                                }
                            })
                            .flex()
                            .flex_col()
                            .gap(metrics.space_md())
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                entity.update(cx, |app, cx| {
                                    app.set_theme_density(density, window, cx)
                                });
                            })
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(bar_gap)
                                    .child(
                                        div()
                                            .h(bar_height)
                                            .w(gpui::relative(0.55))
                                            .rounded_full()
                                            .bg(if selected {
                                                theme.primary
                                            } else {
                                                theme.border
                                            }),
                                    )
                                    .child(
                                        div()
                                            .h(bar_height)
                                            .w(gpui::relative(0.38))
                                            .rounded_full()
                                            .bg(parts::border_subtle(cx)),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_xxs())
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(if selected {
                                                theme.primary
                                            } else {
                                                theme.foreground
                                            })
                                            .child(density.label()),
                                    )
                                    .child(
                                        div()
                                            .text_size(metrics.text_small())
                                            .text_color(theme.muted_foreground)
                                            .child(description),
                                    ),
                            )
                    }),
            ),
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
                    .px(metrics.space_sm())
                    .py(metrics.space_xxs())
                    .rounded(metrics.radius_sm())
                    .bg(cx.theme().secondary)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .font_family(cx.theme().mono_font_family.clone())
                    .text_size(metrics.text_meta())
                    .text_color(cx.theme().foreground)
                    .child(format!("{size:.0}px")),
            ),
        Card::new(metrics)
            .surface(SurfaceRole::Secondary)
            .padding(SpacingScale::Lg)
            .gap(SpacingScale::Md)
            .radius(RadiusRole::Lg)
            .bordered(true)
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
        .h(metrics.space_sm())
        .rounded_full()
        .bg(cx.theme().background)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .overflow_hidden()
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
                    .w_full()
                    .p(metrics.space_lg())
                    .rounded(metrics.radius_md())
                    .bg(SurfaceRole::Secondary.bg(cx))
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .child(
                        div()
                            .id("theme-location")
                            .min_w(Pixels::ZERO)
                            .overflow_x_scroll()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_meta())
                            .text_color(cx.theme().muted_foreground)
                            .child(path),
                    ),
            )
            .child(
                div()
                    .w_full()
                    .p(metrics.space_lg())
                    .rounded(metrics.radius_md())
                    .bg(SurfaceRole::Elevated.bg(cx))
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .child(
                        div()
                            .id("theme-json")
                            .min_w(Pixels::ZERO)
                            .overflow_x_scroll()
                            .max_h(metrics.config_block_height())
                            .overflow_y_scroll()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_micro())
                            .line_height(metrics.line_height_meta())
                            .text_color(cx.theme().muted_foreground)
                            .child(settings.draft_json()),
                    ),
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
                                .font_weight(gpui::FontWeight::SEMIBOLD)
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
        Card::new(metrics)
            .surface(SurfaceRole::Secondary)
            .padding(SpacingScale::Lg)
            .gap(SpacingScale::Md)
            .radius(RadiusRole::Lg)
            .bordered(true)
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
