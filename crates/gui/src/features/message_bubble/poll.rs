//! Poll bubble rendering.

use gpui::{
    App, Entity, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use oxidezap_core::PollContent;

use crate::state::WhatsAppApp;
use crate::theme::Metrics;

#[allow(clippy::too_many_arguments)]
pub fn render_poll(
    poll: &PollContent,
    chat_jid: SharedString,
    message_id: &str,
    attempted_vote: Option<u32>,
    vote_counts: Option<&[u32]>,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let counts = vote_counts.filter(|counts| counts.len() == poll.options.len());
    let total: u32 = counts.map(|c| c.iter().sum()).unwrap_or(0);
    v_flex()
        .w_full()
        .gap(metrics.space_xs())
        .child(
            div()
                .text_size(metrics.text_body())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(SharedString::from(poll.question.clone())),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(if poll.selectable_count > 1 {
                    crate::tr!(MultipleChoicesVotingUnavailableHere)
                } else if attempted_vote.is_some() {
                    crate::tr!(VoteRequestedNotConfirmedTapToRetry)
                } else {
                    crate::tr!(SelectOne)
                }),
        )
        .children(
            poll.options
                .iter()
                .enumerate()
                .filter(|(_, option)| !option.is_empty())
                .map(|(ix, option)| {
                    let vote_entity = entity.clone();
                    let vote_chat = chat_jid.clone();
                    let vote_id = message_id.to_string();
                    let index = ix as u32;
                    let attempted = attempted_vote == Some(index);
                    let count = counts.and_then(|c| c.get(ix).copied());
                    let share = match (count, total) {
                        (Some(count), total) if total > 0 => count as f32 / total as f32,
                        _ => 0.0,
                    };
                    let accent = cx.theme().primary;
                    let track = cx.theme().secondary;
                    Button::new(SharedString::from(format!("poll-vote-{message_id}-{ix}")))
                        .ghost()
                        .w_full()
                        .disabled(poll.selectable_count > 1)
                        .tooltip(if poll.selectable_count > 1 {
                            crate::tr!(MultipleChoiceVotingRequiresSynchronizedBallots).to_string()
                        } else {
                            crate::tr!(vote_for, option)
                        })
                        .on_click(move |_, _, cx| {
                            vote_entity.update(cx, |app, cx| {
                                app.vote_poll(&vote_chat, &vote_id, index, cx)
                            });
                        })
                        .child(
                            v_flex()
                                .w_full()
                                .gap(metrics.space_xs())
                                .child(
                                    h_flex()
                                        .w_full()
                                        .items_center()
                                        .gap(metrics.space_sm())
                                        .child(render_radio(metrics, cx))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(Pixels::ZERO)
                                                .text_size(metrics.text_body())
                                                .text_color(cx.theme().foreground)
                                                .child(SharedString::from(option.clone())),
                                        )
                                        .children(attempted.then(|| {
                                            div()
                                                .flex_shrink_0()
                                                .text_size(metrics.text_small())
                                                .text_color(cx.theme().primary)
                                                .child(crate::tr!(Requested))
                                        }))
                                        .children(count.map(|count| {
                                            div()
                                                .flex_shrink_0()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_size(metrics.text_small())
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!("{count}"))
                                        })),
                                )
                                .when(count.is_some(), |el| {
                                    el.child(
                                        div()
                                            .w_full()
                                            .h(metrics.bar_thin())
                                            .rounded_full()
                                            .bg(track)
                                            .child(
                                                div()
                                                    .h_full()
                                                    .rounded_full()
                                                    .bg(accent)
                                                    .w(gpui::relative(share.max(0.02))),
                                            ),
                                    )
                                }),
                        )
                }),
        )
}

fn render_radio(metrics: Metrics, cx: &App) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .w(metrics.icon_small())
        .h(metrics.icon_small())
        .rounded_full()
        .border_1()
        .border_color(cx.theme().muted_foreground)
}
