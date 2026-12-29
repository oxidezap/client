//! Plugin widget tree renderer mapped onto universal layered elements.

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::input::{Input, InputState};
use gpui_component::switch::Switch;
use gpui_component::{Disableable as _, Sizable as _};
use oxidezap_core::{PluginNode, PluginSlot, PluginSurface, PluginWidget};

use crate::state::WhatsAppApp;
use crate::theme::Metrics;
use crate::ui::datetime_picker::{DateTimeState, render_datetime_picker};
use crate::ui::{
    ActionButton, BadgePill, Card, ProductIcon, RadiusRole, Section, SpacingScale, SurfaceRole,
    parts,
};

/// Context passed into plugin tree rendering.
#[derive(Clone)]
pub struct PluginContext {
    pub entity: Entity<WhatsAppApp>,
    pub metrics: Metrics,
}

/// Everything in one slot, across every plugin, in the order they loaded.
pub fn slot(
    plugins: &[PluginSurface],
    slot: PluginSlot,
    app: &WhatsAppApp,
    ctx: &PluginContext,
    cx: &App,
) -> Vec<gpui::AnyElement> {
    plugins
        .iter()
        .flat_map(|surface| surface.roots_in(slot).map(move |node| (surface, node)))
        .map(|(surface, node)| widget(surface, slot, node, app, ctx, cx).into_any_element())
        .collect()
}

pub fn composer(app: &WhatsAppApp, ctx: &PluginContext, cx: &App) -> Option<gpui::AnyElement> {
    let chat = app.selected_chat_jid()?;
    if !app
        .plugins(cx)
        .iter()
        .any(|surface| surface.roots_in(PluginSlot::Composer).next().is_some())
    {
        return None;
    }
    let ctx = ctx.clone();
    let metrics = ctx.metrics;
    Some(
        div()
            .px(metrics.space_md())
            .child(
                gpui_component::popover::Popover::new(SharedString::from(format!(
                    "composer-plugins/{chat}"
                )))
                .anchor(gpui::Anchor::BottomLeft)
                .trigger(
                    gpui_component::button::Button::new("composer-plugin-tools")
                        .icon(ProductIcon::Grid)
                        .label(crate::tr!(ComposerPlugins))
                        .ghost()
                        .small(),
                )
                .content(move |_, window, cx| {
                    let app = ctx.entity.read(cx);
                    div()
                        .id("composer-plugin-panel")
                        .flex()
                        .flex_col()
                        .gap(metrics.space_md())
                        .w(metrics.composer_plugin_panel_width())
                        .max_w(
                            (window.viewport_size().width - metrics.space_xl()).max(Pixels::ZERO),
                        )
                        .max_h(
                            (window.viewport_size().height - metrics.space_xl()).max(Pixels::ZERO),
                        )
                        .p(metrics.space_sm())
                        .overflow_y_scroll()
                        .children(slot(app.plugins(cx), PluginSlot::Composer, app, &ctx, cx))
                }),
            )
            .into_any_element(),
    )
}

fn widget(
    surface: &PluginSurface,
    slot: PluginSlot,
    node: &PluginNode,
    app: &WhatsAppApp,
    ctx: &PluginContext,
    cx: &App,
) -> gpui::AnyElement {
    let metrics = ctx.metrics;
    let live = surface.is_running() && node.enabled;

    match node.widget {
        PluginWidget::Button => {
            let (plugin, action) = (surface.id.clone(), node.id.clone());
            let entity = ctx.entity.clone();
            let btn = ActionButton::new(SharedString::from(format!(
                "plugin/{}/{}",
                surface.id, node.id
            )))
            .label(node.label.clone())
            .small(true)
            .disabled(!live)
            .on_click(move |_, _window, cx| {
                let (plugin, action) = (plugin.clone(), action.clone());
                entity.update(cx, |app, cx| {
                    app.send_plugin_action(&plugin, &action, None, slot, PluginWidget::Button, cx);
                });
            });
            let btn = if slot == PluginSlot::Composer {
                btn.outline()
            } else {
                btn.ghost()
            };
            btn.into_any_element()
        }

        PluginWidget::Toggle => {
            let (plugin, action) = (surface.id.clone(), node.id.clone());
            let entity = ctx.entity.clone();
            let checked = node.checked;
            row_with_label(
                &node.label,
                Switch::new(SharedString::from(format!(
                    "plugin/{}/{}",
                    surface.id, node.id
                )))
                .checked(checked)
                .disabled(!live)
                .cursor_pointer()
                .on_click(move |now: &bool, _window, cx| {
                    let (plugin, action) = (plugin.clone(), action.clone());
                    let value = if *now { "1" } else { "0" }.to_string();
                    entity.update(cx, |app, cx| {
                        app.send_plugin_action(
                            &plugin,
                            &action,
                            Some(value),
                            slot,
                            PluginWidget::Toggle,
                            cx,
                        );
                    });
                })
                .into_any_element(),
                metrics,
                cx,
            )
            .into_any_element()
        }

        PluginWidget::TextField => {
            let state = app.plugin_field(&surface.id, slot, &node.id, cx);
            let unsaved = live
                && slot != PluginSlot::Composer
                && app.plugin_field_unsaved(&surface.id, slot, &node.id, cx);
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .when(!node.label.is_empty(), |el| {
                    el.child(field_label(&node.label, metrics, cx))
                })
                .children(
                    state.map(|state: &Entity<InputState>| {
                        Input::new(state).w_full().disabled(!live)
                    }),
                )
                .when(unsaved, |el| {
                    el.child(unsaved_row(
                        &surface.id,
                        slot,
                        &node.id,
                        ctx.entity.clone(),
                        metrics,
                        cx,
                    ))
                })
                .into_any_element()
        }

        PluginWidget::DateTime => {
            let state = app
                .plugin_datetime(&surface.id, slot, &node.id, cx)
                .unwrap_or_else(|| DateTimeState::from_rfc3339_or_default(&node.value));
            let (plugin, id) = (surface.id.clone(), node.id.clone());
            let entity = ctx.entity.clone();
            let prefix = format!("plugin/{}/{:?}/{}", surface.id, slot, node.id);
            render_datetime_picker(
                &prefix,
                &node.label,
                &state,
                live,
                move |update, _window, cx| {
                    let (plugin, id) = (plugin.clone(), id.clone());
                    entity.update(cx, |app, cx| {
                        app.update_plugin_datetime(&plugin, slot, &id, update, cx);
                    });
                },
                metrics,
                cx,
            )
            .into_any_element()
        }

        PluginWidget::Label => div()
            .text_size(metrics.text_small())
            .text_color(parts::subtle(cx))
            .child(node.label.clone())
            .into_any_element(),

        PluginWidget::Row => div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(metrics.space_md())
            .children(children(surface, slot, node, app, ctx, cx))
            .into_any_element(),

        PluginWidget::Column => div()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .children(children(surface, slot, node, app, ctx, cx))
            .into_any_element(),

        PluginWidget::Section => Section::new(node.label.to_uppercase(), metrics)
            .gap(SpacingScale::Lg)
            .children(children(surface, slot, node, app, ctx, cx))
            .into_any_element(),
    }
}

fn children(
    surface: &PluginSurface,
    slot: PluginSlot,
    node: &PluginNode,
    app: &WhatsAppApp,
    ctx: &PluginContext,
    cx: &App,
) -> Vec<gpui::AnyElement> {
    node.children
        .iter()
        .map(|child| widget(surface, slot, child, app, ctx, cx))
        .collect()
}

fn row_with_label(
    label: &str,
    control: gpui::AnyElement,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_lg())
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_body())
                .text_color(cx.theme().foreground)
                .child(label.to_owned()),
        )
        .child(control)
}

fn unsaved_row(
    plugin: &str,
    slot: PluginSlot,
    id: &str,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let (plugin, id) = (plugin.to_owned(), id.to_owned());
    div()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .text_color(cx.theme().warning)
                .child(crate::tr!(NotSavedYetPressEnterOrClickSave)),
        )
        .child(
            ActionButton::new(SharedString::from(format!(
                "plugin-save/{plugin}/{slot:?}/{id}"
            )))
            .primary()
            .small(true)
            .label(crate::tr!(Save))
            .on_click(move |_, _window, cx| {
                let (plugin, id) = (plugin.clone(), id.clone());
                entity.update(cx, |app, cx| {
                    app.commit_plugin_field(&plugin, slot, &id, cx);
                });
            }),
        )
}

fn field_label(label: &str, metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .text_size(metrics.text_small())
        .text_color(cx.theme().muted_foreground)
        .child(label.to_owned())
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Standing {
    Running,
    Stopped,
    NotLoaded,
}

impl Standing {
    fn word(self) -> &'static str {
        match self {
            Self::Running => crate::tr!(Running),
            Self::Stopped => crate::tr!(Stopped),
            Self::NotLoaded => crate::tr!(NotLoaded),
        }
    }

    fn tone(self) -> SurfaceRole {
        match self {
            Self::Running => SurfaceRole::Primary,
            Self::Stopped => SurfaceRole::Danger,
            Self::NotLoaded => SurfaceRole::Warning,
        }
    }
}

fn entry(
    heading: gpui::AnyElement,
    body: Vec<gpui::AnyElement>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    Card::new(metrics)
        .surface(SurfaceRole::Secondary)
        .padding(SpacingScale::Zero)
        .gap(SpacingScale::Zero)
        .radius(RadiusRole::Md)
        .bordered(true)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_md())
                .p(metrics.space_lg())
                .child(heading),
        )
        .children(body.into_iter().map(|section| {
            div()
                .w_full()
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .p(metrics.space_lg())
                .child(section)
        }))
}

fn heading(
    name: String,
    id: &str,
    standing: Standing,
    remove: Option<gpui::AnyElement>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);
    div()
        .w_full()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(cx.theme().foreground)
                        .child(name),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_micro())
                                .text_color(subtle)
                                .child(id.to_owned()),
                        )
                        .child(
                            BadgePill::new(standing.word(), metrics)
                                .tone(standing.tone())
                                .bordered(false),
                        ),
                ),
        )
        .children(remove)
}

pub fn settings_entry(
    surface: &PluginSurface,
    app: &WhatsAppApp,
    ctx: &PluginContext,
    remove: Option<gpui::AnyElement>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = ctx.metrics;
    let subtle = parts::subtle(cx);

    if let Some(reason) = &surface.refused {
        return entry(
            heading(
                surface.name.clone(),
                &surface.id,
                Standing::NotLoaded,
                remove,
                metrics,
                cx,
            )
            .into_any_element(),
            vec![
                div()
                    .flex()
                    .flex_col()
                    .gap(metrics.space_xs())
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(subtle)
                            .child(crate::tr!(ItIsInThePluginsFolderButTheHostWouldNotRunIt)),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(cx.theme().danger)
                            .child(reason.clone()),
                    )
                    .into_any_element(),
            ],
            metrics,
            cx,
        );
    }

    let standing = if surface.stopped.is_some() {
        Standing::Stopped
    } else {
        Standing::Running
    };

    let permissions = if surface.gated.is_empty() {
        crate::tr!(WatchesOnlyItCannotActOnYourAccount).to_string()
    } else if surface.approved {
        crate::tr!(allowed_to, surface.gated.join(", "))
    } else {
        crate::tr!(wants_to, surface.gated.join(", "))
    };
    let own: Vec<&str> = surface
        .capabilities
        .iter()
        .filter(|c| !surface.gated.contains(c))
        .map(String::as_str)
        .collect();
    let own = (!own.is_empty()).then(|| crate::tr!(also, own.join(", ")));

    let mut body: Vec<gpui::AnyElement> = Vec::new();
    body.push(
        div()
            .flex()
            .flex_col()
            .gap(metrics.space_xs())
            .child(
                div()
                    .text_size(metrics.text_small())
                    .text_color(subtle)
                    .child(permissions),
            )
            .children(own.map(|own| {
                div()
                    .text_size(metrics.text_small())
                    .text_color(subtle)
                    .child(own)
            }))
            .children(surface.stopped.as_ref().map(|reason| {
                div()
                    .text_size(metrics.text_small())
                    .text_color(cx.theme().danger)
                    .child(reason.clone())
            }))
            .into_any_element(),
    );

    if !surface.gated.is_empty() {
        let id = surface.id.clone();
        let entity = ctx.entity.clone();
        let approved = surface.approved;
        body.push(
            row_with_label(
                crate::tr!(LetItActOnYourAccount),
                Switch::new(SharedString::from(format!("plugin-allow-{}", surface.id)))
                    .checked(approved)
                    .cursor_pointer()
                    .on_click(move |now: &bool, _window, cx| {
                        let id = id.clone();
                        let allowed = *now;
                        entity.update(cx, |app, cx| app.approve_plugin(&id, allowed, cx));
                    })
                    .into_any_element(),
                metrics,
                cx,
            )
            .into_any_element(),
        );
    }

    let drawn: Vec<gpui::AnyElement> = surface
        .roots_in(PluginSlot::Settings)
        .map(|node| widget(surface, PluginSlot::Settings, node, app, ctx, cx).into_any_element())
        .collect();
    if !drawn.is_empty() {
        body.push(
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_lg())
                .children(drawn)
                .into_any_element(),
        );
    }

    entry(
        heading(
            surface.name.clone(),
            &surface.id,
            standing,
            remove,
            metrics,
            cx,
        )
        .into_any_element(),
        body,
        metrics,
        cx,
    )
}

pub fn unloaded_entry(
    id: &str,
    remove: Option<gpui::AnyElement>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);
    entry(
        heading(id.to_owned(), id, Standing::NotLoaded, remove, metrics, cx).into_any_element(),
        vec![
            div()
                .text_size(metrics.text_small())
                .text_color(subtle)
                .child(crate::tr!(PluginNotRunGuidance))
                .into_any_element(),
        ],
        metrics,
        cx,
    )
}
