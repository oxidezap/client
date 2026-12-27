//! Poll bubble rendering.

use gpui::{
    App, Entity, Hsla, IntoElement, ParentElement as _, Pixels, SharedString, Styled as _, div,
    prelude::FluentBuilder as _,
};
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{ActiveTheme as _, Disableable as _, h_flex, v_flex};
use oxidezap_core::PollContent;

use crate::state::WhatsAppApp;
use crate::theme::{ActiveProductTheme as _, Metrics};

#[allow(clippy::too_many_arguments)]
pub fn render_poll(
    poll: &PollContent,
    chat_jid: SharedString,
    message_id: &str,
    is_from_me: bool,
    attempted_vote: Option<u32>,
    vote_counts: Option<&[u32]>,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let fg = if is_from_me {
        product.on_message_sent()
    } else {
        product.on_message_received()
    };
    let meta = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
    };
    let accent_rgb = product.palette.bubble_link(is_from_me);
    let accent = product.hsla(accent_rgb);
    let on_accent = product.hsla(product.palette.on(accent_rgb));
    let track = product.bubble_quote_bg(is_from_me);

    let counts = vote_counts.filter(|counts| counts.len() == poll.options.len());
    let total: u32 = counts.map(|c| c.iter().sum()).unwrap_or(0);
    let has_voted = poll.my_voted || !poll.my_votes.is_empty();
    v_flex()
        .w_full()
        .gap(metrics.space_xs())
        .child(
            div()
                .text_size(metrics.text_body())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(fg)
                .child(SharedString::from(poll.question.clone())),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(meta)
                .child(if poll.selectable_count > 1 {
                    crate::tr!(MultipleChoicesVotingUnavailableHere)
                } else if has_voted {
                    "Voted"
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
                    let confirmed = poll.my_votes.contains(&index);
                    let attempted = !confirmed && attempted_vote == Some(index);
                    let count = counts.and_then(|c| c.get(ix).copied());
                    let share = match (count, total) {
                        (Some(count), total) if total > 0 => count as f32 / total as f32,
                        _ => 0.0,
                    };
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
                                        .child(render_radio(
                                            meta, accent, on_accent, confirmed, metrics,
                                        ))
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(Pixels::ZERO)
                                                .text_size(metrics.text_body())
                                                .text_color(fg)
                                                .child(SharedString::from(option.clone())),
                                        )
                                        .children(attempted.then(|| {
                                            div()
                                                .flex_shrink_0()
                                                .text_size(metrics.text_small())
                                                .text_color(accent)
                                                .child(crate::tr!(Requested))
                                        }))
                                        .children(count.map(|count| {
                                            div()
                                                .flex_shrink_0()
                                                .font_family(cx.theme().mono_font_family.clone())
                                                .text_size(metrics.text_small())
                                                .text_color(meta)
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

fn render_radio(
    border: Hsla,
    accent: Hsla,
    on_accent: Hsla,
    selected: bool,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .justify_center()
        .w(metrics.icon_small())
        .h(metrics.icon_small())
        .rounded_full()
        .border_1()
        .border_color(if selected { accent } else { border })
        .when(selected, |el| {
            el.bg(accent).child(
                div()
                    .w(metrics.space_sm())
                    .h(metrics.space_sm())
                    .rounded_full()
                    .bg(on_accent),
            )
        })
}
