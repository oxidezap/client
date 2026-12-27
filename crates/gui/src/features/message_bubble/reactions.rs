//! Reactions, quick-react picker, and hover actions on a bubble.

use std::collections::HashMap;

#[cfg(test)]
use gpui::InteractiveElement as _;
use gpui::{
    App, Entity, IntoElement, ParentElement as _, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::ButtonVariants as _;
use gpui_component::{Icon, Sizable as _};

use crate::state::{BubbleIds, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{ActionButton, ProductIcon, parts};

pub fn render_reactions(
    reactions: HashMap<String, Vec<String>>,
    is_from_me: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut sorted: Vec<_> = reactions.into_iter().collect();
    sorted.sort_by(|a, b| b.1.len().cmp(&a.1.len()).then(a.0.cmp(&b.0)));
    let total_count: usize = sorted.iter().map(|(_, s)| s.len()).sum();

    div()
        .flex()
        .mt(-metrics.reaction_overlap())
        .px(metrics.space_md())
        .map(|el| {
            if is_from_me {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .px(metrics.space_sm())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .shadow_sm()
                .children(sorted.into_iter().take(4).map(|(emoji, _)| {
                    crate::emoji::Artwork::new(SharedString::from(emoji), metrics.text_body())
                }))
                .when(total_count > 1, |el| {
                    el.child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_micro())
                            .text_color(cx.theme().muted_foreground)
                            .child(total_count.to_string()),
                    )
                }),
        )
}

pub fn render_reaction_picker(
    message_id: &str,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .gap(metrics.space_xxs())
        .items_center()
        .px(metrics.space_xs())
        .py(metrics.space_xxs())
        .mt(metrics.space_xs())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .children(WhatsAppApp::QUICK_REACTIONS.into_iter().map(|emoji| {
            let picker_entity = entity.clone();
            let picker_id = message_id.to_string();
            let picker_emoji = emoji.to_string();
            gpui_component::button::Button::new(SharedString::from(format!(
                "quick-react-{message_id}-{emoji}"
            )))
            .ghost()
            .xsmall()
            .child(crate::emoji::Artwork::new(emoji, metrics.text_body()))
            .tooltip(crate::tr!(react_emoji, emoji))
            .on_click(move |_, window, cx| {
                picker_entity.update(cx, |app, cx| {
                    app.toggle_reaction(&picker_id, &picker_emoji, window, cx)
                });
            })
        }))
}

pub fn render_hover_actions(
    ids: &BubbleIds,
    message_id: String,
    content: String,
    forwardable: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let forward_id = message_id.clone();
    let forward_entity = entity.clone();
    let reply_id = message_id.clone();
    let reply_entity = entity.clone();
    let picker_id = message_id;
    let picker_entity = entity;
    let has_text = !content.is_empty();

    let action = |id: SharedString, icon: Icon, tip: &'static str| {
        let button = parts::icon_button(id.clone(), icon, tip, metrics.icon_button()).xsmall();
        #[cfg(test)]
        let button = button.debug_selector(move || id.to_string());
        button
    };

    div()
        .flex()
        .gap(metrics.space_xxs())
        .items_center()
        .px(metrics.space_xxs())
        .py(metrics.space_xxs())
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            action(
                ids.react.clone(),
                ProductIcon::Smile.into(),
                crate::tr!(React),
            )
            .on_click(move |_, _window, cx| {
                picker_entity.update(cx, |app, cx| app.toggle_reaction_picker(&picker_id, cx));
            }),
        )
        .child(
            ActionButton::new(ids.reply.clone())
                .ghost()
                .small(true)
                .icon(ProductIcon::Reply)
                .tooltip(crate::tr!(Reply))
                .on_click(move |_, window, cx| {
                    reply_entity.update(cx, |app, cx| app.begin_reply(&reply_id, window, cx));
                }),
        )
        .when(forwardable, |el| {
            el.child(
                ActionButton::new(ids.forward.clone())
                    .ghost()
                    .small(true)
                    .icon(ProductIcon::Forward)
                    .tooltip(crate::tr!(Forward))
                    .on_click(move |_, window, cx| {
                        forward_entity.update(cx, |app, cx| {
                            app.begin_forward(
                                std::collections::BTreeSet::from([forward_id.to_string()]),
                                window,
                                cx,
                            )
                        });
                    }),
            )
        })
        .when(has_text, |el| {
            el.child(gpui_component::clipboard::Clipboard::new(ids.copy.clone()).value(content))
        })
}
