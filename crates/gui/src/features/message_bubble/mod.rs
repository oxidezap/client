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
use gpui_component::menu::ContextMenuExt as _;
use gpui_component::{h_flex, v_flex};
use oxidezap_core::ChatMessage;

use crate::retained_image::RetainedImage;
use crate::state::{
    BubbleIds, CopyMessage, DeleteSentMessage, EditMessage, ForwardMessage, OpenMessageLink,
    ReactToMessage, ReplyToMessage, RetryMessage, SelectMessage, WhatsAppApp, can_delete_sent,
    can_edit_text,
};
use crate::theme::{ActiveProductTheme as _, Metrics};
use crate::ui::{ActionButton, BubbleText, ResponsiveLayout, RichTextNode, StatusTicks, parts};
use crate::utils::format_time_local;
use crate::video::VideoPlayerState;

pub use media::decode_sticker;
#[allow(unused_imports)]
pub(crate) use media::sticker_payload_is_valid;
pub use system::render_encryption_notice;

use media::{MediaProps, render_media_content};
use poll::render_poll;
use quote::render_quote;
use reactions::{render_hover_actions, render_reaction_picker, render_reactions};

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
    pub is_preparing: bool,
    pub selecting: Option<bool>,
}

/// How far into a voice note the player is.
#[derive(Debug, Clone, Copy)]
pub struct AudioProgress {
    pub fraction: f32,
    pub elapsed_secs: f32,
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
    let sender_hue = cx.product().speaker(&message.sender);

    let product = cx.product();
    let (bubble_bg, bubble_fg) = if is_from_me {
        (product.message_sent(), product.on_message_sent())
    } else {
        (product.message_received(), product.on_message_received())
    };

    let retry_entity = entity.clone();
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
    let menu_links = content.link_targets().clone();
    let link_buttons = menu_links.clone();

    div()
        .id(ids.row.clone())
        .w_full()
        .min_w(Pixels::ZERO)
        .flex()
        .group(ids.group.clone())
        .map(|el| {
            if is_from_me {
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
        .items_end()
        .gap(metrics.space_md())
        .when_some(props.selecting, |el, ticked| {
            let toggle = entity.clone();
            let toggle_id = message_id.clone();
            let toggle_box = toggle.clone();
            let toggle_box_id = toggle_id.clone();
            use gpui_component::switch::Switch;
            el.cursor_pointer()
                .on_click(move |_, _, cx| {
                    toggle.update(cx, |app, cx| app.toggle_selected(&toggle_id, cx));
                })
                .child(
                    Switch::new(ids.select.clone())
                        .accessibility_label(crate::tr!(SelectMessages))
                        .checked(ticked)
                        .on_click(move |_: &bool, _, cx| {
                            cx.stop_propagation();
                            toggle_box
                                .update(cx, |app, cx| app.toggle_selected(&toggle_box_id, cx));
                        }),
                )
        })
        .when(is_from_me, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .invisible()
                    .group_hover(ids.group.clone(), |s| s.visible())
                    .child(render_hover_actions(
                        &ids,
                        message_id.clone(),
                        message.content.clone(),
                        WhatsAppApp::can_forward(&message),
                        entity.clone(),
                        metrics,
                        cx,
                    )),
            )
        })
        .child(
            v_flex()
                .min_w(Pixels::ZERO)
                .when(is_from_me, |el| el.items_end())
                .when(!is_from_me, |el| el.items_start())
                .child(
                    div()
                        .id(bubble_id)
                        .max_w(layout.max_bubble_width())
                        .overflow_hidden()
                        .px(metrics.bubble_padding_x())
                        .py(metrics.bubble_padding_y())
                        .rounded(metrics.radius_lg())
                        .map(|el| {
                            if is_from_me {
                                el.rounded_br(metrics.radius_bubble_tail())
                            } else {
                                el.rounded_bl(metrics.radius_bubble_tail())
                            }
                        })
                        .bg(bubble_bg)
                        .text_color(bubble_fg)
                        .when(!failed && !is_from_me, |el| {
                            el.border_1().border_color(parts::border_subtle(cx))
                        })
                        .when(failed, |el| el.border_1().border_color(cx.theme().danger))
                        .child(
                            v_flex()
                                .gap(metrics.space_md())
                                .children(sender_name.map(|name| {
                                    div()
                                        .text_size(metrics.text_small())
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(sender_hue)
                                        .child(name)
                                }))
                                .children(message.quoted.as_ref().map(|quoted| {
                                    render_quote(
                                        quoted,
                                        props.quoted_sender_is_self,
                                        is_from_me,
                                        entity.clone(),
                                        metrics,
                                        cx,
                                    )
                                }))
                                .children(message.business.as_ref().map(|_| {
                                    business::render_header(
                                        content.business(),
                                        props.selection_order,
                                        is_from_me,
                                        metrics,
                                        cx,
                                    )
                                }))
                                .children(message.poll.as_ref().map(|poll| {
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
                                }))
                                .when_some(message.media.clone(), |el, media_content| {
                                    render_media_content(
                                        el,
                                        media_content,
                                        message_id.clone(),
                                        is_from_me,
                                        is_playing,
                                        entity.clone(),
                                        MediaProps {
                                            chat_jid: props.chat_jid.clone(),
                                            video_player_state: props.video_player_state,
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
                                            saved_document_path: props.saved_document_path.clone(),
                                            max_media_size: layout.max_media_size(),
                                            sticker_size: layout.sticker_size(),
                                        },
                                        cx,
                                    )
                                })
                                .child(
                                    div()
                                        .flex()
                                        .flex_wrap()
                                        .items_end()
                                        .gap(metrics.space_md())
                                        .when(message.poll.is_none() && !content.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .flex_1()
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
                                                    ),
                                            )
                                        })
                                        .child(render_meta(
                                            time,
                                            status,
                                            is_from_me,
                                            edited,
                                            ids.edited.clone(),
                                            metrics,
                                            cx,
                                        )),
                                )
                                .children(message.business.as_ref().map(|business| {
                                    business::render_footer(
                                        business,
                                        content.business(),
                                        props.selection_order,
                                        is_from_me,
                                        metrics,
                                        cx,
                                    )
                                })),
                        ),
                )
                .when(!link_buttons.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .min_w(Pixels::ZERO)
                            .max_w(layout.max_bubble_width())
                            .gap(metrics.space_xxs())
                            .mt(metrics.space_xs())
                            .children(link_buttons.iter().enumerate().map(|(ix, target)| {
                                let url = target.clone();
                                ActionButton::new(SharedString::from(format!(
                                    "open-link-{message_id}-{ix}"
                                )))
                                .ghost()
                                .small(true)
                                .label(crate::tr!(open_target, target))
                                .tooltip(crate::tr!(open_target, target))
                                .on_click(move |_, _, cx| {
                                    cx.open_url(&url);
                                })
                            })),
                    )
                })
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
                .when(props.reaction_picker_open, |el| {
                    el.child(render_reaction_picker(
                        &message_id,
                        entity.clone(),
                        metrics,
                        cx,
                    ))
                })
                .when(has_reactions, |el| {
                    el.child(render_reactions(
                        message.reactions.clone(),
                        is_from_me,
                        metrics,
                        cx,
                    ))
                }),
        )
        .when(!is_from_me, |el| {
            el.child(
                div()
                    .flex_shrink_0()
                    .invisible()
                    .group_hover(ids.group.clone(), |s| s.visible())
                    .child(render_hover_actions(
                        &ids,
                        message_id.clone(),
                        message.content.clone(),
                        WhatsAppApp::can_forward(&message),
                        entity,
                        metrics,
                        cx,
                    )),
            )
        })
        .context_menu(move |menu, _window, _cx| {
            let mut menu = menu;
            if can_edit_text(&menu_message, wacore::time::now_millis()) {
                menu = menu.menu(
                    crate::tr!(Edit),
                    Box::new(EditMessage {
                        id: menu_id.clone().into(),
                    }),
                );
            }
            for emoji in WhatsAppApp::QUICK_REACTIONS {
                let react_id = menu_id.clone();
                menu = menu.menu(
                    crate::tr!(react_emoji, emoji),
                    Box::new(ReactToMessage {
                        id: react_id.into(),
                        emoji: SharedString::from(emoji),
                    }),
                );
            }
            let menu = menu.menu(
                crate::tr!(Reply),
                Box::new(ReplyToMessage {
                    id: menu_id.clone().into(),
                }),
            );
            let menu = if WhatsAppApp::can_forward(&menu_message) {
                menu.menu(
                    crate::tr!(Forward),
                    Box::new(ForwardMessage {
                        id: menu_id.clone().into(),
                    }),
                )
                .menu(
                    crate::tr!(SelectMessages),
                    Box::new(SelectMessage {
                        id: menu_id.clone().into(),
                    }),
                )
            } else {
                menu
            };
            let menu = if menu_text.is_empty() {
                menu
            } else {
                menu.menu(
                    crate::tr!(CopyText),
                    Box::new(CopyMessage {
                        text: menu_text.clone().into(),
                    }),
                )
            };
            let mut menu = menu;
            for target in menu_links.iter() {
                menu = menu.menu(
                    crate::tr!(open_target, target),
                    Box::new(OpenMessageLink {
                        url: target.clone(),
                    }),
                );
            }
            if menu_delete_for_everyone {
                menu = menu.separator().menu(
                    crate::tr!(DeleteForEveryone),
                    Box::new(DeleteSentMessage {
                        jid: menu_jid.clone(),
                        id: menu_id.clone().into(),
                        for_everyone: true,
                    }),
                );
            }
            if menu_delete_for_me {
                menu = menu.menu(
                    crate::tr!(DeleteForMe),
                    Box::new(DeleteSentMessage {
                        jid: menu_jid.clone(),
                        id: menu_id.clone().into(),
                        for_everyone: false,
                    }),
                );
            }
            if menu_failed {
                menu.separator().menu(
                    crate::tr!(SendAgain),
                    Box::new(RetryMessage {
                        id: menu_id.clone().into(),
                    }),
                )
            } else {
                menu
            }
        })
        .into_any_element()
}

fn render_meta(
    time: SharedString,
    status: Option<oxidezap_core::MessageStatus>,
    is_from_me: bool,
    edited: bool,
    edited_id: SharedString,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let product = cx.product();
    let colour = if is_from_me {
        product.message_sent_meta()
    } else {
        product.message_received_meta()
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
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(colour)
                .child(crate::tr!(Edited))
        }))
        .child(
            div()
                .font_family(cx.theme().mono_font_family.clone())
                .text_size(metrics.text_micro())
                .text_color(colour)
                .child(time),
        )
        .children(
            status
                .map(|status| StatusTicks::new(status, metrics.icon_small()).on_accent(is_from_me)),
        )
}
