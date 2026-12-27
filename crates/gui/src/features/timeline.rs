//! Conversation message list: dividers, encryption notice, bubbles, typing row, and deferred media visibility.
//!
//! Virtual-list rows are NEVER wrapped in `Page` or `Detail` transitions.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, IntoElement, ListState, ParentElement as _, Pixels, SharedString,
    Styled as _, div, list, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::scroll::Scrollbar;
use oxidezap_core::{MediaType, TypingSummary};

use super::message_bubble::{
    AudioProgress, BubbleProps, render_encryption_notice, render_message_bubble,
};
use crate::state::{BubbleIds, MessageListCache, TimelineItem, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    AvatarNode, BubbleText, EmptyState, ProductIcon, ResponsiveLayout, RetainedSelectionKeepalive,
    parts,
};
use crate::utils::format_date_divider;

#[allow(clippy::too_many_arguments)]
pub fn render_message_list(
    cache: MessageListCache,
    state: &ListState,
    entity: Entity<WhatsAppApp>,
    chat_jid: SharedString,
    is_group: bool,
    is_own_number: bool,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();

    if cache.items.is_empty() {
        return div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .bg(cx.theme().background)
            .flex()
            .justify_center()
            .items_center()
            .p(metrics.space_xxxl())
            .child(
                EmptyState::new(crate::tr!(NoMessagesYet))
                    .icon(ProductIcon::MessageSquare)
                    .description(crate::tr!(SaySomethingToStartThisConversation)),
            )
            .into_any_element();
    }

    let messages = Arc::clone(&cache.messages);
    let ids = Arc::clone(&cache.ids);
    let text = Arc::clone(&cache.text);
    let items = Arc::clone(&cache.items);

    let gutter = layout.conversation_padding();
    let media_state = state.clone();
    let media_hits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let painted_media = std::rc::Rc::clone(&media_hits);
    let media_entity = entity.clone();
    let media_chat = chat_jid.clone();

    div()
        .flex_1()
        .min_h(Pixels::ZERO)
        .bg(cx.theme().background)
        .relative()
        .overflow_hidden()
        .on_children_prepainted(move |_, _, cx| {
            if !media_entity
                .read(cx)
                .media_cache()
                .is_some_and(|cache| cache.defers_message_media())
            {
                return;
            }
            let viewport = media_state.viewport_bounds();
            let mut visible: Vec<String> = std::mem::take(&mut *painted_media.borrow_mut())
                .into_iter()
                .filter(|(_, bounds): &(String, gpui::Bounds<Pixels>)| {
                    bounds.bottom() > viewport.top()
                        && bounds.top() < viewport.bottom()
                        && bounds.right() > viewport.left()
                        && bounds.left() < viewport.right()
                })
                .map(|(id, _)| id)
                .collect();
            visible.sort();
            visible.dedup();
            let entity = media_entity.clone();
            let jid = media_chat.to_string();
            cx.defer(move |cx| {
                entity.update(cx, |app, cx| app.note_visible_media(jid, visible, cx))
            });
        })
        .child(
            div()
                .absolute()
                .inset_0()
                .overflow_hidden()
                .opacity(0.22)
                .flex()
                .flex_col()
                .children((0..2).map(|_| {
                    div()
                        .flex()
                        .flex_row()
                        .flex_shrink_0()
                        .children((0..2).map(|_| {
                            gpui::svg()
                                .path("icons/chat-doodle-wallpaper.svg")
                                .w(gpui::px(720.0))
                                .h(gpui::px(960.0))
                                .flex_shrink_0()
                                .text_color(parts::faint(cx))
                        }))
                })),
        )
        .child(div().absolute().size_0().child(RetainedSelectionKeepalive))
        .child(
            list(state.clone(), move |ix, _window, cx| {
                let media_id = match items.get(ix) {
                    Some(TimelineItem::Message { ix, .. }) => messages
                        .get(*ix)
                        .filter(|message| entity.read(cx).has_deferred_media_reference(message))
                        .map(|message| message.id.clone()),
                    _ => None,
                };
                let is_channel_feed = chat_jid.ends_with("@newsletter");
                div()
                    .w_full()
                    .px(gutter)
                    .when_some(media_id, |element, id| {
                        let hits = std::rc::Rc::clone(&media_hits);
                        element.on_children_prepainted(move |bounds, _, _| {
                            if let Some(bounds) = bounds.first() {
                                hits.borrow_mut().push((id.clone(), *bounds));
                            }
                        })
                    })
                    .child(
                        div()
                            .w_full()
                            .when(is_channel_feed, |el| {
                                el.max_w(metrics.icon_button() * 17.5).mx_auto()
                            })
                            .child(render_row(
                                &items,
                                &messages,
                                &ids,
                                &text,
                                ix,
                                &entity,
                                &chat_jid,
                                is_group,
                                is_own_number,
                                layout,
                                metrics,
                                cx,
                            )),
                    )
                    .into_any_element()
            })
            .size_full()
            .pt(layout.conversation_gap())
            .pb(metrics.icon_button() * 2.4),
        )
        .child(div().absolute().inset_0().child(Scrollbar::vertical(state)))
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    items: &[TimelineItem],
    messages: &[Arc<oxidezap_core::ChatMessage>],
    ids: &[BubbleIds],
    text: &[BubbleText],
    ix: usize,
    entity: &Entity<WhatsAppApp>,
    chat_jid: &SharedString,
    is_group: bool,
    is_own_number: bool,
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &mut App,
) -> AnyElement {
    let Some(item) = items.get(ix) else {
        return div().into_any_element();
    };

    match item {
        TimelineItem::DateDivider(at) => render_date_divider(*at, metrics, cx).into_any_element(),
        TimelineItem::Typing(summary) => {
            render_typing(summary, is_group, metrics, cx).into_any_element()
        }
        TimelineItem::Encryption => div()
            .w_full()
            .flex()
            .justify_center()
            .py(metrics.space_md())
            .child(render_encryption_notice(metrics, cx))
            .into_any_element(),
        TimelineItem::Message { ix, starts_run } => {
            let (Some(msg), Some(ids), Some(text)) =
                (messages.get(*ix), ids.get(*ix), text.get(*ix))
            else {
                return div().into_any_element();
            };
            let message_id = &msg.id;
            if crate::platform::channel_preview::AUTOMATIC
                && !entity.read(cx).awaiting_cached_media(chat_jid, msg)
                && chat_jid.ends_with("@newsletter")
                && msg.media.as_ref().is_some_and(|media| {
                    media.media_type == MediaType::Image
                        && (media.data_is_preview || media.data.is_empty())
                        && media
                            .preview_downloadable
                            .as_ref()
                            .or(media.downloadable.as_ref())
                            .is_some_and(|d| d.is_channel_preview_candidate())
                })
            {
                let entity = entity.clone();
                let chat = chat_jid.to_string();
                let id = message_id.clone();
                cx.defer(move |cx| {
                    entity.update(cx, |app, cx| app.improve_channel_preview(chat, id, cx))
                });
            }

            let app = entity.read(cx);
            let decoded_image = msg.media.as_ref().and_then(|m| {
                let cacheable = match m.media_type {
                    MediaType::Sticker | MediaType::Image => true,
                    MediaType::Video => m.data_is_preview,
                    _ => false,
                };
                (cacheable && !m.data.is_empty())
                    .then(|| app.get_decoded_image(message_id, m, cx))
                    .flatten()
            });
            let video_frame = app.video_current_frame(message_id);
            let media_settled = if decoded_image.is_some() || video_frame.is_some() {
                let key = format!(
                    "msg-media-{message_id}-{}",
                    msg.media.as_ref().is_some_and(|m| m.data_is_preview)
                );
                app.media_reveal_settled(&key)
            } else {
                true
            };
            let audio = (app.audio_owner() == Some(message_id.as_str())).then(|| AudioProgress {
                fraction: app.audio_progress(),
                elapsed_secs: app.audio_elapsed_secs(),
            });
            let props = BubbleProps {
                ids: ids.clone(),
                text: text.clone(),
                message: Arc::clone(msg),
                chat_jid: chat_jid.clone(),
                selection_order: *ix as u64,
                attempted_vote: app.attempted_poll_vote(chat_jid, message_id),
                playing_message_id: app.playing_message_id().map(|s| s.to_string()),
                is_group,
                is_own_number,
                quoted_sender_is_self: msg
                    .quoted
                    .as_ref()
                    .is_some_and(|quote| quote.sender == "Me" || app.is_own_number(&quote.sender)),
                starts_run: *starts_run,
                video_player_state: app.video_player_state(message_id),
                video_frame,
                decoded_image,
                media_settled,
                audio,
                playback_speed: app.playback_speed(),
                is_downloading: app.is_downloading(message_id)
                    || app.is_document_downloading(message_id),
                saved_document_path: app.saved_document_path(message_id),
                reaction_picker_open: app.reaction_picker_for() == Some(message_id.as_str()),
                selecting: app
                    .selection_in(chat_jid)
                    .filter(|_| WhatsAppApp::can_forward(msg))
                    .map(|selected| selected.contains(message_id)),
                is_preparing: app.is_audio_preparing(message_id),
            };

            render_message_bubble(props, entity.clone(), layout, cx).into_any_element()
        }
    }
}

fn render_date_divider(
    at: chrono::DateTime<chrono::Utc>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let subtle = parts::subtle(cx);

    div()
        .w_full()
        .flex()
        .items_center()
        .justify_center()
        .py(metrics.space_lg())
        .child(
            div()
                .px(metrics.space_lg())
                .py(metrics.space_xs())
                .rounded_full()
                .bg(cx.theme().popover)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(subtle)
                .child(format_date_divider(&at)),
        )
}

fn render_typing(
    summary: &TypingSummary,
    is_group: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let typists = summary.typists.clone();
    let overflow = summary.overflow();
    let label = crate::i18n::Language::current().typing(summary, is_group, false);
    let dot_colour = if is_group && summary.total == 1 {
        product.bubble_quote_speaker(
            typists.first().map(|t| t.jid.as_str()).unwrap_or_default(),
            false,
        )
    } else {
        product.message_received_meta()
    };
    let subtle = parts::subtle(cx);

    div()
        .w_full()
        .flex()
        .items_end()
        .gap(metrics.space_md())
        .py(metrics.space_sm())
        .when(is_group, |el| {
            el.child(
                div()
                    .flex()
                    .items_center()
                    .flex_shrink_0()
                    .children(typists.iter().enumerate().map(|(ix, typist)| {
                        div().when(ix > 0, |el| el.ml(-metrics.space_lg())).child(
                            AvatarNode::new(
                                typist.jid.clone(),
                                &typist.name,
                                metrics.avatar_inline(),
                            )
                            .on(cx.theme().background),
                        )
                    }))
                    .when(overflow > 0, |el| {
                        el.child(
                            div()
                                .ml(-metrics.space_lg())
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .bg(cx.theme().secondary)
                                .border_2()
                                .border_color(cx.theme().background)
                                .flex()
                                .items_center()
                                .justify_center()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_micro())
                                .text_color(cx.theme().muted_foreground)
                                .child(format!("+{overflow}")),
                        )
                    }),
            )
        })
        .child(
            div()
                .flex()
                .flex_col()
                .gap(metrics.space_xs())
                .when(is_group, |el| {
                    el.child(
                        div()
                            .font_family(cx.theme().mono_font_family.clone())
                            .text_size(metrics.text_micro())
                            .text_color(subtle)
                            .child(label),
                    )
                })
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .px(metrics.bubble_padding_x())
                        .py(metrics.bubble_padding_y())
                        .rounded(metrics.radius_lg())
                        .rounded_bl(metrics.radius_bubble_tail())
                        .bg(product.message_received())
                        .border_1()
                        .border_color(parts::border_subtle(cx))
                        .children((0..3).map(move |_| {
                            div().size(metrics.space_sm()).rounded_full().bg(dot_colour)
                        })),
                ),
        )
}
