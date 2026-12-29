//! Conversation message list: dividers, encryption notice, bubbles, typing row, and deferred media visibility.
//!
//! Virtual-list rows are NEVER wrapped in `Page` or `Detail` transitions.

use std::sync::Arc;

use gpui::{
    AnyElement, App, Entity, InteractiveElement as _, IntoElement, ListState, ParentElement as _,
    Pixels, SharedString, StatefulInteractiveElement as _, Styled as _, div, list,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::scroll::Scrollbar;
use gpui_component::{Icon, IconName};
use oxidezap_core::{MediaType, TypingSummary};

use super::message_bubble::{
    AudioProgress, BubbleProps, QuotedMediaPreview, render_encryption_notice, render_message_bubble,
};
use crate::state::{BubbleIds, MessageListCache, TimelineItem, WhatsAppApp};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    AvatarNode, BubbleText, EmptyState, ProductIcon, ResponsiveLayout, RetainedSelectionKeepalive,
    parts,
};
use crate::utils::format_date_divider;

/// The deferred-media ids one drawn row is responsible for: the
/// row's own message plus its album children, which have no row.
fn row_media_ids(
    message: &oxidezap_core::ChatMessage,
    album_children: &[&oxidezap_core::ChatMessage],
    deferred: impl Fn(&oxidezap_core::ChatMessage) -> bool,
) -> Vec<String> {
    std::iter::once(message)
        .chain(album_children.iter().copied())
        .filter(|candidate| deferred(candidate))
        .map(|candidate| candidate.id.clone())
        .collect()
}

#[allow(clippy::too_many_arguments)]
pub fn render_message_list(
    cache: MessageListCache,
    state: &ListState,
    entity: Entity<WhatsAppApp>,
    chat_jid: SharedString,
    is_group: bool,
    is_own_number: bool,
    has_composer: bool,
    owned_channel_name: Option<String>,
    is_loading_messages: bool,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();

    if cache.items.is_empty() {
        if is_loading_messages {
            return render_channel_ghost_skeleton(layout, metrics, cx).into_any_element();
        }
        if let Some(name) = owned_channel_name {
            let share_entity = entity.clone();
            let share_jid = chat_jid.to_string();
            return div()
                .flex_1()
                .min_h(Pixels::ZERO)
                .bg(cx.theme().background)
                .relative()
                .overflow_hidden()
                .child(render_doodle_wallpaper(cx))
                .child(
                    div()
                        .size_full()
                        .relative()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .gap(metrics.space_lg())
                        .px(metrics.space_xl())
                        .child(
                            div()
                                .max_w(layout.channel_feed_max_width())
                                .px(metrics.space_xl())
                                .py(metrics.space_md())
                                .rounded(metrics.radius_lg())
                                .bg(cx.theme().popover)
                                .border_1()
                                .border_color(parts::border_subtle(cx))
                                .text_size(metrics.text_small())
                                .text_color(cx.theme().muted_foreground)
                                .text_center()
                                .child(
                                    "This channel is public and visible to anyone, including WhatsApp.",
                                ),
                        )
                        .child(super::message_bubble::render_notice(
                            format!("You created this channel, \"{name}\"."),
                            metrics,
                            cx,
                        ))
                        .child(
                            div()
                                .w_full()
                                .max_w(layout.channel_feed_max_width().min(metrics.icon_button() * 14.0))
                                .p(metrics.space_xxl())
                                .rounded(metrics.radius_lg())
                                .bg(cx.theme().popover)
                                .border_1()
                                .border_color(parts::border_subtle(cx))
                                .flex()
                                .flex_col()
                                .items_center()
                                .gap(metrics.space_md())
                                .text_center()
                                .child(
                                    div()
                                        .size(metrics.icon_button() * 2.2)
                                        .rounded_full()
                                        .bg(parts::primary_soft(cx))
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            Icon::new(ProductIcon::Channels)
                                                .size(metrics.icon() * 1.4)
                                                .text_color(cx.theme().primary),
                                        ),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_title())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(cx.theme().foreground)
                                        .child(format!("Start growing \"{name}\"")),
                                )
                                .child(
                                    div()
                                        .text_size(metrics.text_small())
                                        .text_color(parts::subtle(cx))
                                        .child(
                                            "Get started by adding an icon, description and your first update. Invite people by sharing your link.",
                                        ),
                                )
                                .child(
                                    div()
                                        .id("empty-channel-share-link")
                                        .mt(metrics.space_xs())
                                        .px(metrics.space_xl())
                                        .py(metrics.space_sm())
                                        .rounded_full()
                                        .border_1()
                                        .border_color(parts::border_subtle(cx))
                                        .cursor_pointer()
                                        .hover(|s| s.bg(cx.theme().list_hover))
                                        .text_size(metrics.text_small())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(cx.theme().foreground)
                                        .on_click(move |_, _window, cx| {
                                            share_entity.update(cx, |app, cx| {
                                                app.copy_channel_link(&share_jid, cx);
                                            });
                                        })
                                        .child("Share channel link"),
                                ),
                        ),
                )
                .into_any_element();
        }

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
    let album_children = Arc::clone(&cache.album_children);

    let gutter = layout.conversation_padding();
    let media_state = state.clone();
    let media_hits = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let painted_media = std::rc::Rc::clone(&media_hits);
    let media_entity = entity.clone();
    let media_chat = chat_jid.clone();

    let show_scroll_down = items.len() > 4 && state.logical_scroll_top().item_ix + 3 < items.len();
    let scroll_down_entity = entity.clone();

    div()
        .flex_1()
        .min_h(Pixels::ZERO)
        .bg(cx.theme().background)
        .relative()
        .overflow_hidden()
        .on_children_prepainted(move |_, _, cx| {
            if media_entity.read(cx).media_cache().is_none() {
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
        .child(render_doodle_wallpaper(cx))
        .child(div().absolute().size_0().child(RetainedSelectionKeepalive))
        .child(
            list(state.clone(), move |ix, _window, cx| {
                // An album row draws its children inside itself, so
                // the row reports every deferred picture it paints,
                // not only the parent's.
                let media_ids: Vec<String> = match items.get(ix) {
                    Some(TimelineItem::Message { ix, .. }) => messages
                        .get(*ix)
                        .map(|message| {
                            let children: Vec<&oxidezap_core::ChatMessage> = album_children
                                .get(&message.id)
                                .map(|child_ixs| {
                                    child_ixs
                                        .iter()
                                        .filter_map(|&cix| messages.get(cix).map(Arc::as_ref))
                                        .collect()
                                })
                                .unwrap_or_default();
                            row_media_ids(message, &children, |candidate| {
                                entity.read(cx).has_media_reference(candidate)
                            })
                        })
                        .unwrap_or_default(),
                    _ => Vec::new(),
                };
                let is_channel_feed = chat_jid.ends_with("@newsletter");
                div()
                    .w_full()
                    .px(gutter)
                    .when(!media_ids.is_empty(), |element| {
                        let hits = std::rc::Rc::clone(&media_hits);
                        element.on_children_prepainted(move |bounds, _, _| {
                            if let Some(bounds) = bounds.first() {
                                for id in &media_ids {
                                    hits.borrow_mut().push((id.clone(), *bounds));
                                }
                            }
                        })
                    })
                    .child(
                        div()
                            .w_full()
                            .when(is_channel_feed, |el| {
                                el.max_w(layout.channel_feed_max_width()).mx_auto()
                            })
                            .child(render_row(
                                &items,
                                &messages,
                                &ids,
                                &text,
                                &album_children,
                                ix,
                                &entity,
                                &chat_jid,
                                is_group,
                                is_own_number,
                                has_composer,
                                layout,
                                metrics,
                                cx,
                            )),
                    )
                    .into_any_element()
            })
            .size_full()
            .pt(layout.conversation_gap())
            .pb(if has_composer {
                metrics.icon_button() * 2.4
            } else {
                metrics.space_lg()
            }),
        )
        .child(div().absolute().inset_0().child(Scrollbar::vertical(state)))
        .when(show_scroll_down, |el| {
            el.child(
                div()
                    .id("timeline-scroll-down")
                    .absolute()
                    .right(metrics.space_xl())
                    .bottom(if has_composer {
                        metrics.icon_button() * 2.2
                    } else {
                        metrics.space_xl()
                    })
                    .size(metrics.icon_button())
                    .rounded_full()
                    .bg(cx.theme().popover)
                    .border_1()
                    .border_color(parts::border_subtle(cx))
                    .shadow_md()
                    .cursor_pointer()
                    .hover(|s| s.bg(cx.theme().list_hover))
                    .tooltip(|window, cx| parts::smart_tooltip("Scroll to bottom", window, cx))
                    .flex()
                    .items_center()
                    .justify_center()
                    .on_click(move |_, _window, cx| {
                        scroll_down_entity.update(cx, |app, cx| {
                            app.scroll_to_last_message_and_notify(cx);
                        });
                    })
                    .child(
                        Icon::new(IconName::ChevronDown)
                            .size(metrics.icon())
                            .text_color(cx.theme().foreground),
                    ),
            )
        })
        .into_any_element()
}

fn render_channel_ghost_skeleton(
    layout: ResponsiveLayout,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use gpui::{Animation, AnimationExt as _};
    use std::time::Duration;

    let card_bg = cx.theme().popover;
    let border = parts::border_subtle(cx);
    let max_w = layout.channel_feed_max_width();

    let card = |ix: usize, show_media: bool| {
        div()
            .w_full()
            .max_w(max_w)
            .p(metrics.space_md())
            .rounded(metrics.radius_lg())
            .bg(card_bg)
            .border_1()
            .border_color(border)
            .flex()
            .flex_col()
            .gap(metrics.space_sm())
            .when(show_media, |el| {
                el.child(
                    crate::ui::SkeletonShimmer::full_width(
                        metrics.skeleton_media_height(),
                        metrics,
                    )
                    .radius(crate::ui::RadiusRole::Md),
                )
            })
            .child(
                crate::ui::SkeletonShimmer::relative_width(
                    if ix == 0 { 0.85 } else { 0.72 },
                    metrics.text_body(),
                    metrics,
                )
                .radius(crate::ui::RadiusRole::Full),
            )
            .child(
                crate::ui::SkeletonShimmer::relative_width(
                    if ix == 1 { 0.55 } else { 0.42 },
                    metrics.text_small(),
                    metrics,
                )
                .radius(crate::ui::RadiusRole::Full),
            )
            .child(
                div().w_full().flex().justify_end().child(
                    crate::ui::SkeletonShimmer::new(
                        metrics.avatar_header(),
                        metrics.text_micro(),
                        metrics,
                    )
                    .radius(crate::ui::RadiusRole::Full),
                ),
            )
            .with_animation(
                SharedString::from(format!("channel-ghost-{ix}")),
                Animation::new(Duration::from_millis(1200))
                    .repeat()
                    .with_easing(gpui::ease_in_out),
                |el, delta| {
                    let wave = (delta * std::f32::consts::PI).sin();
                    el.opacity(0.45 + 0.45 * wave)
                },
            )
    };

    div()
        .id("channel-loading-skeleton")
        .flex_1()
        .min_h(Pixels::ZERO)
        .bg(cx.theme().background)
        .relative()
        .overflow_hidden()
        .child(render_doodle_wallpaper(cx))
        .child(
            div()
                .size_full()
                .relative()
                .p(metrics.space_xl())
                .flex()
                .flex_col()
                .items_center()
                .justify_end()
                .gap(metrics.space_md())
                .child(card(0, true))
                .child(card(1, false))
                .child(card(2, false)),
        )
}

fn render_doodle_wallpaper(cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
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
                        .w(metrics.wallpaper_tile_width())
                        .h(metrics.wallpaper_tile_height())
                        .flex_shrink_0()
                        .text_color(parts::faint(cx))
                }))
        }))
}

#[allow(clippy::too_many_arguments)]
fn render_row(
    items: &[TimelineItem],
    messages: &[Arc<oxidezap_core::ChatMessage>],
    ids: &[BubbleIds],
    text: &[BubbleText],
    album_children: &std::collections::HashMap<String, Vec<usize>>,
    ix: usize,
    entity: &Entity<WhatsAppApp>,
    chat_jid: &SharedString,
    is_group: bool,
    is_own_number: bool,
    has_composer: bool,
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

            let sender_avatar_key = (is_group && !msg.is_from_me && *starts_run)
                .then(|| {
                    entity
                        .read(cx)
                        .sender_avatar_key_for(&msg.sender)
                        .map(str::to_owned)
                })
                .flatten();
            let needs_sender_avatar = sender_avatar_key
                .as_deref()
                .and_then(crate::session::get_avatar_image)
                .is_none();
            if is_group
                && !msg.is_from_me
                && *starts_run
                && needs_sender_avatar
                && !msg.sender.is_empty()
            {
                let demand_entity = entity.clone();
                let demand_jid = msg.sender.clone();
                cx.defer(move |cx| {
                    demand_entity.update(cx, |app, _| app.demand_sender_avatar(&demand_jid));
                });
            }

            let sender_phone = (is_group && !msg.is_from_me && *starts_run)
                .then(|| entity.read(cx).phone_for_jid(&msg.sender))
                .flatten();
            if is_group
                && !msg.is_from_me
                && *starts_run
                && sender_phone.is_none()
                && msg.sender.ends_with("@lid")
            {
                let demand_entity = entity.clone();
                let demand_jid = msg.sender.clone();
                cx.defer(move |cx| {
                    demand_entity.update(cx, |app, _| app.demand_sender_phone(&demand_jid));
                });
            }

            let quoted_sender_phone = msg.quoted.as_ref().and_then(|quote| {
                let app = entity.read(cx);
                let is_self = quote.sender == "Me" || app.is_own_number(&quote.sender);
                if is_self {
                    return None;
                }
                let phone = app.phone_for_jid(&quote.sender);
                if phone.is_none() && quote.sender.ends_with("@lid") {
                    let demand_entity = entity.clone();
                    let demand_jid = quote.sender.clone();
                    cx.defer(move |cx| {
                        demand_entity.update(cx, |app, _| app.demand_sender_phone(&demand_jid));
                    });
                }
                phone
            });

            let app = entity.read(cx);
            let quoted_media = msg.quoted.as_ref().and_then(|quote| {
                let target_msg = messages.iter().find(|m| m.id == quote.message_id);
                let (image, is_animated_sticker, duration_secs) = if let Some(target) = target_msg
                    && let Some(m) = target.media.as_ref()
                {
                    let img = (!m.data.is_empty())
                        .then(|| app.get_decoded_image(&target.id, m, cx))
                        .flatten();
                    (img, m.is_animated, m.duration_secs)
                } else {
                    (None, quote.is_animated, quote.duration_secs)
                };
                let image = image.or_else(|| {
                    quote
                        .thumbnail
                        .as_deref()
                        .and_then(|bytes| cached_quote_thumbnail(&quote.message_id, bytes))
                });
                (image.is_some() || duration_secs.is_some() || quote.kind.is_some()).then_some(
                    QuotedMediaPreview {
                        image,
                        is_animated_sticker,
                        duration_secs,
                    },
                )
            });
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
            let video_frame = app.video_current_frame(chat_jid, message_id);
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
            let album_items = album_children
                .get(message_id)
                .map(|child_ixs| {
                    child_ixs
                        .iter()
                        .filter_map(|&cix| {
                            let child = messages.get(cix)?;
                            let child_img = child.media.as_ref().and_then(|m| {
                                (!m.data.is_empty())
                                    .then(|| app.get_decoded_image(&child.id, m, cx))
                                    .flatten()
                            });
                            Some((Arc::clone(child), child_img))
                        })
                        .collect()
                })
                .unwrap_or_default();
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
                has_composer,
                quoted_sender_is_self: msg
                    .quoted
                    .as_ref()
                    .is_some_and(|quote| quote.sender == "Me" || app.is_own_number(&quote.sender)),
                quoted_sender_phone,
                quoted_media,
                sender_avatar_key,
                sender_phone,
                starts_run: *starts_run,
                video_player_state: app.video_player_state(chat_jid, message_id),
                video_frame,
                decoded_image,
                media_settled,
                audio,
                playback_speed: app.playback_speed(),
                is_downloading: app.is_downloading(message_id)
                    || app.is_document_downloading(message_id),
                saved_document_path: app.saved_document_path(message_id),
                reaction_picker_open: app.reaction_picker_for() == Some(message_id.as_str()),
                reaction_details_open: app.reaction_details_for() == Some(message_id.as_str()),
                selecting: app
                    .selection_in(chat_jid)
                    .filter(|_| WhatsAppApp::can_forward(msg))
                    .map(|selected| selected.contains(message_id)),
                is_preparing: app.is_audio_preparing(message_id),
                album_items,
            };

            render_message_bubble(props, entity.clone(), layout, cx).into_any_element()
        }
    }
}

fn cached_quote_thumbnail(
    message_id: &str,
    bytes: &[u8],
) -> Option<crate::retained_image::RetainedImage> {
    if bytes.is_empty() {
        return None;
    }
    thread_local! {
        static CACHE: std::cell::RefCell<indexmap::IndexMap<String, crate::retained_image::RetainedImage>> =
            std::cell::RefCell::new(indexmap::IndexMap::new());
    }
    CACHE.with(|cell| {
        if let Some(hit) = cell.borrow().get(message_id).cloned() {
            return Some(hit);
        }
        let format = if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            gpui::ImageFormat::Webp
        } else if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
            gpui::ImageFormat::Png
        } else {
            gpui::ImageFormat::Jpeg
        };
        let retained = crate::retained_image::RetainedImage::new(gpui::Image::from_bytes(
            format,
            bytes.to_vec(),
        ));
        let mut map = cell.borrow_mut();
        if map.len() >= 128 {
            map.shift_remove_index(0);
        }
        map.insert(message_id.to_owned(), retained.clone());
        Some(retained)
    })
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
                .shadow_sm()
                .text_size(metrics.text_meta())
                .font_weight(gpui::FontWeight::MEDIUM)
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

#[cfg(test)]
mod tests {
    use super::row_media_ids;
    use oxidezap_core::fixtures;

    #[test]
    fn a_visible_album_row_reports_its_deferred_children() {
        let parent = fixtures::message("album", fixtures::PEER, "");
        let child = fixtures::message("child", fixtures::PEER, "");
        let settled = fixtures::message("settled", fixtures::PEER, "");
        let ids = row_media_ids(&parent, &[&child, &settled], |message| {
            message.id != "settled"
        });
        assert_eq!(ids, ["album", "child"]);
    }
}
