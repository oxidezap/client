//! Full-window auto-playing Status Viewer overlay — always-dark theater modal
//! with high-contrast header/caption/reply scrims, real muted speaker icon
//! (`VolumeOff` locked on non-media), rich-text captions + expandable `"Read more"`,
//! quick reactions / replies routed via `hooks::reply_to_status`, Reshare button,
//! and smooth entrance + slide transitions.

use std::time::Duration;

use chrono::{DateTime, Utc};
use gpui::{
    Animation, AnimationExt as _, App, Context, FontWeight, InteractiveElement as _, IntoElement,
    MouseButton, ObjectFit, ParentElement as _, Pixels, SharedString,
    StatefulInteractiveElement as _, Styled as _, StyledImage as _, Window, anchored, deferred,
    div, img, point, prelude::FluentBuilder as _, relative, svg,
};
use oxidezap_core::{ChatMessage, MediaType};

use super::overlay::{ActiveSlide, StatusOverlay};
use super::{format_relative_age, own_identity};
use crate::components::chat_view::rich_text::{
    render_rich_message_body, render_rich_message_body_sized,
};
use crate::stores::{self, StatusStore, StatusViewerState};
use crate::theme::{ActiveProductTheme as _, ActiveTheme as _};
use crate::widgets::motion::{FAST_MS, ease_out_cubic};
use crate::widgets::{Avatar, IconName, Relevancy, Spinner, Text, TextInput, TextScale};

const CAPTION_COLLAPSE_CHARS: usize = 110;
const QUICK_REACTIONS: [&str; 3] = ["😍", "😂", "😮"];

/// Render the full-window Status Viewer overlay (priority 40).
pub(super) fn render_status_viewer(
    overlay: &mut StatusOverlay,
    viewer: &StatusViewerState,
    slide: ActiveSlide<'_>,
    now: DateTime<Utc>,
    window: &Window,
    cx: &mut Context<StatusOverlay>,
) -> gpui::AnyElement {
    let theme = cx.theme();
    let product = cx.product();
    let metrics = product.metrics;
    let viewport = window.viewport_size();
    let vw = viewport.width;
    let vh = viewport.height;

    let (author_name, author_avatar_key) = if viewer.viewing_mine {
        let (own_jid, _) = own_identity(cx);
        let avatar_key = own_jid
            .as_deref()
            .and_then(|j| stores::chats(cx).read(cx).avatar_key_for_sender(j));
        (crate::tr!(MyStatus).to_string(), avatar_key)
    } else {
        let avatar_key = stores::chats(cx)
            .read(cx)
            .avatar_key_for_sender(&slide.author.jid);
        (slide.author.name.clone(), avatar_key)
    };
    let msg = slide.message.clone();
    let total_slides = slide.author.updates.len();
    let active_idx = slide.index;
    let fraction = (viewer.progress_ms as f32 / viewer.duration_ms.max(1) as f32).clamp(0.0, 1.0);
    let age_label = format_relative_age(msg.timestamp, now);
    let is_audible = StatusStore::is_audible_media(&msg);
    let is_text = msg.media.is_none();
    let is_video = msg
        .media
        .as_ref()
        .is_some_and(|m| m.media_type == MediaType::Video);
    let is_liked = stores::status(cx).read(cx).is_liked(&msg.id);

    // Always-dark theater tokens so every icon/label stays crisp in BOTH Light & Dark modes.
    let status_fg = product.status_fg();
    let text_bg = msg
        .status_background_argb
        .map(|a| product.status_bg_from_argb(a))
        .unwrap_or_else(|| product.status_bg_for_id(&msg.id));
    let viewer_scrim = product.status_viewer_scrim();
    let card_bg = if is_text {
        text_bg
    } else {
        product.status_viewer_card_bg()
    };
    let bar_bg = product.status_viewer_bar_bg();
    let input_bg = product.status_viewer_input_bg();
    let media_ready = overlay.is_active_media_ready(&msg, cx);

    let avatar_photo = crate::hooks::resolve_avatar_image(author_avatar_key.as_deref(), cx);
    let avatar = if avatar_photo.is_some() {
        Avatar::user_placeholder().small().photo(avatar_photo)
    } else {
        Avatar::from_name(&author_name).small()
    };

    let media_src = if !is_text {
        overlay
            .photo()
            .or_else(|| resolve_status_media_source(&msg, cx))
    } else {
        None
    };

    let caption_text = msg.media.as_ref().and_then(|media| {
        media
            .caption
            .as_deref()
            .filter(|c| !c.trim().is_empty())
            .or_else(|| {
                let t = msg.content.trim();
                (!t.is_empty()).then_some(t)
            })
            .map(str::to_string)
    });
    let caption_needs_expand = caption_text.as_deref().is_some_and(|c| {
        c.chars().count() > CAPTION_COLLAPSE_CHARS || c.matches('\n').count() >= 2
    });
    let caption_expanded = viewer.caption_expanded;
    let is_phone = stores::LayoutMode::for_viewport(vw, metrics).is_phone();
    let card_w = stores::LayoutMode::clamp_extent(metrics.status_viewer_card_max_w(), vw, metrics);
    let card_h = stores::LayoutMode::clamp_extent(metrics.status_viewer_card_max_h(), vh, metrics);
    let icon_sm = Pixels::from(f32::from(metrics.icon_small()).round());
    let icon_md = Pixels::from(f32::from(metrics.icon_media()).round());

    let msg_id_like = msg.id.clone();
    let msg_id_fwd = msg.id.clone();
    let author_jid_hide = viewer.author_jid.clone();
    let author_jid_react = viewer.author_jid.clone();
    let msg_for_reshare = msg.clone();
    let msg_for_react = msg.clone();
    let video_frame = if is_video {
        overlay
            .video_player
            .as_ref()
            .and_then(|vp| vp.current_frame())
            .map(crate::video::video_image)
    } else {
        None
    };

    // High-contrast top header overlay (transparent on text statuses so the color fills cleanly).
    let header_overlay = div()
        .w_full()
        .bg(bar_bg.opacity(if is_text { 0.0 } else { 0.78 }))
        .when(!is_text, |el| {
            el.border_b_1().border_color(status_fg.opacity(0.08))
        })
        .pb(metrics.space_xs())
        .flex()
        .flex_col()
        .child(
            div()
                .w_full()
                .px(metrics.space_md())
                .pt(metrics.space_sm())
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .children((0..total_slides).map(|i| {
                    let fill = if i < active_idx {
                        1.0
                    } else if i == active_idx {
                        fraction
                    } else {
                        0.0
                    };
                    div()
                        .flex_1()
                        .h(metrics.status_progress_bar_h())
                        .rounded_full()
                        .overflow_hidden()
                        .bg(status_fg.opacity(0.32))
                        .child(div().h_full().w(relative(fill)).bg(status_fg))
                })),
        )
        .child(
            div()
                .w_full()
                .px(metrics.space_md())
                .pt(metrics.space_sm())
                .pb(metrics.space_xs())
                .flex()
                .items_center()
                .justify_between()
                .gap(metrics.space_sm())
                .child(
                    div()
                        .flex_1()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(avatar)
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .flex_col()
                                .child(
                                    div()
                                        .overflow_hidden()
                                        .text_ellipsis()
                                        .whitespace_nowrap()
                                        .text_size(metrics.text_body())
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(status_fg)
                                        .child(author_name),
                                )
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(metrics.space_xs())
                                        .child(
                                            div()
                                                .text_size(metrics.text_small())
                                                .text_color(status_fg.opacity(0.85))
                                                .child(age_label),
                                        )
                                        .when(msg.is_forwarded, |el| {
                                            el.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(metrics.space_xxs())
                                                    .text_size(metrics.text_small())
                                                    .text_color(status_fg.opacity(0.85))
                                                    .child("·")
                                                    .child(
                                                        svg()
                                                            .path(IconName::Refresh.path())
                                                            .size(metrics.icon_micro())
                                                            .text_color(status_fg.opacity(0.85)),
                                                    )
                                                    .child(crate::tr!(Reshared)),
                                            )
                                        }),
                                ),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(metrics.space_xs())
                        .child(
                            div()
                                .id("sv-play-pause")
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(status_fg.opacity(0.18)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(
                                    cx.listener(|overlay, _, _, cx| overlay.toggle_playback(cx)),
                                )
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(if viewer.paused {
                                            IconName::Play.path()
                                        } else {
                                            IconName::Pause.path()
                                        })
                                        .size(icon_sm)
                                        .text_color(status_fg),
                                ),
                        )
                        // Sound / mute: interactive ONLY for audible media (video/audio);
                        // ALWAYS VolumeOff, dimmed & untouchable for non-media / image / text.
                        .child(
                            div()
                                .id("sv-mute")
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .when(is_audible, |el| {
                                    el.cursor_pointer()
                                        .hover(|s| s.bg(status_fg.opacity(0.18)))
                                        .on_mouse_down(MouseButton::Left, |_, _, cx| {
                                            cx.stop_propagation();
                                        })
                                        .on_click(cx.listener(|overlay, _, _, cx| {
                                            if stores::status(cx)
                                                .read(cx)
                                                .viewer()
                                                .is_some_and(|v| v.muted)
                                            {
                                                overlay.unlock_audio();
                                            }
                                            stores::status(cx).update(cx, |st, cx| {
                                                st.update_viewer(|v| v.muted = !v.muted, cx);
                                            });
                                        }))
                                })
                                .when(!is_audible, |el| el.cursor_default().opacity(0.45))
                                .child(
                                    svg()
                                        .path(if is_audible && !viewer.muted {
                                            IconName::Volume.path()
                                        } else {
                                            IconName::VolumeOff.path()
                                        })
                                        .size(icon_sm)
                                        .text_color(status_fg),
                                ),
                        )
                        .child(
                            div()
                                .id("sv-more")
                                .size(metrics.avatar_inline())
                                .rounded_full()
                                .cursor_pointer()
                                .hover(|s| s.bg(status_fg.opacity(0.18)))
                                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                                .on_click(cx.listener(|_, _, _, cx| {
                                    stores::status(cx).update(cx, |st, cx| {
                                        st.update_viewer(|v| v.menu_open = !v.menu_open, cx);
                                    });
                                }))
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    svg()
                                        .path(IconName::MoreVertical.path())
                                        .size(icon_sm)
                                        .text_color(status_fg),
                                ),
                        ),
                ),
        );

    // Optional `:` dropdown menu (`Forward`, `Report`, `Hide`).
    let more_menu = viewer.menu_open.then(|| {
        let hover_bg = theme.list_hover;
        div()
            .id("sv-menu-popover")
            .absolute()
            .top(metrics.space_xxl() + metrics.space_xl())
            .right(metrics.space_md())
            .w(stores::LayoutMode::clamp_extent(
                metrics.status_menu_width(),
                vw,
                metrics,
            ))
            .p(metrics.space_xs())
            .rounded(theme.radius_lg)
            .bg(theme.elevated)
            .border_1()
            .border_color(theme.border)
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap(metrics.space_xxs())
            .child(
                div()
                    .id("sv-menu-forward")
                    .px(metrics.space_md())
                    .py(metrics.space_sm())
                    .rounded(theme.radius_md)
                    .cursor_pointer()
                    .hover(move |s| s.bg(hover_bg))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        let own = own_identity(cx).0;
                        if let Some(target) = own
                            && let Some(client) = stores::session(cx).read(cx).client_arc()
                        {
                            drop(client.forward_messages(
                                oxidezap_core::STATUS_BROADCAST_JID.to_string(),
                                vec![msg_id_fwd.clone()],
                                target,
                            ));
                        }
                        stores::status(cx).update(cx, |st, cx| {
                            st.update_viewer(|v| v.menu_open = false, cx);
                        });
                    }))
                    .flex()
                    .items_center()
                    .gap(metrics.space_sm())
                    .child(
                        svg()
                            .path(IconName::Forward.path())
                            .size(icon_sm)
                            .text_color(theme.foreground),
                    )
                    .child(
                        Text::new(crate::tr!(Forward))
                            .scale(TextScale::Body)
                            .relevancy(Relevancy::Primary),
                    ),
            )
            .when(!viewer.viewing_mine, |el| {
                el.child(
                    div()
                        .id("sv-menu-report")
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(|_, _, _, cx| {
                            stores::status(cx).update(cx, |st, cx| {
                                st.update_viewer(|v| v.menu_open = false, cx);
                            });
                        }))
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            svg()
                                .path(IconName::Info.path())
                                .size(icon_sm)
                                .text_color(theme.foreground),
                        )
                        .child(
                            Text::new(crate::tr!(Report))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Primary),
                        ),
                )
                .child(
                    div()
                        .id("sv-menu-hide")
                        .px(metrics.space_md())
                        .py(metrics.space_sm())
                        .rounded(theme.radius_md)
                        .cursor_pointer()
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            stores::status(cx).update(cx, |st, cx| {
                                st.hide_author(&author_jid_hide, cx);
                            });
                            this.stop_viewer(cx);
                        }))
                        .flex()
                        .items_center()
                        .gap(metrics.space_sm())
                        .child(
                            svg()
                                .path(IconName::BellOff.path())
                                .size(icon_sm)
                                .text_color(theme.danger),
                        )
                        .child(
                            Text::new(crate::tr!(Hide))
                                .scale(TextScale::Body)
                                .relevancy(Relevancy::Danger),
                        ),
                )
            })
    });

    // Main content canvas with smooth slide transition on every status change.
    let raw_stage = if is_text {
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .px(metrics.space_xxl())
            .flex()
            .items_center()
            .justify_center()
            .child(div().w_full().max_w(metrics.reading_width()).child(
                render_rich_message_body_sized(
                    &msg.content,
                    false,
                    status_fg,
                    metrics.status_text_display(),
                    true,
                    cx,
                ),
            ))
            .into_any_element()
    } else if !media_ready && overlay.load_failed() {
        let slide = viewer.slide_seq;
        let target = cx.entity();
        div()
            .flex_1()
            .flex()
            .flex_col()
            .gap(metrics.space_md())
            .items_center()
            .justify_center()
            .child(Text::new(if is_video {
                crate::tr!(CouldNotDownloadThatVideo)
            } else if is_audible {
                crate::tr!(CouldNotDownloadThatAudio)
            } else {
                crate::tr!(CouldNotDownloadThatImage)
            }))
            .child(
                crate::widgets::Button::new("status-retry", crate::tr!(TryAgain))
                    .primary()
                    .on_click(move |_, cx| {
                        cx.stop_propagation();
                        if stores::status(cx)
                            .read(cx)
                            .viewer()
                            .is_some_and(|v| v.slide_seq == slide)
                        {
                            target.update(cx, |overlay, cx| {
                                if is_audible {
                                    overlay.unlock_audio();
                                }
                                overlay.release_media(cx);
                                cx.notify();
                            });
                        }
                    }),
            )
            .into_any_element()
    } else if !media_ready {
        let thumb_bg = media_src.clone();
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .relative()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .when_some(thumb_bg, |el, src| {
                el.child(
                    img(src)
                        .size_full()
                        .object_fit(ObjectFit::Contain)
                        .opacity(0.55),
                )
            })
            .child(
                div()
                    .absolute()
                    .inset_0()
                    .bg(viewer_scrim.opacity(0.22))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        div()
                            .size(metrics.media_control())
                            .rounded_full()
                            .bg(input_bg.opacity(0.86))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Spinner::new(SharedString::from(format!("sv-spinner-{}", msg.id)))
                                    .size(icon_md)
                                    .color(status_fg),
                            ),
                    ),
            )
            .into_any_element()
    } else if let Some(frame) = video_frame {
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(img(frame).size_full().object_fit(ObjectFit::Contain))
            .into_any_element()
    } else if let Some(src) = media_src {
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .overflow_hidden()
            .child(img(src).size_full().object_fit(ObjectFit::Contain))
            .into_any_element()
    } else {
        div()
            .flex_1()
            .min_h(Pixels::ZERO)
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .child(
                svg()
                    .path(if is_video {
                        IconName::Video.path()
                    } else {
                        IconName::Image.path()
                    })
                    .size(metrics.avatar_call())
                    .text_color(status_fg.opacity(0.45)),
            )
            .into_any_element()
    };

    let slide_sign = if viewer.slide_forward { 1.0 } else { -1.0 };
    let slide_dist = f32::from(metrics.space_xl());
    let stage = div()
        .flex_1()
        .min_h(Pixels::ZERO)
        .w_full()
        .flex()
        .flex_col()
        .child(raw_stage)
        .with_animation(
            SharedString::from(format!("sv-slide-{}", viewer.slide_seq)),
            Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
            move |el, delta| {
                let offset = (1.0 - delta) * slide_dist * slide_sign;
                el.opacity(0.35 + 0.65 * delta).ml(Pixels::from(offset))
            },
        );

    // Expandable rich-text caption with `"Read more"` (pauses auto-play when expanded).
    let caption_overlay = caption_text.map(|cap| {
        if caption_expanded {
            div()
                .id("sv-caption-expanded")
                .w_full()
                .max_h(Pixels::from(f32::from(card_h) * 0.56))
                .bg(bar_bg.opacity(0.92))
                .border_t_2()
                .border_color(theme.primary)
                .px(metrics.space_lg())
                .py(metrics.space_md())
                .overflow_y_scroll()
                .track_scroll(&overlay.viewer_caption_scroll)
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .child(render_rich_message_body(&cap, false, status_fg, cx))
                .into_any_element()
        } else {
            let preview = if caption_needs_expand {
                let cut: String = cap.chars().take(CAPTION_COLLAPSE_CHARS).collect();
                format!("{cut}...")
            } else {
                cap
            };
            div()
                .w_full()
                .bg(bar_bg.opacity(0.78))
                .px(metrics.space_lg())
                .py(metrics.space_sm())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .flex()
                .flex_col()
                .items_center()
                .gap(metrics.space_xxs())
                .child(render_rich_message_body(&preview, false, status_fg, cx))
                .when(caption_needs_expand, |el| {
                    el.child(
                        div()
                            .id("sv-read-more")
                            .cursor_pointer()
                            .text_size(metrics.text_small())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.primary)
                            .hover(|s| s.opacity(0.85))
                            .on_click(cx.listener(|_, _, _, cx| {
                                stores::status(cx).update(cx, |st, cx| {
                                    st.update_viewer(|v| v.caption_expanded = true, cx);
                                });
                            }))
                            .child(crate::tr!(ReadMore)),
                    )
                })
                .into_any_element()
        }
    });

    // Sleek dark bottom bar: own status shows clickable eye + view count (+ expandable sheet);
    // others show emoji, dark reply pill, quick reactions, reshare, heart.
    let viewers_list = if viewer.viewing_mine {
        stores::status(cx).read(cx).viewers_for(&msg.id).to_vec()
    } else {
        Vec::new()
    };
    let effective_views = viewers_list
        .len()
        .max(msg.views_count.unwrap_or(0) as usize);
    let viewers_sheet_open = viewer.viewing_mine && viewer.viewers_sheet_open;
    let msg_id_viewers = msg.id.clone();

    let viewers_sheet = viewers_sheet_open.then(|| {
        let rows: Vec<gpui::AnyElement> = viewers_list
            .iter()
            .map(|r| {
                let (display_name, avatar_key) = {
                    let (own_jid, own_lid) = own_identity(cx);
                    let chats = stores::chats(cx).read(cx);
                    let (name, _phone) = chats.sender_display_name(
                        &r.user_jid,
                        None,
                        false,
                        own_jid.as_deref(),
                        own_lid.as_deref(),
                    );
                    let key = chats.avatar_key_for_sender(&r.user_jid);
                    (name, key)
                };
                let photo = crate::hooks::resolve_avatar_image(avatar_key.as_deref(), cx);
                let av = if photo.is_some() {
                    Avatar::user_placeholder().small().photo(photo)
                } else {
                    Avatar::from_name(&display_name).small()
                };
                let ts_label = (r.timestamp_ms > 0)
                    .then(|| DateTime::<Utc>::from_timestamp_millis(r.timestamp_ms))
                    .flatten()
                    .map(|t| format_relative_age(t, now))
                    .unwrap_or_default();
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_sm())
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .child(av)
                    .child(
                        div()
                            .flex_1()
                            .min_w(Pixels::ZERO)
                            .overflow_hidden()
                            .text_ellipsis()
                            .whitespace_nowrap()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(status_fg)
                            .child(display_name),
                    )
                    .child(
                        div()
                            .text_size(metrics.text_small())
                            .text_color(status_fg.opacity(0.68))
                            .child(ts_label),
                    )
                    .into_any_element()
            })
            .collect();

        div()
            .id("sv-viewers-sheet")
            .w_full()
            .max_h(Pixels::from(f32::from(card_h) * 0.48))
            .bg(bar_bg.opacity(0.96))
            .border_t_1()
            .border_color(status_fg.opacity(0.14))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .child(
                div()
                    .w_full()
                    .px(metrics.space_lg())
                    .py(metrics.space_md())
                    .border_b_1()
                    .border_color(status_fg.opacity(0.10))
                    .flex()
                    .items_center()
                    .justify_between()
                    .child(
                        div()
                            .text_size(metrics.text_body())
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(status_fg)
                            .child(crate::tr!(viewed_by_count, effective_views)),
                    )
                    .child(
                        div()
                            .id("sv-viewers-close")
                            .size(metrics.avatar_inline())
                            .rounded_full()
                            .cursor_pointer()
                            .hover(|s| s.bg(status_fg.opacity(0.14)))
                            .on_click(cx.listener(|_, _, _, cx| {
                                stores::status(cx).update(cx, |st, cx| {
                                    st.update_viewer(|v| v.viewers_sheet_open = false, cx);
                                });
                            }))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::X.path())
                                    .size(icon_sm)
                                    .text_color(status_fg),
                            ),
                    ),
            )
            .child(if rows.is_empty() {
                div()
                    .w_full()
                    .py(metrics.space_xl())
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(metrics.text_secondary())
                    .text_color(status_fg.opacity(0.65))
                    .child(crate::tr!(NoViewsYet))
                    .into_any_element()
            } else {
                div()
                    .id("sv-viewers-scroll")
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .children(rows)
                    .into_any_element()
            })
    });

    let bottom_bar = if viewer.viewing_mine {
        div()
            .id("sv-views-btn")
            .w_full()
            .bg(bar_bg.opacity(0.78))
            .py(metrics.space_md())
            .cursor_pointer()
            .hover(|s| s.bg(bar_bg.opacity(0.92)))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |_, _, _, cx| {
                let opening = !stores::status(cx)
                    .read(cx)
                    .viewer()
                    .is_some_and(|v| v.viewers_sheet_open);
                if opening {
                    crate::hooks::load_status_viewers(msg_id_viewers.clone(), cx);
                }
                stores::status(cx).update(cx, |st, cx| {
                    st.update_viewer(|v| v.viewers_sheet_open = opening, cx);
                });
            }))
            .flex()
            .items_center()
            .justify_center()
            .gap(metrics.space_xs())
            .child(
                svg()
                    .path(IconName::Users.path())
                    .size(icon_sm)
                    .text_color(status_fg),
            )
            .child(
                div()
                    .text_size(metrics.text_body())
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(status_fg)
                    .child(format!("{effective_views}")),
            )
            .into_any_element()
    } else {
        let reshare_id = msg_for_reshare.id.clone();
        div()
            .w_full()
            .px(metrics.space_md())
            .py(metrics.space_sm())
            .bg(bar_bg.opacity(0.88))
            .border_t_1()
            .border_color(status_fg.opacity(0.08))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                div()
                    .flex_1()
                    .min_w(Pixels::ZERO)
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .px(metrics.space_md())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(input_bg)
                    .border_1()
                    .border_color(status_fg.opacity(0.14))
                    .child(
                        svg()
                            .path(IconName::Smile.path())
                            .size(icon_sm)
                            .flex_shrink_0()
                            .text_color(status_fg.opacity(0.75)),
                    )
                    .child(
                        div().flex_1().min_w(Pixels::ZERO).child(
                            TextInput::new("sv-reply-input", overlay.viewer_reply_input.clone())
                                .borderless()
                                .ink(status_fg),
                        ),
                    )
                    .children(QUICK_REACTIONS.into_iter().map(|emoji| {
                        let target = author_jid_react.clone();
                        let status_msg = msg_for_react.clone();
                        div()
                            .id(SharedString::from(format!("sv-react-{emoji}")))
                            .cursor_pointer()
                            .px(metrics.space_xxs())
                            .hover(|s| s.opacity(0.8))
                            .on_click(move |_, _, cx| {
                                crate::hooks::reply_to_status(
                                    target.clone(),
                                    &status_msg,
                                    emoji.to_string(),
                                    cx,
                                );
                                stores::status(cx).update(cx, |st, cx| {
                                    st.update_viewer(
                                        |v| v.reply_toast = Some(crate::tr!(ReplySent).to_string()),
                                        cx,
                                    );
                                });
                            })
                            .text_size(metrics.text_strong())
                            .child(emoji)
                    })),
            )
            .child(
                div()
                    .id("sv-reshare")
                    .size(metrics.avatar_inline())
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(status_fg.opacity(0.16)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        crate::hooks::reshare_status(reshare_id.clone(), cx);
                        stores::status(cx).update(cx, |st, cx| {
                            st.update_viewer(
                                |v| v.reply_toast = Some(crate::tr!(StatusReshared).to_string()),
                                cx,
                            );
                        });
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Refresh.path())
                            .size(icon_sm)
                            .text_color(status_fg),
                    ),
            )
            .child(
                div()
                    .id("sv-heart")
                    .size(metrics.avatar_inline())
                    .rounded_full()
                    .cursor_pointer()
                    .hover(|s| s.bg(status_fg.opacity(0.16)))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        stores::status(cx).update(cx, |st, cx| st.toggle_like(&msg_id_like, cx));
                    }))
                    .flex()
                    .items_center()
                    .justify_center()
                    .child(
                        svg()
                            .path(IconName::Heart.path())
                            .size(icon_md)
                            .text_color(if is_liked { theme.danger } else { status_fg }),
                    ),
            )
            .into_any_element()
    };

    let toast_pill = viewer.reply_toast.as_ref().map(|toast| {
        div()
            .w_full()
            .py(metrics.space_xs())
            .flex()
            .justify_center()
            .child(
                div()
                    .px(metrics.space_md())
                    .py(metrics.space_xxs())
                    .rounded_full()
                    .bg(input_bg)
                    .border_1()
                    .border_color(status_fg.opacity(0.16))
                    .text_size(metrics.text_small())
                    .text_color(status_fg)
                    .child(toast.clone()),
            )
    });

    let open_seq = viewer.open_seq;
    let card_lift = f32::from(metrics.space_lg());
    let animated_card = div()
        .id("status-viewer-card")
        .relative()
        .w(card_w)
        .h(card_h)
        .rounded(theme.radius_lg)
        .overflow_hidden()
        .bg(card_bg)
        .border_1()
        .border_color(status_fg.opacity(0.10))
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|_, _, _, cx| {
                cx.stop_propagation();
                stores::status(cx).update(cx, |st, cx| {
                    st.update_viewer(
                        |v| {
                            v.menu_open = false;
                            v.caption_expanded = false;
                        },
                        cx,
                    );
                });
            }),
        )
        .flex()
        .flex_col()
        .child(header_overlay)
        .child(stage)
        .when_some(toast_pill, |el, t| el.child(t))
        .when_some(caption_overlay, |el, cap| el.child(cap))
        .when_some(viewers_sheet, |el, sheet| el.child(sheet))
        .child(bottom_bar)
        .when_some(more_menu, |el, m| el.child(m))
        .with_animation(
            SharedString::from(format!("sv-card-open-{open_seq}")),
            Animation::new(Duration::from_millis(FAST_MS)).with_easing(ease_out_cubic),
            move |el, delta| {
                el.opacity(delta)
                    .mt(Pixels::from((1.0 - delta) * card_lift))
            },
        );

    let close_btn = div()
        .id("sv-close")
        .size(metrics.media_control())
        .rounded_full()
        .bg(input_bg.opacity(0.88))
        .border_1()
        .border_color(status_fg.opacity(0.18))
        .cursor_pointer()
        .hover(|s| s.bg(input_bg))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| {
            this.stop_viewer(cx);
        }))
        .flex()
        .items_center()
        .justify_center()
        .child(
            svg()
                .path(IconName::X.path())
                .size(icon_md)
                .text_color(status_fg),
        );

    deferred(
        anchored()
            .position(point(Pixels::ZERO, Pixels::ZERO))
            .child(
                div()
                    .id("status-viewer-backdrop")
                    .w(vw)
                    .h(vh)
                    .bg(viewer_scrim.opacity(0.92))
                    .occlude()
                    .on_mouse_down(
                        MouseButton::Left,
                        cx.listener(|this, _, _, cx| {
                            let expanded = stores::status(cx)
                                .read(cx)
                                .viewer()
                                .is_some_and(|v| v.caption_expanded);
                            if expanded {
                                stores::status(cx).update(cx, |st, cx| {
                                    st.update_viewer(|v| v.caption_expanded = false, cx);
                                });
                            } else {
                                this.stop_viewer(cx);
                            }
                        }),
                    )
                    .flex()
                    .items_center()
                    .justify_center()
                    .relative()
                    .child(
                        div()
                            .absolute()
                            .top(metrics.space_lg())
                            .right(metrics.space_lg())
                            .child(close_btn),
                    )
                    .child(animated_card)
                    .child(
                        div()
                            .id("sv-prev")
                            .when(!is_phone, |el| el.mr(metrics.space_xl()))
                            .when(is_phone, |el| {
                                el.absolute().left(metrics.space_sm()).top(Pixels::from(
                                    (f32::from(vh) - f32::from(metrics.media_control())) / 2.0,
                                ))
                            })
                            .size(metrics.media_control())
                            .rounded_full()
                            .bg(input_bg.opacity(0.88))
                            .border_1()
                            .border_color(status_fg.opacity(0.18))
                            .cursor_pointer()
                            .hover(|s| s.bg(input_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| this.step_viewer(false, cx)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::ChevronLeft.path())
                                    .size(icon_md)
                                    .text_color(status_fg),
                            ),
                    )
                    .child(
                        div()
                            .id("sv-next")
                            .when(!is_phone, |el| el.ml(metrics.space_xl()))
                            .when(is_phone, |el| {
                                el.absolute().right(metrics.space_sm()).top(Pixels::from(
                                    (f32::from(vh) - f32::from(metrics.media_control())) / 2.0,
                                ))
                            })
                            .size(metrics.media_control())
                            .rounded_full()
                            .bg(input_bg.opacity(0.88))
                            .border_1()
                            .border_color(status_fg.opacity(0.18))
                            .cursor_pointer()
                            .hover(|s| s.bg(input_bg))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(|this, _, _, cx| this.step_viewer(true, cx)))
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                svg()
                                    .path(IconName::ChevronRight.path())
                                    .size(icon_md)
                                    .text_color(status_fg),
                            ),
                    ),
            ),
    )
    .with_priority(40)
    .into_any_element()
}

fn resolve_status_media_source(msg: &ChatMessage, cx: &App) -> Option<gpui::ImageSource> {
    if let Some(poster) = stores::timeline(cx).read(cx).video_poster_for(&msg.id) {
        return Some(poster);
    }
    let media = msg.media.as_ref()?;
    if media.data_is_preview
        && let Some(image) = crate::utils::decode_photo_buffer(&media.data)
    {
        return Some(image);
    }
    let key = media.preview_cache_key.as_deref()?;
    stores::session(cx)
        .read(cx)
        .client_arc()
        .and_then(|c| c.media_cache().image_source(key))
}
