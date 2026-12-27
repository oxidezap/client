//! The Settings screen, composed via `ui::SettingsLayout`.

mod appearance;
mod devices;
mod panes;

use gpui::{
    App, Context, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::link::Link;
use gpui_component::{Icon, IconName, Selectable as _};

use crate::state::{SettingsSection, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{ActionButton, ProductIcon, SettingsLayout, SurfaceRole, TransitionKind, parts};

const APP_VERSION: &str = env!("CARGO_PKG_VERSION");
const REPOSITORY: &str = "https://github.com/oxidezap/client";

pub fn render_settings_view(
    app: &mut WhatsAppApp,
    window: &mut Window,
    cx: &mut Context<WhatsAppApp>,
) -> impl IntoElement + use<> {
    app.sync_plugin_fields(window, cx);

    let layout = app.responsive_layout(window, cx);
    let metrics = *layout.metrics();
    let entity = cx.entity().clone();
    let (settings_seq, _) = app.settings_transition(cx);
    let Some(settings) = app.settings(cx) else {
        return div().into_any_element();
    };
    let section = settings.section;
    let is_mobile = layout.is_mobile();

    let nav = if is_mobile {
        render_section_strip(section, entity.clone(), metrics, cx).into_any_element()
    } else {
        render_nav(section, entity.clone(), metrics, cx).into_any_element()
    };

    let header = render_header(section, is_mobile, entity.clone(), metrics, cx);
    let body = div()
        .id("settings-body")
        .w_full()
        .p(metrics.space_xxl())
        .child(match section {
            SettingsSection::Appearance => {
                appearance::render(settings, entity, metrics, cx).into_any_element()
            }
            other => panes::render(other, app, entity, metrics, cx),
        });

    SettingsLayout::new(layout)
        .surface(SurfaceRole::Background)
        .transition(
            SharedString::from(format!("settings-overlay-{settings_seq}")),
            TransitionKind::Overlay,
        )
        .header(header)
        .nav(nav)
        .body(body)
        .into_any_element()
}

fn render_nav(
    section: SettingsSection,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let close_entity = entity.clone();

    div()
        .w_full()
        .h_full()
        .flex()
        .flex_col()
        .child(
            div()
                .h(metrics.sidebar_header_height())
                .flex()
                .items_center()
                .gap(metrics.space_lg())
                .px(metrics.space_lg())
                .child(
                    ActionButton::new("settings-back")
                        .ghost()
                        .small(true)
                        .icon(IconName::ArrowLeft)
                        .tooltip(crate::tr!(BackToChats))
                        .on_click(move |_, _window, cx| {
                            close_entity.update(cx, |app, cx| {
                                app.close_settings(cx);
                            });
                        }),
                )
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(cx.theme().foreground)
                        .child(crate::tr!(Settings)),
                ),
        )
        .child(
            div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .flex()
                .flex_col()
                .gap(metrics.space_xxs())
                .px(metrics.space_md())
                .children(SettingsSection::ALL.into_iter().map(|item| {
                    render_nav_item(item, item == section, entity.clone(), metrics, cx)
                })),
        )
        .child(render_versions(metrics, cx))
}

fn render_nav_item(
    section: SettingsSection,
    is_selected: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let label_color = if is_selected {
        theme.foreground
    } else {
        theme.muted_foreground
    };
    let icon_color = if is_selected {
        theme.primary
    } else {
        parts::subtle(cx)
    };

    div()
        .relative()
        .w_full()
        .child(
            Button::new(SharedString::from(format!("settings-nav-{}", section.id())))
                .ghost()
                .selected(is_selected)
                .w_full()
                .h(metrics.nav_item_height())
                .pl(metrics.space_xl())
                .pr(metrics.space_lg())
                .rounded(metrics.radius_md())
                .text_size(metrics.text_secondary())
                .font_weight(if is_selected {
                    gpui::FontWeight::SEMIBOLD
                } else {
                    gpui::FontWeight::MEDIUM
                })
                .text_color(label_color)
                .when(is_selected, |el| el.bg(theme.list_active))
                .child(
                    div()
                        .w_full()
                        .flex()
                        .items_center()
                        .justify_start()
                        .gap(metrics.space_lg())
                        .child(
                            Icon::new(icon_for(section))
                                .size(metrics.icon_small())
                                .text_color(icon_color)
                                .flex_shrink_0(),
                        )
                        .child(section.label()),
                )
                .cursor_pointer()
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.set_settings_section(section, cx));
                }),
        )
        .when(is_selected, |el| {
            el.child(
                div()
                    .absolute()
                    .left_0()
                    .top(metrics.space_md())
                    .bottom(metrics.space_md())
                    .w(metrics.selection_bar_width())
                    .rounded_r(metrics.selection_bar_width())
                    .bg(theme.primary),
            )
        })
}

fn render_section_strip(
    section: SettingsSection,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .id("settings-sections")
        .flex_shrink_0()
        .flex()
        .gap(metrics.space_xs())
        .px(metrics.space_lg())
        .py(metrics.space_md())
        .overflow_x_scroll()
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .children(SettingsSection::ALL.into_iter().map(|item| {
            let entity = entity.clone();
            ActionButton::new(SharedString::from(format!("settings-tab-{}", item.id())))
                .ghost()
                .small(true)
                .label(item.label())
                .selected(item == section)
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.set_settings_section(item, cx));
                })
        }))
}

fn render_header(
    section: SettingsSection,
    is_mobile: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let back_entity = entity.clone();

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_lg())
        .min_h(metrics.header_height())
        .py(metrics.space_md())
        .px(metrics.space_xxl())
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .when(is_mobile, |el| {
            el.child(
                ActionButton::new("settings-back-mobile")
                    .ghost()
                    .small(true)
                    .icon(IconName::ArrowLeft)
                    .tooltip(crate::tr!(BackToChats))
                    .on_click(move |_, _window, cx| {
                        back_entity.update(cx, |app, cx| app.close_settings(cx));
                    }),
            )
        })
        .child(
            div()
                .debug_selector(|| "settings-header-text".into())
                .flex_1()
                .min_w(Pixels::ZERO)
                .flex()
                .flex_col()
                .child(
                    div()
                        .min_w(Pixels::ZERO)
                        .text_size(metrics.text_heading())
                        .font_weight(gpui::FontWeight::NORMAL)
                        .text_color(cx.theme().foreground)
                        .child(section.label()),
                )
                .children(description_for(section).map(|text| {
                    div()
                        .min_w(Pixels::ZERO)
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child(text)
                })),
        )
        .child(
            ActionButton::new("settings-close")
                .ghost()
                .small(true)
                .icon(IconName::Close)
                .tooltip(crate::tr!(CloseSettings))
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| {
                        app.close_settings(cx);
                    });
                }),
        )
}

fn render_versions(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);

    div()
        .flex_shrink_0()
        .flex()
        .flex_col()
        .gap(metrics.space_xxs())
        .px(metrics.space_xl())
        .py(metrics.space_lg())
        .border_t_1()
        .border_color(parts::border_subtle(cx))
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(metrics.text_micro())
        .text_color(subtle)
        .child(
            div()
                .flex()
                .flex_row()
                .items_center()
                .gap(metrics.space_xs())
                .child(format!("oxidezap {APP_VERSION}"))
                .children(build_revision().map(|rev| {
                    Link::new("settings-revision")
                        .href(format!("{REPOSITORY}/commit/{rev}"))
                        .text_size(metrics.text_micro())
                        .child(format!("({rev})"))
                })),
        )
        .child(format!("whatsapp-rust {}", library_version()))
        .child(
            Link::new("settings-repository")
                .href(REPOSITORY)
                .text_size(metrics.text_micro())
                .child("github.com/oxidezap/client"),
        )
}

fn build_revision() -> Option<&'static str> {
    option_env!("OXIDEZAP_REV").filter(|rev| !rev.is_empty())
}

fn library_version() -> &'static str {
    option_env!("OXIDEZAP_LIB_REV").unwrap_or("git")
}

fn description_for(section: SettingsSection) -> Option<&'static str> {
    match section {
        SettingsSection::Appearance => {
            Some(crate::tr!(PresetsWriteToTheSameThemeJsonYouCanEditByHand))
        }
        SettingsSection::Privacy => Some(crate::tr!(ThisDeviceSIdentityAndHowToStartOver)),
        SettingsSection::Storage => Some(crate::tr!(WhatThisClientKeepsOnDisk)),
        SettingsSection::Plugins => Some(match crate::platform::plugins::home() {
            crate::platform::PluginHome::Folder => {
                crate::tr!(LoadedFromThePluginsFolderEachOneSaysWhatItMayDo)
            }
            crate::platform::PluginHome::Page => {
                crate::tr!(KeptInThisBrowserEachOneSaysWhatItMayDo)
            }
            crate::platform::PluginHome::AnotherTab => {
                crate::tr!(KeptInThisBrowserAndLoadedByTheTabHoldingThisAccount)
            }
        }),
        _ => None,
    }
}

fn icon_for(section: SettingsSection) -> Icon {
    match section {
        SettingsSection::Account => Icon::new(IconName::CircleUser),
        SettingsSection::Appearance => Icon::new(IconName::Palette),
        SettingsSection::Notifications => Icon::new(IconName::Bell),
        SettingsSection::AudioVideo => Icon::new(ProductIcon::Volume),
        SettingsSection::Privacy => Icon::new(ProductIcon::Shield),
        SettingsSection::Storage => Icon::new(IconName::HardDrive),
        SettingsSection::Plugins => Icon::new(IconName::LayoutDashboard),
        SettingsSection::Advanced => Icon::new(IconName::Settings2),
    }
}

use gpui::Window;
