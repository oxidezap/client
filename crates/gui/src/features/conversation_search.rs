//! In-conversation search bar SubChild.

use gpui::{
    App, Entity, Focusable as _, IntoElement, ParentElement as _, Pixels, RenderOnce, SharedString,
    Styled as _, Window, div,
};
use gpui_component::ActiveTheme as _;
use gpui_component::input::{Input, InputState};
use gpui_component::{Icon, IconName};

use crate::state::{ConversationSearch, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ActionButton, parts};

#[derive(IntoElement)]
struct ConversationSearchField {
    input: Entity<InputState>,
    metrics: Metrics,
}

impl RenderOnce for ConversationSearchField {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let is_focused = self.input.read(cx).focus_handle(cx).is_focused(window);
        let theme = cx.theme();
        let metrics = self.metrics;

        div()
            .h(metrics.search_field_height())
            .w_full()
            .px(metrics.space_md())
            .rounded_full()
            .bg(cx.product().input())
            .border_1()
            .border_color(if is_focused {
                theme.ring
            } else {
                parts::border_subtle(cx)
            })
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                Icon::new(IconName::Search)
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(if is_focused {
                        theme.primary
                    } else {
                        parts::subtle(cx)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .child(Input::new(&self.input).appearance(false).cleanable(true)),
            )
    }
}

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
        .py(metrics.space_sm())
        .bg(cx.theme().sidebar)
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .children(input.map(|input| {
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .child(ConversationSearchField {
                    input: input.clone(),
                    metrics,
                })
        }))
        .children(status.map(|status| {
            div()
                .flex_shrink_0()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_meta())
                .line_height(metrics.line_height_meta())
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
