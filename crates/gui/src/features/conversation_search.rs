//! In-conversation search bar SubChild.

use gpui::{App, Entity, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, div};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, IconName};

use crate::state::{ConversationSearch, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{ActionButton, parts};

pub fn render_conversation_search(
    search: &ConversationSearch,
    input: Option<&Entity<InputState>>,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let prev_entity = entity.clone();
    let next_entity = entity.clone();
    let close_entity = entity;
    let status: Option<SharedString> = search.status().map(Into::into);
    let can_step = search.has_matches();
    let subtle = parts::subtle(cx);

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .px(metrics.space_xl())
        .py(metrics.space_md())
        .bg(cx.theme().secondary)
        .border_b_1()
        .border_color(cx.theme().border)
        .child(
            Icon::new(IconName::Search)
                .size(metrics.icon_small())
                .flex_shrink_0()
                .text_color(subtle),
        )
        .children(input.map(|input| {
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(Input::new(input).w_full())
        }))
        .children(status.map(|status| {
            div()
                .flex_shrink_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(subtle)
                .child(status)
        }))
        .child(
            ActionButton::new("search-prev")
                .ghost()
                .small(true)
                .icon(IconName::ChevronUp)
                .tooltip(crate::tr!(PreviousMatch))
                .disabled(!can_step)
                .on_click(move |_, _window, cx| {
                    prev_entity.update(cx, |app, cx| app.step_conversation_search(false, cx));
                }),
        )
        .child(
            ActionButton::new("search-next")
                .ghost()
                .small(true)
                .icon(IconName::ChevronDown)
                .tooltip(crate::tr!(NextMatch))
                .disabled(!can_step)
                .on_click(move |_, _window, cx| {
                    next_entity.update(cx, |app, cx| app.step_conversation_search(true, cx));
                }),
        )
        .child(
            ActionButton::new("search-close")
                .ghost()
                .small(true)
                .icon(IconName::Close)
                .tooltip(crate::tr!(CloseSearch))
                .on_click(move |_, _window, cx| {
                    close_entity.update(cx, |app, cx| {
                        app.close_conversation_search(cx);
                    });
                }),
        )
}
