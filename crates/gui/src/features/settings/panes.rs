//! Remaining Settings sections: Account, Notifications, Privacy, Storage, Plugins, Advanced.

use gpui::{
    AnyElement, App, Entity, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _,
    div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Icon, IconName, Selectable as _};
use oxidezap_core::LogLevel;

use crate::features::plugin_ui::{self, PluginContext};
use crate::state::{SettingsSection, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, Card, ProductIcon, RadiusRole, SpacingScale, SurfaceRole, ToggleRow, parts,
};

pub fn render(
    section: SettingsSection,
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    let body = match section {
        SettingsSection::Account => account(app, entity, metrics, cx),
        SettingsSection::Notifications => notifications(metrics, cx),
        SettingsSection::AudioVideo => super::devices::render(app, entity.clone(), metrics, cx),
        SettingsSection::Privacy => privacy(entity.clone(), metrics, cx),
        SettingsSection::Storage => storage(app, entity, metrics, cx),
        SettingsSection::Advanced => advanced(entity, metrics, cx),
        SettingsSection::Plugins => plugins(app, entity, metrics, cx),
        SettingsSection::Appearance => div().into_any_element(),
    };

    div()
        .flex()
        .flex_col()
        .gap(metrics.space_xxl())
        .max_w(metrics.reading_width())
        .child(body)
        .into_any_element()
}

pub fn group<H: IntoElement, C: IntoElement>(
    heading: H,
    content: C,
    metrics: Metrics,
) -> impl IntoElement + use<H, C> {
    div()
        .flex()
        .flex_col()
        .gap(metrics.space_lg())
        .child(heading)
        .child(content)
}

fn plugins(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    let ctx = PluginContext {
        entity: entity.clone(),
        metrics,
    };
    let home = crate::platform::plugins::home();

    let unloaded: Vec<String> = app
        .installed_plugins(cx)
        .unwrap_or_default()
        .iter()
        .filter(|id| !app.plugins(cx).iter().any(|surface| &surface.id == *id))
        .cloned()
        .collect();

    let rows = app.plugins(cx).len() + unloaded.len();
    let list = div()
        .flex()
        .flex_col()
        .gap(metrics.space_lg())
        .children(app.plugins(cx).iter().map(|surface| {
            plugin_ui::settings_entry(
                surface,
                app,
                &ctx,
                removal(&surface.id, app, entity.clone(), metrics, cx),
                cx,
            )
            .into_any_element()
        }))
        .children(unloaded.iter().map(|id| {
            plugin_ui::unloaded_entry(
                id,
                removal(id, app, entity.clone(), metrics, cx),
                metrics,
                cx,
            )
            .into_any_element()
        }));

    group(
        label(crate::tr!(Plugins), metrics, cx),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_lg())
            .child(if rows == 0 {
                empty(home.nothing_loaded(), metrics, cx).into_any_element()
            } else {
                list.into_any_element()
            })
            .child(plugin_controls(entity, metrics, cx)),
        metrics,
    )
    .into_any_element()
}

fn removal(
    id: &str,
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> Option<AnyElement> {
    if app
        .installed_plugins(cx)
        .is_some_and(|ids| !ids.iter().any(|f| f == id))
    {
        return Some(
            div()
                .flex_shrink_0()
                .text_size(metrics.text_meta())
                .text_color(cx.theme().muted_foreground)
                .child(crate::tr!(Removed))
                .into_any_element(),
        );
    }
    let id = id.to_owned();
    Some(
        ActionButton::new(SharedString::from(format!("remove-plugin-{id}")))
            .ghost()
            .small(true)
            .label(crate::tr!(Remove))
            .on_click(move |_, _window, cx| {
                let id = id.clone();
                entity.update(cx, |app, cx| app.remove_plugin(id, cx));
            })
            .into_any_element(),
    )
}

fn empty(what: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    Card::new(metrics)
        .surface(SurfaceRole::Secondary)
        .padding(SpacingScale::Lg)
        .gap(SpacingScale::Zero)
        .radius(RadiusRole::Md)
        .bordered(true)
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(what),
        )
}

fn plugin_controls(
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let installer = entity.clone();
    div()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .px(metrics.space_xs())
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_meta())
                .text_color(cx.theme().muted_foreground)
                .child(crate::tr!(
                    ReloadingStopsEveryPluginAndStartsWhatIsInTheFolderNow
                )),
        )
        .child(
            ActionButton::new("reload-plugins")
                .ghost()
                .label(crate::tr!(ReloadPlugins))
                .on_click(move |_, _window, cx| {
                    entity.update(cx, |app, cx| app.reload_plugins(cx));
                }),
        )
        .child(
            ActionButton::new("install-plugin")
                .outline()
                .label(crate::tr!(AddAPlugin))
                .on_click(move |_, _window, cx| {
                    installer.update(cx, |app, cx| app.install_plugin(cx));
                }),
        )
}

pub fn label(text: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .font_family(cx.theme().mono_font_family.clone())
        .text_size(metrics.text_micro())
        .font_weight(gpui::FontWeight::SEMIBOLD)
        .text_color(parts::subtle(cx))
        .child(text)
}

pub fn card(lines: Vec<(String, String)>, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    let last = lines.len().saturating_sub(1);
    Card::new(metrics)
        .surface(SurfaceRole::Secondary)
        .padding(SpacingScale::Zero)
        .gap(SpacingScale::Zero)
        .radius(RadiusRole::Md)
        .bordered(true)
        .children(
            lines
                .into_iter()
                .enumerate()
                .map(|(ix, (key, value))| row(key, value, ix == last, metrics, cx)),
        )
}

fn row(
    key: String,
    value: String,
    is_last: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .w_full()
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_xl())
        .px(metrics.space_lg())
        .py(metrics.space_lg())
        .when(!is_last, |el| {
            el.border_b_1().border_color(parts::border_subtle(cx))
        })
        .child(
            div()
                .flex_shrink_0()
                .text_size(metrics.text_secondary())
                .text_color(cx.theme().muted_foreground)
                .child(key),
        )
        .child(
            parts::one_line()
                .flex_1()
                .min_w(Pixels::ZERO)
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(cx.theme().foreground)
                .text_right()
                .child(value),
        )
}

fn pending(text: &'static str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    Card::new(metrics)
        .surface(SurfaceRole::Secondary)
        .padding(SpacingScale::Lg)
        .radius(RadiusRole::Md)
        .bordered(true)
        .child(
            div()
                .flex()
                .items_start()
                .gap(metrics.space_lg())
                .child(
                    Icon::new(IconName::Info)
                        .size(metrics.icon_small())
                        .flex_shrink_0()
                        .text_color(cx.theme().muted_foreground),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child(text),
                ),
        )
}

fn account(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    let account = app.account_summary();

    let mut lines = vec![(
        crate::tr!(Name).to_string(),
        account
            .as_ref()
            .map(|a| a.name.clone())
            .unwrap_or_else(|| "—".to_string()),
    )];
    if let Some(jid) = app.account_jid() {
        lines.push((
            crate::tr!(Number).to_string(),
            jid.split('@').next().unwrap_or(jid).to_string(),
        ));
    }
    lines.push((
        crate::tr!(Status).to_string(),
        account
            .as_ref()
            .map(|a| a.status.clone())
            .unwrap_or_else(|| crate::tr!(NotLinked).to_string()),
    ));

    group(
        label(crate::tr!(LinkedDevice), metrics, cx),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_lg())
            .child(card(lines, metrics, cx))
            .when(app.has_retained_history(), |this| {
                this.child(
                    ActionButton::new("account-retained-history")
                        .secondary()
                        .label(crate::tr!(OpenRetainedHistory))
                        .on_click(move |_, window, cx| {
                            entity.update(cx, |app, cx| app.open_retained_history(window, cx));
                        }),
                )
            }),
        metrics,
    )
    .into_any_element()
}

fn notifications(metrics: Metrics, cx: &App) -> AnyElement {
    group(
        label(crate::tr!(Notifications), metrics, cx),
        pending(crate::tr!(NotificationsGuidance), metrics, cx),
        metrics,
    )
    .into_any_element()
}

fn privacy(entity: Entity<WhatsAppApp>, metrics: Metrics, cx: &App) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .gap(metrics.space_xxl())
        .child(group(
            label(crate::tr!(Encryption), metrics, cx),
            Card::new(metrics)
                .surface(SurfaceRole::Secondary)
                .padding(SpacingScale::Lg)
                .radius(RadiusRole::Md)
                .bordered(true)
                .child(
                    div()
                        .flex()
                        .items_start()
                        .gap(metrics.space_lg())
                        .child(
                            Icon::new(ProductIcon::Lock)
                                .size(metrics.icon_small())
                                .flex_shrink_0()
                                .text_color(cx.theme().success),
                        )
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_small())
                                .text_color(cx.theme().muted_foreground)
                                .child(crate::tr!(PrivacyGuidance)),
                        ),
                ),
            metrics,
        ))
        .child(group(
            label(crate::tr!(StartOver), metrics, cx),
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_lg())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(UnlinkGuidance)),
                )
                .child(
                    div().flex().child(
                        Button::new("settings-pair-again")
                            .label(crate::tr!(ClearDataAndPairAgain))
                            .danger()
                            .outline()
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                entity.update(cx, |app, cx| app.reset_and_pair_again(window, cx));
                            }),
                    ),
                ),
            metrics,
        ))
        .into_any_element()
}

fn storage(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> AnyElement {
    let usage = app.storage_usage(cx);
    let can_clear_media = usage.is_some_and(|u| u.media_files > 0);

    div()
        .flex()
        .flex_col()
        .gap(metrics.space_xxl())
        .child(group(
            label(crate::tr!(OnDisk), metrics, cx),
            card(
                vec![
                    (
                        crate::tr!(MessageStoreShared).to_string(),
                        usage.map_or_else(
                            || crate::tr!(Measuring).to_string(),
                            |u| format_bytes(u.database_bytes),
                        ),
                    ),
                    (
                        crate::tr!(DownloadedMedia).to_string(),
                        usage.map_or_else(
                            || crate::tr!(Measuring).to_string(),
                            |u| {
                                format!(
                                    "{} · {}",
                                    format_bytes(u.media_bytes),
                                    files(u.media_files)
                                )
                            },
                        ),
                    ),
                ],
                metrics,
                cx,
            ),
            metrics,
        ))
        .child(group(
            label(crate::tr!(MediaCache), metrics, cx),
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_lg())
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(CacheGuidance)),
                )
                .child(
                    div().flex().child(
                        ActionButton::new("clear-media-cache")
                            .outline()
                            .label(crate::tr!(ClearCachedMedia))
                            .disabled(!can_clear_media)
                            .on_click(move |_, _window, cx| {
                                entity.update(cx, |app, cx| app.clear_media_cache(cx));
                            }),
                    ),
                ),
            metrics,
        ))
        .into_any_element()
}

fn format_bytes(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let mut value = bytes as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit + 1 < UNITS.len() {
        value /= 1024.0;
        unit += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", UNITS[unit])
    } else {
        format!("{value:.0} {}", UNITS[unit])
    }
}

fn files(count: u64) -> String {
    if count == 1 {
        crate::tr!(OneFile).to_string()
    } else {
        crate::tr!(files, count)
    }
}

fn advanced(entity: Entity<WhatsAppApp>, metrics: Metrics, cx: &App) -> AnyElement {
    let mut content = div().flex().flex_col().gap(metrics.space_xl());
    if crate::platform::background::is_configurable() {
        let keep = crate::platform::background::keep_running();
        content = content.child(group(
            label(crate::tr!(Background), metrics, cx),
            Card::new(metrics)
                .surface(SurfaceRole::Secondary)
                .padding(SpacingScale::Lg)
                .gap(SpacingScale::Zero)
                .radius(RadiusRole::Md)
                .bordered(true)
                .child(
                    ToggleRow::new(
                        "keep-running",
                        crate::tr!(KeepRunningInBackground),
                        keep,
                        metrics,
                    )
                    .description(crate::tr!(KeepRunningNote))
                    .on_toggle({
                        let entity = entity.clone();
                        move |_, _, cx| {
                            entity.update(cx, |app, cx| app.set_keep_running(!keep, cx));
                        }
                    }),
                ),
            metrics,
        ));
    }
    content
        .child(diagnostics(entity, metrics, cx))
        .into_any_element()
}

fn diagnostics(entity: Entity<WhatsAppApp>, metrics: Metrics, cx: &App) -> AnyElement {
    let active = oxidezap_logging::current();
    let forced = oxidezap_logging::forced();
    let kept = oxidezap_logging::location();

    group(
        label(crate::tr!(Diagnostics), metrics, cx),
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_lg())
            .child(div().flex().flex_wrap().gap(metrics.space_md()).children(
                LogLevel::ALL.into_iter().map(|level| {
                    let entity = entity.clone();
                    Button::new(SharedString::from(format!("log-level-{}", level.id())))
                        .label(level.label())
                        .outline()
                        .selected(level == active)
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .rounded(metrics.radius_md())
                        .text_size(metrics.text_small())
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            entity.update(cx, |app, cx| app.set_log_level(level, cx));
                        })
                }),
            ))
            .child(
                div()
                    .text_size(metrics.text_meta())
                    .text_color(cx.theme().muted_foreground)
                    .child(crate::i18n::Language::current().log_note(active)),
            )
            .child(card(
                vec![
                    (crate::tr!(LogLevel).to_string(), active.label().to_string()),
                    (
                        crate::tr!(KeptIn).to_string(),
                        kept.unwrap_or_else(|| crate::tr!(NowhereItLastsForThisRun).to_string()),
                    ),
                    (crate::tr!(Renderer).to_string(), "GPUI".to_string()),
                ],
                metrics,
                cx,
            ))
            .when_some(forced, |el, forced| {
                el.child(
                    div()
                        .text_size(metrics.text_meta())
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "{} asked for {forced} when this started; the level above is \
                             what is in force now.",
                            oxidezap_logging::forced_by(),
                        )),
                )
            }),
        metrics,
    )
    .into_any_element()
}
