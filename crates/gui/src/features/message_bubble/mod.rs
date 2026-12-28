//! One message bubble in the timeline, composed from universal Content(Parent) primitives.

pub mod audio;
pub(crate) mod business;
mod media;
mod poll;
mod quote;
mod reactions;
mod system;

use std::sync::Arc;

use gpui::{
    App, Entity, InteractiveElement as _, IntoElement, ParentElement as _, Pixels, RenderImage,
    SharedString, StatefulInteractiveElement as _, Styled as _, div, prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::menu::{ContextMenuExt as _, PopupMenuItem};
use gpui_component::{IconName, h_flex, v_flex};
use oxidezap_core::ChatMessage;

use crate::retained_image::RetainedImage;
use crate::state::{
    BubbleIds, CopyMessage, DeleteSentMessage, EditMessage, ForwardMessage, OpenMessageLink,
    ReplyToMessage, RetryMessage, SelectMessage, WhatsAppApp, can_delete_sent, can_edit_text,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{
    ActionButton, AvatarNode, BubbleText, IconButton, ProductIcon, ResponsiveLayout, RichTextNode,
    SelectionCheckbox, StatusTicks, parts,
};
use crate::utils::format_time_local;
use crate::video::VideoPlayerState;

pub use media::decode_sticker;
#[allow(unused_imports)]
pub(crate) use media::sticker_payload_is_valid;
pub use quote::QuotedMediaPreview;
pub use system::{render_encryption_notice, render_notice};

use media::{MediaProps, render_media_content, resolve_media_dimensions};
use poll::render_poll;
use quote::render_quote;
use reactions::{render_reaction_details_popover, render_reaction_picker, render_reactions};

/// Everything one bubble needs, gathered by the timeline.
pub struct BubbleProps {
    pub ids: BubbleIds,
    pub text: BubbleText,
    pub message: Arc<ChatMessage>,
    pub chat_jid: SharedString,
    pub selection_order: u64,
    pub attempted_vote: Option<u32>,
    pub playing_message_id: Option<String>,
    pub is_group: bool,
    pub is_own_number: bool,
    pub quoted_sender_is_self: bool,
    pub quoted_sender_phone: Option<String>,
    pub quoted_media: Option<QuotedMediaPreview>,
    pub sender_avatar_key: Option<String>,
    pub sender_phone: Option<String>,
    pub starts_run: bool,
    pub video_player_state: Option<VideoPlayerState>,
    pub video_frame: Option<Arc<RenderImage>>,
    pub decoded_image: Option<RetainedImage>,
    pub media_settled: bool,
    pub audio: Option<AudioProgress>,
    pub playback_speed: f32,
    pub is_downloading: bool,
    pub saved_document_path: Option<std::path::PathBuf>,
    pub reaction_picker_open: bool,
    pub reaction_details_open: bool,
    pub is_preparing: bool,
    pub selecting: Option<bool>,
    pub album_items: Vec<(Arc<ChatMessage>, Option<RetainedImage>)>,
}

/// How far into a voice note the player is.
#[derive(Debug, Clone, Copy)]
pub struct AudioProgress {
    pub fraction: f32,
    pub elapsed_secs: f32,
}

/// The rich cards a bubble may draw. A revoked message
/// draws none of its original content, however much of it
/// the copy in hand still carries: the deletion ack can
/// land before the store refresh replaces the row, and
/// `mark_revoked` does not clear these newer fields. The
/// sticker-pack card additionally suppressed the deletion
/// text itself through `has_sticker_pack`.
fn link_preview_card(message: &ChatMessage) -> Option<&oxidezap_core::LinkPreview> {
    (!message.revoked)
        .then_some(message.link_preview.as_ref())
        .flatten()
}

fn sticker_pack_card(message: &ChatMessage) -> Option<&oxidezap_core::StickerPackContent> {
    (!message.revoked)
        .then_some(message.sticker_pack.as_ref())
        .flatten()
}

pub fn render_message_bubble(
    props: BubbleProps,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let ids = props.ids;
    let message = props.message;
    if let Some(notice) = &message.system {
        return div()
            .w_full()
            .flex()
            .justify_center()
            .pt(metrics.bubble_gap_authored())
            .child(system::render_system_row(
                notice,
                message.sender.clone(),
                message.id.clone(),
                entity,
                metrics,
                cx,
            ))
            .into_any_element();
    }
    let is_from_me = message.is_from_me;
    let message_id = message.id.clone();
    let bubble_id = ids.bubble.clone();
    let content = &props.text;
    let time: SharedString = format_time_local(&message.timestamp).into();
    let menu_message = message.clone();
    let status = message.delivery_in(props.is_own_number);
    let edited = message.edited && !message.revoked;
    let is_playing = props.playing_message_id.as_deref() == Some(message_id.as_str());
    let has_reactions = !message.reactions.is_empty();

    let sender_name: Option<SharedString> = (props.is_group && !is_from_me && props.starts_run)
        .then(|| SharedString::from(message.author_label().into_owned()));
    let sender_phone: Option<String> = (props.is_group && !is_from_me && props.starts_run)
        .then_some(props.sender_phone)
        .flatten();
    let sender_hue = cx.product().speaker(&message.sender);
    let show_group_avatar_gutter =
        props.is_group && !is_from_me && !props.chat_jid.ends_with("@newsletter");
    let group_avatar_gutter = show_group_avatar_gutter.then(|| {
        let av_size = metrics.avatar_inline();
        if props.starts_run {
            let av_source = props
                .sender_avatar_key
                .as_deref()
                .and_then(crate::session::get_avatar_image);
            let av_label = message.author_label().into_owned();
            let av_jid = message.sender.clone();
            let av_entity = entity.clone();
            let av_name = av_label.clone();
            div()
                .id(SharedString::from(format!("bubble-av-{message_id}")))
                .flex_shrink_0()
                .cursor_pointer()
                .rounded_full()
                .hover(|s| s.opacity(0.88))
                .on_click(move |_, _window, cx| {
                    cx.stop_propagation();
                    av_entity.update(cx, |app, cx| {
                        app.open_contact_info(av_jid.clone(), av_name.clone(), cx);
                    });
                })
                .child(
                    AvatarNode::new(message.sender.clone(), &av_label, av_size)
                        .image(av_source)
                        .on(cx.theme().background),
                )
                .into_any_element()
        } else {
            div().w(av_size).flex_shrink_0().into_any_element()
        }
    });

    let product = cx.product();
    let (bubble_bg, bubble_fg) = if is_from_me {
        (product.message_sent(), product.on_message_sent())
    } else {
        (product.message_received(), product.on_message_received())
    };

    let retry_entity = entity.clone();
    let menu_entity = entity.clone();
    let retry_id = message_id.clone();
    let failed = message.is_failed();
    let can_retry = message.resend().is_some();

    let menu_id = message_id.clone();
    let menu_text = message
        .business
        .as_ref()
        .map_or_else(|| message.content.clone(), |business| business.summary());
    let menu_failed = can_retry;
    let menu_jid = props.chat_jid.clone();
    let now_ms = wacore::time::now_millis();
    let menu_delete_for_me = can_delete_sent(&message, false, now_ms);
    let menu_delete_for_everyone = can_delete_sent(&message, true, now_ms);
    let is_channel = props.chat_jid.ends_with("@newsletter");
    let menu_links = content.link_targets().clone();
    // A revoked bubble is a tombstone: no quoted, card,
    // poll, album or media surface draws the original
    // content, whatever fields the held copy still carries.
    // A revoked sticker is not a bare sticker either, so
    // the deletion text keeps its bubble.
    let live = !message.revoked;
    let has_album = live && !props.album_items.is_empty();
    let has_sticker_pack = sticker_pack_card(&message).is_some();
    let is_bare_sticker = live
        && !has_sticker_pack
        && !has_album
        && link_preview_card(&message).is_none()
        && message.poll.is_none()
        && message.business.is_none()
        && content.is_empty()
        && message
            .media
            .as_ref()
            .is_some_and(|m| m.media_type == oxidezap_core::MediaType::Sticker);
    let is_quoted_sticker = is_bare_sticker && message.quoted.is_some();
    let (layout_max_media_w, layout_max_media_h) = layout.max_media_bounds();
    let max_media_w = if is_channel {
        (f32::from(layout.channel_feed_max_width()) - f32::from(metrics.bubble_padding_x() * 2.0))
            .max(120.0)
    } else {
        layout_max_media_w
    };
    let max_media_h = if is_channel {
        (f32::from(layout.viewport().height) * 0.72).max(320.0)
    } else {
        layout_max_media_h
    };
    let bubble_max_w = if is_channel {
        layout.channel_feed_max_width()
    } else {
        match message.media.as_ref() {
            Some(media)
                if matches!(
                    media.media_type,
                    oxidezap_core::MediaType::Image | oxidezap_core::MediaType::Video
                ) =>
            {
                let fallback = if media.media_type == oxidezap_core::MediaType::Video {
                    (300, 200)
                } else {
                    (300, 225)
                };
                let (nat_w, nat_h) =
                    resolve_media_dimensions(media, props.decoded_image.as_ref(), fallback);
                let (display_w, _) = crate::utils::scale_media_dimensions_in_bounds(
                    nat_w,
                    nat_h,
                    max_media_w,
                    max_media_h,
                );
                Pixels::from(
                    (display_w + f32::from(metrics.bubble_padding_x() * 2.0))
                        .max(f32::from(metrics.media_max_size_compact()) * 0.72),
                )
                .min(layout.max_bubble_width())
            }
            _ => layout.max_bubble_width(),
        }
    };

    let show_quick_actions =
        !is_channel && props.selecting.is_none() && !message.revoked && !failed;
    let quick_actions = show_quick_actions.then(|| {
        let react_entity = entity.clone();
        let react_id = message_id.clone();
        let reply_entity = entity.clone();
        let reply_id = message_id.clone();
        let btn_size = metrics.icon_button() * 0.8;
        let icon_color = parts::subtle(cx);
        div()
            .invisible()
            .group_hover(ids.group.clone(), |s| s.visible())
            .flex_shrink_0()
            .self_center()
            .flex()
            .items_center()
            .gap(metrics.space_xxs())
            .px(metrics.space_xxs())
            .rounded_full()
            .bg(cx.theme().popover)
            .border_1()
            .border_color(parts::border_subtle(cx))
            .shadow_sm()
            .child(
                IconButton::new(
                    SharedString::from(format!("quick-react-{message_id}")),
                    gpui_component::Icon::new(ProductIcon::Smile)
                        .size(metrics.icon_small())
                        .text_color(icon_color),
                    metrics,
                )
                .size(btn_size)
                .tooltip(crate::tr!(React))
                .stop_propagation(true)
                .on_click(move |_, _window, cx| {
                    react_entity.update(cx, |app, cx| {
                        app.toggle_reaction_picker(&react_id, cx);
                    });
                }),
            )
            .child(
                IconButton::new(
                    SharedString::from(format!("quick-reply-{message_id}")),
                    gpui_component::Icon::new(ProductIcon::Reply)
                        .size(metrics.icon_small())
                        .text_color(icon_color),
                    metrics,
                )
                .size(btn_size)
                .tooltip(crate::tr!(Reply))
                .stop_propagation(true)
                .on_click(move |_, window, cx| {
                    reply_entity.update(cx, |app, cx| {
                        app.begin_reply(&reply_id, window, cx);
                    });
                }),
            )
    });
    let (leading_actions, trailing_actions) = if is_from_me {
        (quick_actions, None)
    } else {
        (None, quick_actions)
    };

    div()
        .id(ids.row.clone())
        .w_full()
        .min_w(Pixels::ZERO)
        .flex()
        .group(ids.group.clone())
        .map(|el| {
            if is_channel {
                el.justify_center()
            } else if is_from_me {
                el.justify_end()
            } else {
                el.justify_start()
            }
        })
        .pt(if props.starts_run {
            metrics.bubble_gap_authored()
        } else {
            metrics.bubble_gap_grouped()
        })
        .when(show_group_avatar_gutter, |el| el.items_start())
        .when(!show_group_avatar_gutter, |el| el.items_end())
        .gap(metrics.space_sm())
        .when_some(props.selecting, |el, ticked| {
            let toggle = entity.clone();
            let toggle_id = message_id.clone();
            let toggle_box = toggle.clone();
            let toggle_box_id = toggle_id.clone();
            el.cursor_pointer()
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |app, cx| app.toggle_selected(&toggle_id, cx));
                })
                .child(
                    SelectionCheckbox::new(ids.select.clone(), ticked, metrics).on_click(
                        move |_, _, cx| {
                            cx.stop_propagation();
                            toggle_box
                                .update(cx, |app, cx| app.toggle_selected(&toggle_box_id, cx));
                        },
                    ),
                )
        })
        .children(group_avatar_gutter)
        .children(leading_actions)
        .child(
            v_flex()
                .min_w(Pixels::ZERO)
                .when(is_channel, |el| el.w_full())
                .when(is_from_me, |el| el.items_end())
                .when(!is_from_me, |el| el.items_start())
                .child(
                    div()
                        .relative()
                        .when(is_channel, |el| el.w_full())
                        .child(
                            div()
                                .id(bubble_id)
                                .when(is_channel, |el| el.w_full())
                                .max_w(bubble_max_w)
                                .when(!is_bare_sticker, |el| {
                                    el.overflow_hidden()
                                        .px(metrics.bubble_padding_x() * 0.72)
                                        .py(metrics.bubble_padding_y() * 0.60)
                                        .rounded(metrics.radius_md())
                                        .when(props.starts_run && !is_channel, |el| {
                                            if is_from_me {
                                                el.rounded_tr(Pixels::ZERO)
                                            } else {
                                                el.rounded_tl(Pixels::ZERO)
                                            }
                                        })
                                        .bg(bubble_bg)
                                        .text_color(bubble_fg)
                                        .when(!failed && !is_from_me, |el| {
                                            el.border_1().border_color(parts::border_subtle(cx))
                                        })
                                        .when(failed, |el| {
                                            el.border_1().border_color(cx.theme().danger)
                                        })
                                })
                                .when(is_bare_sticker, |el| el.text_color(bubble_fg))
                                .child(
                                    v_flex()
                                        .gap(metrics.space_xs())
                                        .when(live && message.is_forwarded, |el| {
                                            el.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_xs())
                                                    .text_size(metrics.text_meta())
                                                    .italic()
                                                    .text_color(if is_from_me {
                                                        product.message_sent_meta()
                                                    } else {
                                                        parts::subtle(cx)
                                                    })
                                                    .child(
                                                        gpui_component::Icon::new(
                                                            IconName::ArrowRight,
                                                        )
                                                        .size(metrics.text_meta())
                                                        .text_color(if is_from_me {
                                                            product.message_sent_meta()
                                                        } else {
                                                            parts::subtle(cx)
                                                        }),
                                                    )
                                                    .child(crate::tr!(Forwarded)),
                                            )
                                        })
                                        .when(is_bare_sticker && is_from_me, |el| el.items_end())
                                        .when(is_bare_sticker && !is_from_me, |el| el.items_start())
                                        .when(is_bare_sticker, |el| {
                                            // For bare stickers, only the top header/quote gets a card;
                                            // unquoted stickers have no box or border at all, only the header.
                                            let top_header =
                                                sender_name.clone().map(|name| {
                                                    let raw_name = name.to_string();
                                                    let display_name = if sender_phone.is_some()
                                                        && !raw_name.starts_with('+')
                                                        && !raw_name.starts_with('~')
                                                    {
                                                        format!("~ {raw_name}")
                                                    } else {
                                                        raw_name.clone()
                                                    };
                                                    let name_entity = entity.clone();
                                                    let name_jid = message.sender.clone();
                                                    let name_for_info = raw_name;
                                                    let phone_entity = entity.clone();
                                                    div()
                                            .w_full()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap(metrics.space_md())
                                            .child(
                                                div()
                                                    .id(SharedString::from(format!(
                                                        "bubble-sender-{message_id}"
                                                    )))
                                                    .min_w(Pixels::ZERO)
                                                    .overflow_hidden()
                                                    .cursor_pointer()
                                                    .text_size(metrics.text_small())
                                                    .font_weight(gpui::FontWeight::SEMIBOLD)
                                                    .text_color(sender_hue)
                                                    .hover(|s| s.underline())
                                                    .on_click(move |_, _window, cx| {
                                                        cx.stop_propagation();
                                                        name_entity.update(cx, |app, cx| {
                                                            app.open_contact_info(
                                                                name_jid.clone(),
                                                                name_for_info.clone(),
                                                                cx,
                                                            );
                                                        });
                                                    })
                                                    .child(crate::emoji::render_inline_text(
                                                        display_name,
                                                        metrics.text_small() * 1.32,
                                                    )),
                                            )
                                            .when_some(sender_phone.clone(), |el, num| {
                                                let copy_num = num.clone();
                                                el.child(
                                                    div()
                                                        .id(SharedString::from(format!(
                                                            "bubble-phone-{message_id}"
                                                        )))
                                                        .flex_shrink_0()
                                                        .whitespace_nowrap()
                                                        .cursor_pointer()
                                                        .text_size(metrics.text_micro())
                                                        .text_color(parts::subtle(cx))
                                                        .hover(|s| s.underline())
                                                        .tooltip(|window, cx| {
                                                            parts::smart_tooltip(
                                                                "Click to copy number",
                                                                window,
                                                                cx,
                                                            )
                                                        })
                                                        .on_click(move |_, _window, cx| {
                                                            cx.stop_propagation();
                                                            phone_entity.update(cx, |app, cx| {
                                                                app.copy_phone_number(
                                                                    &copy_num, cx,
                                                                );
                                                            });
                                                        })
                                                        .child(num),
                                                )
                                            })
                                                });
                                            if is_quoted_sticker {
                                                let quote_el =
                                                    message.quoted.as_ref().map(|quoted| {
                                                        render_quote(
                                                            quoted,
                                                            props.quoted_media.clone(),
                                                            props.quoted_sender_is_self,
                                                            props.quoted_sender_phone.clone(),
                                                            is_from_me,
                                                            entity.clone(),
                                                            metrics,
                                                            cx,
                                                        )
                                                    });
                                                el.child(
                                                    div()
                                                        .relative()
                                                        .child(
                                                            v_flex()
                                                                .gap(metrics.space_xs())
                                                                .max_w(bubble_max_w)
                                                                .overflow_hidden()
                                                                .px(metrics.bubble_padding_x()
                                                                    * 0.72)
                                                                .py(metrics.bubble_padding_y()
                                                                    * 0.60)
                                                                .rounded(metrics.radius_md())
                                                                .when(props.starts_run, |el| {
                                                                    if is_from_me {
                                                                        el.rounded_tr(Pixels::ZERO)
                                                                    } else {
                                                                        el.rounded_tl(Pixels::ZERO)
                                                                    }
                                                                })
                                                                .bg(bubble_bg)
                                                                .when(
                                                                    !failed && !is_from_me,
                                                                    |el| {
                                                                        el.border_1().border_color(
                                                                            parts::border_subtle(
                                                                                cx,
                                                                            ),
                                                                        )
                                                                    },
                                                                )
                                                                .when(failed, |el| {
                                                                    el.border_1().border_color(
                                                                        cx.theme().danger,
                                                                    )
                                                                })
                                                                .children(top_header)
                                                                .children(quote_el),
                                                        )
                                                        .when(props.starts_run, |el| {
                                                            let tail_border = if failed {
                                                                Some(cx.theme().danger)
                                                            } else if !is_from_me {
                                                                Some(parts::border_subtle(cx))
                                                            } else {
                                                                None
                                                            };
                                                            el.child(render_bubble_tail(
                                                                is_from_me,
                                                                bubble_bg,
                                                                tail_border,
                                                                metrics,
                                                            ))
                                                        }),
                                                )
                                            } else {
                                                el.children(top_header)
                                            }
                                        })
                                        .when(!is_bare_sticker, |el| {
                                            el.children(sender_name.map(|name| {
                                                let raw_name = name.to_string();
                                                let display_name = if sender_phone.is_some()
                                                    && !raw_name.starts_with('+')
                                                    && !raw_name.starts_with('~')
                                                {
                                                    format!("~ {raw_name}")
                                                } else {
                                                    raw_name.clone()
                                                };
                                                let name_entity = entity.clone();
                                                let name_jid = message.sender.clone();
                                                let name_for_info = raw_name;
                                                let phone_entity = entity.clone();
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_center()
                                                    .justify_between()
                                                    .gap(metrics.space_md())
                                                    .child(
                                                        div()
                                                            .id(SharedString::from(format!(
                                                                "bubble-sender-{message_id}"
                                                            )))
                                                            .min_w(Pixels::ZERO)
                                                            .overflow_hidden()
                                                            .cursor_pointer()
                                                            .text_size(metrics.text_small())
                                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                                            .text_color(sender_hue)
                                                            .hover(|s| s.underline())
                                                            .on_click(move |_, _window, cx| {
                                                                cx.stop_propagation();
                                                                name_entity.update(
                                                                    cx,
                                                                    |app, cx| {
                                                                        app.open_contact_info(
                                                                            name_jid.clone(),
                                                                            name_for_info.clone(),
                                                                            cx,
                                                                        );
                                                                    },
                                                                );
                                                            })
                                                            .child(
                                                                crate::emoji::render_inline_text(
                                                                    display_name,
                                                                    metrics.text_small() * 1.32,
                                                                ),
                                                            ),
                                                    )
                                                    .when_some(sender_phone.clone(), |el, num| {
                                                        let copy_num = num.clone();
                                                        el.child(
                                                            div()
                                                                .id(SharedString::from(format!(
                                                                    "bubble-phone-{message_id}"
                                                                )))
                                                                .flex_shrink_0()
                                                                .whitespace_nowrap()
                                                                .cursor_pointer()
                                                                .text_size(metrics.text_micro())
                                                                .text_color(parts::subtle(cx))
                                                                .hover(|s| s.underline())
                                                                .tooltip(|window, cx| {
                                                                    parts::smart_tooltip(
                                                                        "Click to copy number",
                                                                        window,
                                                                        cx,
                                                                    )
                                                                })
                                                                .on_click(move |_, _window, cx| {
                                                                    cx.stop_propagation();
                                                                    phone_entity.update(
                                                                        cx,
                                                                        |app, cx| {
                                                                            app.copy_phone_number(
                                                                                &copy_num, cx,
                                                                            );
                                                                        },
                                                                    );
                                                                })
                                                                .child(num),
                                                        )
                                                    })
                                            }))
                                        })
                                        .when(!is_bare_sticker, |el| {
                                            el.children(
                                                message.quoted.as_ref().filter(|_| live).map(
                                                    |quoted| {
                                                        render_quote(
                                                            quoted,
                                                            props.quoted_media.clone(),
                                                            props.quoted_sender_is_self,
                                                            props.quoted_sender_phone.clone(),
                                                            is_from_me,
                                                            entity.clone(),
                                                            metrics,
                                                            cx,
                                                        )
                                                    },
                                                ),
                                            )
                                        })
                                        .children(link_preview_card(&message).map(|preview| {
                                            render_link_preview_card(
                                                preview,
                                                props.decoded_image.as_ref(),
                                                message.media.as_ref(),
                                                is_channel,
                                                props.is_downloading,
                                                max_media_w,
                                                max_media_h,
                                                &message_id,
                                                metrics,
                                                cx,
                                            )
                                        }))
                                        .children(message.business.as_ref().filter(|_| live).map(
                                            |_| {
                                                business::render_header(
                                                    content.business(),
                                                    props.selection_order,
                                                    is_from_me,
                                                    metrics,
                                                    cx,
                                                )
                                            },
                                        ))
                                        .children(message.poll.as_ref().filter(|_| live).map(
                                            |poll| {
                                                render_poll(
                                                    poll,
                                                    props.chat_jid.clone(),
                                                    &message_id,
                                                    is_from_me,
                                                    props.attempted_vote,
                                                    None,
                                                    entity.clone(),
                                                    metrics,
                                                    cx,
                                                )
                                            },
                                        ))
                                        .when(has_album, |el| {
                                            el.child(render_album_grid(
                                                &props.album_items,
                                                max_media_w,
                                                entity.clone(),
                                                metrics,
                                                cx,
                                            ))
                                        })
                                        .when_some(sticker_pack_card(&message), |el, pack| {
                                            el.child(render_sticker_pack_card(
                                                pack,
                                                props.chat_jid.to_string(),
                                                message_id.clone(),
                                                props.decoded_image.clone(),
                                                is_from_me,
                                                entity.clone(),
                                                metrics,
                                                cx,
                                            ))
                                        })
                                        .when_some(
                                            message.media.clone().filter(|_| {
                                                live && link_preview_card(&message).is_none()
                                                    && !has_album
                                                    && !has_sticker_pack
                                            }),
                                            |el, media_content| {
                                                render_media_content(
                                                    el,
                                                    media_content,
                                                    message_id.clone(),
                                                    is_from_me,
                                                    is_playing,
                                                    entity.clone(),
                                                    MediaProps {
                                                        chat_jid: props.chat_jid.clone(),
                                                        video_player_state: props
                                                            .video_player_state,
                                                        video_frame: props.video_frame.clone(),
                                                        decoded_image: props.decoded_image.clone(),
                                                        media_settled: props.media_settled,
                                                        audio: props.audio,
                                                        playback_speed: props.playback_speed,
                                                        listened: audio::played_label(
                                                            message.is_from_me,
                                                            message.status,
                                                        ),
                                                        is_downloading: props.is_downloading,
                                                        is_preparing: props.is_preparing,
                                                        saved_document_path: props
                                                            .saved_document_path
                                                            .clone(),
                                                        max_media_size: max_media_w,
                                                        max_media_height: max_media_h,
                                                        sticker_size: layout.sticker_size(),
                                                        fill_width: is_channel,
                                                    },
                                                    cx,
                                                )
                                            },
                                        )
                                        .child({
                                            let show_body = (message.revoked
                                                || message.poll.is_none())
                                                && !has_sticker_pack
                                                && !content.is_empty();
                                            let big_emojis = (show_body
                                                && message.media.is_none()
                                                && !has_album
                                                && content.link_targets().is_empty())
                                            .then(|| {
                                                crate::emoji::emoji_only_clusters(content.text())
                                            })
                                            .flatten();
                                            let use_inline_meta = show_body && big_emojis.is_none();
                                            let body_el = show_body.then(|| {
                                                if let Some(clusters) = big_emojis {
                                                    let size = if clusters.len() == 1 {
                                                        metrics.text_body() * 3.0
                                                    } else {
                                                        metrics.text_body() * 2.2
                                                    };
                                                    div()
                                                        .w_full()
                                                        .flex()
                                                        .items_center()
                                                        .justify_center()
                                                        .gap(metrics.space_xs())
                                                        .py(metrics.space_sm())
                                                        .children(clusters.into_iter().map(
                                                            |cluster| {
                                                                crate::emoji::Artwork::new(
                                                                    cluster, size,
                                                                )
                                                            },
                                                        ))
                                                        .into_any_element()
                                                } else {
                                                    div()
                                                        .when(use_inline_meta, |el| el.flex_1())
                                                        .when(!use_inline_meta, |el| el.w_full())
                                                        .min_w(Pixels::ZERO)
                                                        .text_size(metrics.text_body())
                                                        .line_height(metrics.line_height_body())
                                                        .text_color(bubble_fg)
                                                        .child(
                                                            RichTextNode::new(
                                                                content.clone(),
                                                                ids.selection_key.clone(),
                                                                props
                                                                    .selection_order
                                                                    .saturating_mul(3)
                                                                    .saturating_add(1),
                                                            )
                                                            .from_me(is_from_me),
                                                        )
                                                        .into_any_element()
                                                }
                                            });
                                            let meta_el = render_meta(
                                                time,
                                                status,
                                                if is_bare_sticker {
                                                    MetaSurface::Popover
                                                } else if is_from_me {
                                                    MetaSurface::SentBubble
                                                } else {
                                                    MetaSurface::ReceivedBubble
                                                },
                                                edited,
                                                ids.edited.clone(),
                                                metrics,
                                                cx,
                                            );
                                            if is_bare_sticker {
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .justify_end()
                                                    .child(
                                                        div()
                                                            .px(metrics.space_xs())
                                                            .py(Pixels::from(1.0))
                                                            .rounded_full()
                                                            .bg(cx.theme().popover.opacity(0.75))
                                                            .child(meta_el),
                                                    )
                                                    .into_any_element()
                                            } else if use_inline_meta {
                                                div()
                                                    .w_full()
                                                    .flex()
                                                    .items_end()
                                                    .gap(metrics.space_sm())
                                                    .children(body_el)
                                                    .child(meta_el)
                                                    .into_any_element()
                                            } else {
                                                v_flex()
                                                    .w_full()
                                                    .gap(metrics.space_xs())
                                                    .children(body_el)
                                                    .child(
                                                        div()
                                                            .w_full()
                                                            .flex()
                                                            .justify_end()
                                                            .child(meta_el),
                                                    )
                                                    .into_any_element()
                                            }
                                        })
                                        .children(message.business.as_ref().filter(|_| live).map(
                                            |business| {
                                                business::render_footer(
                                                    business,
                                                    content.business(),
                                                    props.selection_order,
                                                    is_from_me,
                                                    metrics,
                                                    cx,
                                                )
                                            },
                                        )),
                                ),
                        )
                        .when(props.starts_run && !is_channel && !is_bare_sticker, |el| {
                            let tail_border = if failed {
                                Some(cx.theme().danger)
                            } else if !is_from_me {
                                Some(parts::border_subtle(cx))
                            } else {
                                None
                            };
                            el.child(render_bubble_tail(
                                is_from_me,
                                bubble_bg,
                                tail_border,
                                metrics,
                            ))
                        }),
                )
                .when(can_retry, |el| {
                    el.child(
                        div().mt(metrics.space_xs()).child(
                            ActionButton::new(ids.retry.clone())
                                .ghost()
                                .danger()
                                .small(true)
                                .label(crate::tr!(NotSentRetry))
                                .tooltip(crate::tr!(SendThisMessageAgain))
                                .on_click(move |_, window, cx| {
                                    retry_entity.update(cx, |app, cx| {
                                        app.retry_send(&retry_id, window, cx)
                                    });
                                }),
                        ),
                    )
                })
                .when(props.reaction_details_open && has_reactions, |el| {
                    el.child(render_reaction_details_popover(
                        message.reactions.clone(),
                        None,
                        &message_id,
                        entity.clone(),
                        metrics,
                        cx,
                    ))
                })
                .when(props.reaction_picker_open, |el| {
                    el.child(render_reaction_picker(
                        &message_id,
                        entity.clone(),
                        metrics,
                        cx,
                    ))
                })
                .when(
                    has_reactions || (is_channel && WhatsAppApp::can_forward(&message)),
                    |el| {
                        el.child(render_reactions(
                            message.reactions.clone(),
                            is_from_me,
                            is_channel,
                            message_id.clone(),
                            WhatsAppApp::can_forward(&message),
                            entity.clone(),
                            metrics,
                            cx,
                        ))
                    },
                ),
        )
        .children(trailing_actions)
        .context_menu(move |menu, _window, _cx| {
            if is_channel {
                let mut menu = menu;
                if !menu_text.is_empty() {
                    let copy_text = menu_text.clone();
                    menu = menu.item(PopupMenuItem::new("Copy").icon(IconName::Copy).on_click(
                        move |_, _, cx| {
                            cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                copy_text.clone(),
                            ));
                        },
                    ));
                }
                if WhatsAppApp::can_forward(&menu_message) {
                    menu = menu.menu(
                        "Forward",
                        Box::new(ForwardMessage {
                            id: menu_id.clone().into(),
                        }),
                    );
                }
                let ask_text = menu_text.clone();
                menu = menu.item(
                    PopupMenuItem::new("Ask Meta AI")
                        .icon(IconName::Globe)
                        .on_click(move |_, _, cx| {
                            if !ask_text.is_empty() {
                                cx.write_to_clipboard(gpui::ClipboardItem::new_string(
                                    ask_text.clone(),
                                ));
                            }
                        }),
                );
                let star_entity = menu_entity.clone();
                let star_jid = menu_jid.to_string();
                let star_id = menu_id.clone();
                let star_label = if menu_message.starred {
                    "Unstar"
                } else {
                    "Star"
                };
                menu = menu.item(
                    PopupMenuItem::new(star_label)
                        .icon(IconName::Star)
                        .on_click(move |_, _, cx| {
                            star_entity.update(cx, |app, cx| {
                                app.toggle_star_message(&star_jid, &star_id, cx);
                            });
                        }),
                );
                let copy_link_entity = menu_entity.clone();
                let copy_link_jid = menu_jid.to_string();
                let copy_link_sid = menu_message.channel_server_id;
                menu = menu.item(
                    PopupMenuItem::new("Copy link")
                        .icon(IconName::ExternalLink)
                        .on_click(move |_, _, cx| {
                            copy_link_entity.update(cx, |app, cx| {
                                app.copy_channel_message_link(&copy_link_jid, copy_link_sid, cx);
                            });
                        }),
                );
                menu = menu.separator().menu(
                    "Select",
                    Box::new(SelectMessage {
                        id: menu_id.clone().into(),
                    }),
                );
                if menu_message.media.is_some() {
                    let save_entity = menu_entity.clone();
                    let save_jid = menu_jid.to_string();
                    let save_id = menu_id.clone();
                    menu = menu.item(
                        PopupMenuItem::new("Save as")
                            .icon(IconName::ArrowDown)
                            .on_click(move |_, _, cx| {
                                save_entity.update(cx, |app, cx| {
                                    app.save_media(&save_jid, &save_id, cx);
                                });
                            }),
                    );
                    let share_entity = menu_entity.clone();
                    let share_jid = menu_jid.to_string();
                    let share_sid = menu_message.channel_server_id;
                    menu = menu.item(
                        PopupMenuItem::new("Share")
                            .icon(IconName::ExternalLink)
                            .on_click(move |_, _, cx| {
                                share_entity.update(cx, |app, cx| {
                                    app.copy_channel_message_link(&share_jid, share_sid, cx);
                                });
                            }),
                    );
                    let open_entity = menu_entity.clone();
                    let open_id = menu_id.clone();
                    menu = menu.item(
                        PopupMenuItem::new("Open with")
                            .icon(IconName::ExternalLink)
                            .on_click(move |_, _, cx| {
                                open_entity.update(cx, |app, cx| {
                                    app.open_saved_document(&open_id, cx);
                                });
                            }),
                    );
                }
                menu = menu.separator().item(
                    PopupMenuItem::new("Report")
                        .icon(IconName::ThumbsDown)
                        .on_click(|_, _, _| {
                            log::info!("report requested for channel message");
                        }),
                );
                return menu;
            }
            let mut menu = menu;
            let react_entity = menu_entity.clone();
            let react_msg_id = menu_id.clone();
            menu = menu.item(PopupMenuItem::element(move |_window, cx| {
                let mut bar = div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_1()
                    .px_1()
                    .py_0p5();
                for emoji in WhatsAppApp::QUICK_REACTIONS {
                    let entity = react_entity.clone();
                    let msg_id = react_msg_id.clone();
                    let hover = cx.theme().accent;
                    bar = bar.child(
                        div()
                            .id(SharedString::from(format!("ctx-react-{msg_id}-{emoji}")))
                            .cursor_pointer()
                            .rounded_full()
                            .px_1p5()
                            .py_1()
                            .hover(move |s| s.bg(hover))
                            .child(crate::emoji::render_inline_text(
                                emoji.to_string(),
                                cx.product().metrics.text_title(),
                            ))
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                entity.update(cx, |app, cx| {
                                    app.toggle_reaction(&msg_id, emoji, window, cx);
                                });
                            }),
                    );
                }
                bar
            }));
            menu = menu.separator();
            menu = menu.item(
                PopupMenuItem::new(crate::tr!(Reply))
                    .icon(gpui_component::Icon::from(ProductIcon::Reply))
                    .action(Box::new(ReplyToMessage {
                        id: menu_id.clone().into(),
                    })),
            );
            if !menu_text.is_empty() {
                menu = menu.item(
                    PopupMenuItem::new(crate::tr!(CopyText))
                        .icon(IconName::Copy)
                        .action(Box::new(CopyMessage {
                            text: menu_text.clone().into(),
                        })),
                );
            }
            if WhatsAppApp::can_forward(&menu_message) {
                menu = menu
                    .item(
                        PopupMenuItem::new(crate::tr!(Forward))
                            .icon(IconName::ArrowRight)
                            .action(Box::new(ForwardMessage {
                                id: menu_id.clone().into(),
                            })),
                    )
                    .item(
                        PopupMenuItem::new(crate::tr!(SelectMessages))
                            .icon(IconName::Check)
                            .action(Box::new(SelectMessage {
                                id: menu_id.clone().into(),
                            })),
                    );
            }
            if can_edit_text(&menu_message, wacore::time::now_millis()) {
                menu = menu.item(
                    PopupMenuItem::new(crate::tr!(Edit))
                        .icon(gpui_component::Icon::from(ProductIcon::MessageSquare))
                        .action(Box::new(EditMessage {
                            id: menu_id.clone().into(),
                        })),
                );
            }
            for target in menu_links.iter() {
                menu = menu.item(
                    PopupMenuItem::new(crate::tr!(open_target, target))
                        .icon(IconName::ExternalLink)
                        .action(Box::new(OpenMessageLink {
                            url: target.clone(),
                        })),
                );
            }
            if menu_delete_for_everyone || menu_delete_for_me {
                menu = menu.separator();
            }
            if menu_delete_for_everyone {
                menu = menu.item(
                    PopupMenuItem::new(crate::tr!(DeleteForEveryone))
                        .icon(IconName::Delete)
                        .action(Box::new(DeleteSentMessage {
                            jid: menu_jid.clone(),
                            id: menu_id.clone().into(),
                            for_everyone: true,
                        })),
                );
            }
            if menu_delete_for_me {
                menu = menu.item(
                    PopupMenuItem::new(crate::tr!(DeleteForMe))
                        .icon(IconName::Delete)
                        .action(Box::new(DeleteSentMessage {
                            jid: menu_jid.clone(),
                            id: menu_id.clone().into(),
                            for_everyone: false,
                        })),
                );
            }
            if menu_failed {
                menu.separator().item(
                    PopupMenuItem::new(crate::tr!(SendAgain))
                        .icon(IconName::ArrowRight)
                        .action(Box::new(RetryMessage {
                            id: menu_id.clone().into(),
                        })),
                )
            } else {
                menu
            }
        })
        .into_any_element()
}

/// The ground the timestamp and ticks sit on. A bare
/// sticker has no bubble: its meta rides a translucent
/// popover pill, so the ink follows that surface — the
/// outgoing bubble's near-white meta on the light popover
/// was unreadable.
#[derive(Clone, Copy, PartialEq, Eq)]
enum MetaSurface {
    SentBubble,
    ReceivedBubble,
    Popover,
}

fn render_meta(
    time: SharedString,
    status: Option<oxidezap_core::MessageStatus>,
    surface: MetaSurface,
    edited: bool,
    edited_id: SharedString,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let colour = match surface {
        MetaSurface::Popover => parts::subtle(cx),
        MetaSurface::SentBubble => product.message_sent_meta(),
        MetaSurface::ReceivedBubble => product.message_received_meta(),
    };

    h_flex()
        .flex_shrink_0()
        .items_center()
        .gap(metrics.space_xs())
        .children(edited.then(|| {
            let selector = edited_id.clone();
            div()
                .id(edited_id)
                .debug_selector(move || selector.to_string())
                .text_size(metrics.text_micro())
                .text_color(colour)
                .child(crate::tr!(Edited))
        }))
        .child(
            div()
                .text_size(metrics.text_micro())
                .text_color(colour)
                .child(time),
        )
        .children(status.map(|status| {
            StatusTicks::new(status, metrics.icon_small())
                .on_accent(surface == MetaSurface::SentBubble)
        }))
}

fn render_bubble_tail(
    is_from_me: bool,
    fill: gpui::Hsla,
    border: Option<gpui::Hsla>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let tail_w = metrics.space_sm() * 0.9;
    let tail_h = metrics.space_sm() * 1.15;
    let overlap = Pixels::from(1.0);
    div()
        .absolute()
        .top_0()
        .when(is_from_me, |el| el.right(-(tail_w - overlap)))
        .when(!is_from_me, |el| el.left(-(tail_w - overlap)))
        .w(tail_w)
        .h(tail_h)
        .child(
            gpui::canvas(
                move |_, _, _| {},
                move |bounds, _, window, _| {
                    let mut builder = gpui::PathBuilder::fill();
                    let top_left = bounds.origin;
                    let top_right =
                        gpui::point(bounds.origin.x + bounds.size.width, bounds.origin.y);
                    let bottom_inner = if is_from_me {
                        gpui::point(bounds.origin.x, bounds.origin.y + bounds.size.height)
                    } else {
                        gpui::point(
                            bounds.origin.x + bounds.size.width,
                            bounds.origin.y + bounds.size.height,
                        )
                    };
                    if is_from_me {
                        builder.move_to(top_left);
                        builder.line_to(top_right);
                        builder.line_to(bottom_inner);
                    } else {
                        builder.move_to(top_right);
                        builder.line_to(top_left);
                        builder.line_to(bottom_inner);
                    }
                    builder.close();
                    if let Ok(path) = builder.build() {
                        window.paint_path(path, fill);
                    }
                    if let Some(stroke_color) = border {
                        let mut stroke = gpui::PathBuilder::stroke(Pixels::from(1.0));
                        if is_from_me {
                            stroke.move_to(top_left);
                            stroke.line_to(top_right);
                            stroke.line_to(bottom_inner);
                        } else {
                            stroke.move_to(top_right);
                            stroke.line_to(top_left);
                            stroke.line_to(bottom_inner);
                        }
                        if let Ok(path) = stroke.build() {
                            window.paint_path(path, stroke_color);
                        }
                    }
                },
            )
            .size_full(),
        )
}

fn preview_height(width: f32, max_height: f32, aspect: f32, metrics: Metrics) -> f32 {
    (width * aspect)
        .max(metrics.rem_size() * 8.75)
        .min(max_height.max(0.0))
}

#[allow(clippy::too_many_arguments)]
fn render_link_preview_card(
    preview: &oxidezap_core::LinkPreview,
    decoded_image: Option<&RetainedImage>,
    media: Option<&oxidezap_core::MediaContent>,
    is_channel: bool,
    is_downloading: bool,
    max_media_w: f32,
    max_media_h: f32,
    message_id: &str,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use gpui::StyledImage as _;
    let url = preview.url.clone();
    let host = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(&url)
        .split('/')
        .next()
        .unwrap_or(&url)
        .to_string();
    let loading_hq = is_channel
        && (is_downloading
            || media.is_some_and(|m| m.data_is_preview && !m.data_is_server_preview));
    let theme = cx.theme();
    let title = preview.title.clone();
    let description = preview.description.clone();

    // Decide card layout intelligently:
    // - Hero Banner: server HQ preview OR landscape high-res thumbnail (>= 300×150, ratio >= 1.25)
    // - Compact Horizontal Card: small/square thumbnail (prevents blurry upscaling)
    // - Text-only Card: no thumbnail bytes available
    let dims = if let Some(cached) = decoded_image {
        Some(media.map_or_else(
            || {
                image::ImageReader::new(std::io::Cursor::new(&cached.bytes))
                    .with_guessed_format()
                    .ok()
                    .and_then(|r| r.into_dimensions().ok())
                    .unwrap_or((1200, 630))
            },
            |m| resolve_media_dimensions(m, Some(cached), (1200, 630)),
        ))
    } else {
        preview.thumbnail.as_deref().map(|bytes| {
            image::ImageReader::new(std::io::Cursor::new(bytes))
                .with_guessed_format()
                .ok()
                .and_then(|r| r.into_dimensions().ok())
                .unwrap_or((120, 120))
        })
    };
    let is_server_hq = media.is_some_and(|m| m.data_is_server_preview);
    let is_hero = loading_hq
        || is_server_hq
        || dims.is_some_and(|(w, h)| w >= 300 && h >= 150 && (w as f32 / h.max(1) as f32) >= 1.25);

    let text_block = div()
        .flex_1()
        .min_w(Pixels::ZERO)
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .flex()
        .flex_col()
        .justify_center()
        .gap(metrics.space_xxs())
        .children(title.map(|t| {
            div()
                .text_size(metrics.text_body())
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .overflow_hidden()
                .text_ellipsis()
                .child(t)
        }))
        .children(description.map(|d| {
            div()
                .text_size(metrics.text_small())
                .text_color(theme.muted_foreground)
                .overflow_hidden()
                .text_ellipsis()
                .child(d)
        }))
        .child(
            div()
                .text_size(metrics.text_micro())
                .text_color(parts::subtle(cx))
                .child(host),
        );

    let card = div()
        .id(SharedString::from(format!("link-preview-{message_id}")))
        .w_full()
        .rounded(metrics.radius_md())
        .overflow_hidden()
        .bg(theme.secondary)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .cursor_pointer()
        .on_click(move |_, _, cx| {
            cx.open_url(&url);
        });

    if loading_hq {
        let preview_bytes = media
            .filter(|m| !m.data.is_empty())
            .map(|m| m.data.as_slice())
            .or(preview.thumbnail.as_deref());
        let hero_img = preview_bytes
            .and_then(crate::retained_image::blurred_preview_image)
            .map(|blurred| {
                let h = preview_height(max_media_w, max_media_h, 0.525, metrics);
                div()
                    .relative()
                    .w_full()
                    .h(Pixels::from(h))
                    .overflow_hidden()
                    .child(
                        gpui::img(blurred)
                            .size_full()
                            .object_fit(gpui::ObjectFit::Cover),
                    )
                    .child(media::render_water_blur_veil(
                        SharedString::from(format!("lp-{message_id}")),
                        cx,
                    ))
            });
        return card
            .flex()
            .flex_col()
            .children(hero_img)
            .child(text_block)
            .into_any_element();
    }

    if is_hero {
        let (nat_w, nat_h) = dims.unwrap_or((1200, 630));
        let h = preview_height(
            max_media_w,
            max_media_h,
            nat_h.max(1) as f32 / nat_w.max(1) as f32,
            metrics,
        );
        let hero_img = if let Some(cached) = decoded_image {
            Some(
                gpui::img(cached.source(false))
                    .w_full()
                    .h(Pixels::from(h))
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
            )
        } else {
            preview.thumbnail.clone().map(|bytes| {
                let format = crate::utils::mime_to_image_format("image/jpeg")
                    .unwrap_or(gpui::ImageFormat::Jpeg);
                let image = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
                gpui::img(image)
                    .w_full()
                    .h(Pixels::from(h))
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element()
            })
        };
        card.flex()
            .flex_col()
            .children(hero_img)
            .child(text_block)
            .into_any_element()
    } else if dims.is_some() {
        let thumb_img = if let Some(cached) = decoded_image {
            Some(
                gpui::img(cached.source(false))
                    .size(metrics.thumb_lg())
                    .flex_shrink_0()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element(),
            )
        } else {
            preview.thumbnail.clone().map(|bytes| {
                let format = crate::utils::mime_to_image_format("image/jpeg")
                    .unwrap_or(gpui::ImageFormat::Jpeg);
                let image = std::sync::Arc::new(gpui::Image::from_bytes(format, bytes));
                gpui::img(image)
                    .size(metrics.thumb_lg())
                    .flex_shrink_0()
                    .object_fit(gpui::ObjectFit::Cover)
                    .into_any_element()
            })
        };
        card.flex()
            .items_stretch()
            .children(thumb_img)
            .child(text_block)
            .into_any_element()
    } else {
        card.flex().flex_col().child(text_block).into_any_element()
    }
}

fn album_dimensions(max_width: f32, total: usize, metrics: Metrics) -> (f32, f32, f32, f32) {
    let width = max_width.min(metrics.rem_size() * 20.0).max(0.0);
    let gap = f32::from(metrics.space_xxs()).min(width);
    let cell = if total == 1 {
        width
    } else {
        (width - gap) * 0.5
    };
    let height = cell * if total <= 2 { 0.92 } else { 0.85 };
    (width, gap, cell, height)
}

fn render_album_grid(
    items: &[(Arc<ChatMessage>, Option<RetainedImage>)],
    max_media_w: f32,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use gpui::StyledImage as _;
    let total = items.len();
    let shown = total.min(4);
    let extra = total.saturating_sub(4);
    let (w, gap, cell_w, cell_h) = album_dimensions(max_media_w, total, metrics);
    let scrim = parts::scrim(cx);
    let on_scrim = parts::on_scrim(cx);
    let fallback_bg = cx.theme().secondary;
    let subtle = parts::subtle(cx);

    let tile = |ix: usize, (msg, img_opt): &(Arc<ChatMessage>, Option<RetainedImage>)| {
        let msg_id = msg.id.clone();
        let click_entity = entity.clone();
        let is_video = msg
            .media
            .as_ref()
            .is_some_and(|m| m.media_type == oxidezap_core::MediaType::Video);
        let badge = (ix == 3 && extra > 0).then(|| format!("+{extra}"));
        let media_el = if let Some(cached) = img_opt {
            gpui::img(cached.source(false))
                .size_full()
                .object_fit(gpui::ObjectFit::Cover)
                .into_any_element()
        } else {
            div()
                .size_full()
                .bg(fallback_bg)
                .flex()
                .items_center()
                .justify_center()
                .child(
                    gpui_component::Icon::new(if is_video {
                        crate::ui::ProductIcon::Film
                    } else {
                        crate::ui::ProductIcon::Image
                    })
                    .size(metrics.icon())
                    .text_color(subtle),
                )
                .into_any_element()
        };
        div()
            .id(SharedString::from(format!("album-tile-{msg_id}")))
            .relative()
            .w(Pixels::from(cell_w))
            .h(Pixels::from(cell_h))
            .overflow_hidden()
            .cursor_pointer()
            .on_click(move |_, window, cx| {
                click_entity.update(cx, |app, cx| app.open_media_viewer(&msg_id, window, cx));
            })
            .child(media_el)
            .when_some(badge, |el, label| {
                el.child(
                    div()
                        .absolute()
                        .inset_0()
                        .bg(scrim.opacity(0.55))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(metrics.text_title())
                        .font_weight(gpui::FontWeight::BOLD)
                        .text_color(on_scrim)
                        .child(label),
                )
            })
    };

    let row1_end = shown.min(2);
    let mut col = div()
        .w(Pixels::from(w))
        .rounded(metrics.radius_md())
        .overflow_hidden()
        .flex()
        .flex_col()
        .gap(Pixels::from(gap))
        .child(
            div().flex().gap(Pixels::from(gap)).children(
                items[..row1_end]
                    .iter()
                    .enumerate()
                    .map(|(i, it)| tile(i, it)),
            ),
        );
    if shown > 2 {
        col = col.child(
            div().flex().gap(Pixels::from(gap)).children(
                items[2..shown]
                    .iter()
                    .enumerate()
                    .map(|(i, it)| tile(i + 2, it)),
            ),
        );
    }
    col
}

#[allow(clippy::too_many_arguments)]
fn render_sticker_pack_card(
    pack: &oxidezap_core::StickerPackContent,
    chat_jid: String,
    message_id: String,
    cover: Option<RetainedImage>,
    is_from_me: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    use gpui::StyledImage as _;
    let theme = cx.theme();
    let count_label = if pack.sticker_count == 1 {
        "1 sticker".to_string()
    } else {
        format!("{} stickers", pack.sticker_count)
    };
    let name = pack.name.clone();
    let caption = pack.caption.clone();
    let open_pack = pack.clone();
    let open_cover = cover.clone();
    let open_entity = entity;

    let thumb = if let Some(cached) = cover {
        gpui::img(cached.source(false))
            .size(metrics.thumb_md())
            .flex_shrink_0()
            .rounded(metrics.radius_sm())
            .object_fit(gpui::ObjectFit::Cover)
            .into_any_element()
    } else {
        div()
            .size(metrics.thumb_md())
            .flex_shrink_0()
            .rounded(metrics.radius_sm())
            .bg(if is_from_me {
                theme.primary.opacity(0.2)
            } else {
                theme.secondary
            })
            .flex()
            .items_center()
            .justify_center()
            .child(
                gpui_component::Icon::new(crate::ui::ProductIcon::Sticker)
                    .size(metrics.icon() * 1.4)
                    .text_color(theme.primary),
            )
            .into_any_element()
    };

    div()
        .w(metrics.sticker_pack_card_width())
        .max_w_full()
        .flex()
        .flex_col()
        .gap(metrics.space_xs())
        .child(
            div()
                .w_full()
                .p(metrics.space_xs())
                .rounded(metrics.radius_md())
                .bg(theme.background.opacity(0.35))
                .flex()
                .items_center()
                .gap(metrics.space_md())
                .child(thumb)
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .gap(metrics.space_xxs())
                        .child(
                            parts::one_line()
                                .text_size(metrics.text_body())
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .child(name),
                        )
                        .child(
                            parts::one_line()
                                .text_size(metrics.text_meta())
                                .text_color(parts::subtle(cx))
                                .child(count_label),
                        ),
                ),
        )
        .when_some(caption, |el, cap| {
            el.child(
                div()
                    .px(metrics.space_xs())
                    .text_size(metrics.text_body())
                    .child(cap),
            )
        })
        .child(
            div()
                .mt(metrics.space_xs())
                .pt(metrics.space_sm())
                .border_t_1()
                .border_color(parts::border_subtle(cx))
                .flex()
                .justify_center()
                .child(
                    div()
                        .id(SharedString::from(format!("open-pack-{message_id}")))
                        .w_full()
                        .py(metrics.space_xxs())
                        .rounded(metrics.radius_sm())
                        .cursor_pointer()
                        .hover(|s| s.bg(theme.list_hover.opacity(0.35)))
                        .flex()
                        .items_center()
                        .justify_center()
                        .text_size(metrics.text_small())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .on_click(move |_, _, cx| {
                            open_entity.update(cx, |app, cx| {
                                app.open_sticker_pack_info(
                                    chat_jid.clone(),
                                    message_id.clone(),
                                    open_pack.clone(),
                                    open_cover.clone(),
                                    cx,
                                );
                            });
                        })
                        .child("View sticker pack"),
                ),
        )
}

// Keep unused-import warning away when `link_buttons` is gone.
#[allow(dead_code)]
fn _legacy_link_preview_unused_anchor() {}

#[cfg(test)]
mod tests {
    use super::{link_preview_card, sticker_pack_card};
    use oxidezap_core::fixtures;

    /// A revoked copy that still carries its rich cards —
    /// the deletion ack landing before the store refresh —
    /// draws neither card, so the deletion text is what
    /// shows instead of the original URL and pack.
    #[test]
    fn preview_height_respects_small_viewports_for_loaded_and_pending_images() {
        for rem in [10.0, 16.0, 24.0] {
            let metrics = super::Metrics::new(rem, Default::default());
            for max in [0.0, 55.0, 130.0, 300.0] {
                for aspect in [0.525, 0.1, 1.5] {
                    let height = super::preview_height(200.0, max, aspect, metrics);
                    assert!(height <= max && height >= 0.0);
                }
            }
        }
    }

    #[test]
    fn album_fits_small_bubbles_and_scales_with_rem() {
        for rem in [10.0, 16.0, 20.0] {
            let metrics = super::Metrics::new(rem, Default::default());
            for width in [0.0, 1.0, 120.0, 200.0, 500.0] {
                let (w, gap, cell, height) = super::album_dimensions(width, 4, metrics);
                assert!(w <= width && cell * 2.0 + gap <= width && height <= cell);
            }
        }
    }

    #[test]
    fn a_revoked_message_draws_no_rich_cards() {
        let mut message = fixtures::message("m1", fixtures::PEER, "https://example.invalid");
        message.link_preview = Some(oxidezap_core::LinkPreview {
            url: "https://example.invalid".into(),
            title: Some("Title".into()),
            description: None,
            thumbnail: None,
        });
        message.sticker_pack = Some(oxidezap_core::StickerPackContent {
            pack_id: "pack".into(),
            name: "Pack".into(),
            publisher: "Publisher".into(),
            description: None,
            caption: None,
            sticker_count: 1,
        });
        assert!(link_preview_card(&message).is_some());
        assert!(sticker_pack_card(&message).is_some());
        message.revoked = true;
        assert!(link_preview_card(&message).is_none());
        assert!(sticker_pack_card(&message).is_none());
    }
}
