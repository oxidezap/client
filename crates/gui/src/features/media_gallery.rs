//! WhatsApp Desktop–style Media Hub modal (`Media | Docs | Links`).
//!
//! Opens from the left nav rail's Media button as a centered, scroll-isolated
//! modal with live search, `Sent by` / `Sort by` filters, date-grouped sections,
//! real media thumbnails, document download actions, link preview rows, and
//! multi-select actions.

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Datelike as _, Local, Utc};
use gpui::prelude::FluentBuilder as _;
use gpui::{
    AnyElement, App, Entity, FontWeight, Image, InteractiveElement as _, IntoElement, MouseButton,
    ObjectFit, ParentElement as _, Pixels, SharedString, StatefulInteractiveElement as _,
    Styled as _, StyledImage as _, div, img, px,
};
use gpui_component::ActiveTheme as _;
use gpui_component::Disableable as _;
use gpui_component::input::Input;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::{Icon, IconName};
use oxidezap_core::{Chat, ChatMessage, DownloadableMedia, MediaType};

use crate::retained_image::RetainedImage;
use crate::state::{MediaHubTab, MediaSentBy, MediaSortBy, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{AvatarNode, ProductIcon, ResponsiveLayout, TransitionKind, animate_layer, parts};
use crate::utils::{format_list_time, format_size, mime_to_image_format};

const MAX_MEDIA_ITEMS: usize = 200;
const MAX_DOC_ITEMS: usize = 150;
const MAX_LINK_ITEMS: usize = 150;

pub fn render_media_hub_modal(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let viewport = layout.viewport();
    let tab = app.media_hub_tab();
    let sent_by = app.media_hub_sent_by();
    let sort_by = app.media_hub_sort_by();
    let search_open = app.is_media_hub_search_open();
    let search_input = app.media_hub_search_input().cloned();
    let query = search_input
        .as_ref()
        .map(|s| s.read(cx).value().trim().to_lowercase())
        .unwrap_or_default();
    let filter_open = app.is_media_hub_filter_open();
    let selecting = app.is_media_hub_selecting();
    let selected = app.media_hub_selected().clone();
    let selected_count = selected.len();
    let scroll = app.media_hub_scroll().clone();

    let modal_w_f32 = (f32::from(viewport.width) * 0.86).clamp(620.0, 960.0);
    let modal_h_f32 = (f32::from(viewport.height) * 0.84).clamp(460.0, 740.0);
    let modal_w = Pixels::from(modal_w_f32);
    let modal_h = Pixels::from(modal_h_f32);
    let header_h = metrics.header_height() * 1.12;

    let subtitle = match tab {
        MediaHubTab::Media => "Media from all chats",
        MediaHubTab::Docs => "Docs from all chats",
        MediaHubTab::Links => "Links from all chats",
    };

    let body: AnyElement = match tab {
        MediaHubTab::Media => render_media_tab(
            app,
            entity.clone(),
            modal_w_f32,
            sent_by,
            sort_by,
            &query,
            selecting,
            &selected,
            metrics,
            cx,
        )
        .into_any_element(),
        MediaHubTab::Docs => render_docs_tab(
            app,
            entity.clone(),
            sent_by,
            sort_by,
            &query,
            selecting,
            &selected,
            metrics,
            cx,
        )
        .into_any_element(),
        MediaHubTab::Links => render_links_tab(
            app,
            entity.clone(),
            sent_by,
            sort_by,
            &query,
            selecting,
            &selected,
            metrics,
            cx,
        )
        .into_any_element(),
    };

    let center_header: AnyElement = if search_open {
        let clear_entity = entity.clone();
        div()
            .flex_1()
            .max_w(px(360.0))
            .mx(metrics.space_lg())
            .h(metrics.search_field_height())
            .px(metrics.space_md())
            .rounded_full()
            .bg(theme.background)
            .border_2()
            .border_color(theme.primary)
            .flex()
            .items_center()
            .gap(metrics.space_sm())
            .child(
                Icon::new(IconName::Search)
                    .size(metrics.icon_small())
                    .flex_shrink_0()
                    .text_color(theme.foreground),
            )
            .child(
                div().flex_1().min_w(Pixels::ZERO).children(
                    search_input
                        .as_ref()
                        .map(|input| Input::new(input).appearance(false)),
                ),
            )
            .child(
                div()
                    .id("media-hub-search-clear")
                    .cursor_pointer()
                    .p(px(2.0))
                    .rounded_full()
                    .hover(|s| s.bg(theme.list_hover))
                    .on_click(move |_, window, cx| {
                        clear_entity.update(cx, |app, cx| app.clear_media_hub_search(window, cx));
                    })
                    .child(
                        Icon::new(IconName::Close)
                            .size(metrics.icon_small())
                            .text_color(parts::subtle(cx)),
                    ),
            )
            .into_any_element()
    } else {
        div()
            .flex()
            .items_center()
            .h_full()
            .gap(metrics.space_lg())
            .child(render_tab_btn(
                "Media",
                MediaHubTab::Media,
                tab,
                entity.clone(),
                metrics,
                cx,
            ))
            .child(render_tab_btn(
                "Docs",
                MediaHubTab::Docs,
                tab,
                entity.clone(),
                metrics,
                cx,
            ))
            .child(render_tab_btn(
                "Links",
                MediaHubTab::Links,
                tab,
                entity.clone(),
                metrics,
                cx,
            ))
            .into_any_element()
    };

    let search_btn_entity = entity.clone();
    let filter_btn_entity = entity.clone();
    let select_btn_entity = entity.clone();
    let close_btn_entity = entity.clone();
    let backdrop_entity = entity.clone();
    let card_dismiss_filter_entity = entity.clone();

    let header = div()
        .flex_shrink_0()
        .h(header_h)
        .w_full()
        .px(metrics.space_xl())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .bg(theme.popover)
        .flex()
        .items_center()
        .justify_between()
        .gap(metrics.space_md())
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(1.0))
                .child(
                    div()
                        .text_size(metrics.text_title())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.foreground)
                        .child("Media"),
                )
                .child(
                    div()
                        .text_size(metrics.text_meta())
                        .text_color(parts::subtle(cx))
                        .child(subtitle),
                ),
        )
        .child(
            div()
                .flex_1()
                .h_full()
                .flex()
                .items_center()
                .justify_center()
                .min_w(Pixels::ZERO)
                .child(center_header),
        )
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(metrics.space_xs())
                .child(
                    parts::icon_button(
                        "media-hub-search-toggle",
                        Icon::new(IconName::Search),
                        "Search",
                        metrics.icon_button(),
                    )
                    .rounded_full()
                    .cursor_pointer()
                    .when(search_open, |el| el.bg(theme.list_hover))
                    .on_click(move |_, window, cx| {
                        search_btn_entity
                            .update(cx, |app, cx| app.toggle_media_hub_search(window, cx));
                    }),
                )
                .child(
                    div()
                        .id("media-hub-filter-btn")
                        .size(metrics.icon_button())
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .when(filter_open, |el| el.bg(theme.list_hover))
                        .hover(|s| s.bg(theme.list_hover))
                        .tooltip(|window, cx| parts::smart_tooltip("Filter & sort", window, cx))
                        .on_click(move |_, _, cx| {
                            cx.stop_propagation();
                            filter_btn_entity.update(cx, |app, cx| app.toggle_media_hub_filter(cx));
                        })
                        .child(render_filter_glyph(theme.foreground)),
                )
                .child(if selecting {
                    div()
                        .id("media-hub-cancel-select")
                        .px(metrics.space_md())
                        .py(metrics.space_xs())
                        .rounded_full()
                        .cursor_pointer()
                        .text_size(metrics.text_small())
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.foreground)
                        .hover(|s| s.bg(theme.list_hover))
                        .on_click(move |_, _, cx| {
                            select_btn_entity
                                .update(cx, |app, cx| app.toggle_media_hub_selecting(cx));
                        })
                        .child("Cancel")
                        .into_any_element()
                } else {
                    div()
                        .id("media-hub-select-toggle")
                        .size(metrics.icon_button())
                        .rounded_full()
                        .cursor_pointer()
                        .flex()
                        .items_center()
                        .justify_center()
                        .hover(|s| s.bg(theme.list_hover))
                        .tooltip(|window, cx| parts::smart_tooltip("Select", window, cx))
                        .on_click(move |_, _, cx| {
                            select_btn_entity
                                .update(cx, |app, cx| app.toggle_media_hub_selecting(cx));
                        })
                        .child(
                            div()
                                .size(px(16.0))
                                .rounded(px(3.5))
                                .border_1()
                                .border_color(theme.foreground)
                                .flex()
                                .items_center()
                                .justify_center()
                                .child(
                                    Icon::new(IconName::Check)
                                        .size(px(11.0))
                                        .text_color(theme.foreground),
                                ),
                        )
                        .into_any_element()
                })
                .when(!selecting, |el| {
                    el.child(
                        parts::icon_button(
                            "media-hub-close",
                            Icon::new(IconName::Close),
                            "Close",
                            metrics.icon_button(),
                        )
                        .rounded_full()
                        .cursor_pointer()
                        .on_click(move |_, _, cx| {
                            close_btn_entity.update(cx, |app, cx| app.close_media_hub(cx));
                        }),
                    )
                }),
        );

    let filter_popover = filter_open
        .then(|| render_filter_popover(sent_by, sort_by, entity.clone(), header_h, metrics, cx));

    let footer = selecting.then(|| {
        let star_entity = entity.clone();
        let fwd_entity = entity.clone();
        let can_act = selected_count > 0;
        div()
            .flex_shrink_0()
            .w_full()
            .h(metrics.header_height() * 0.92)
            .px(metrics.space_xl())
            .border_t_1()
            .border_color(parts::border_subtle(cx))
            .bg(theme.sidebar)
            .flex()
            .items_center()
            .justify_between()
            .child(div().w(px(80.0)))
            .child(
                div()
                    .text_size(metrics.text_small())
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(if can_act {
                        theme.foreground
                    } else {
                        parts::subtle(cx)
                    })
                    .child(format!("{selected_count} selected")),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_xs())
                    .child(
                        parts::icon_button(
                            "media-hub-bulk-star",
                            Icon::new(IconName::Star),
                            "Star selected",
                            metrics.icon_button(),
                        )
                        .rounded_full()
                        .cursor_pointer()
                        .disabled(!can_act)
                        .on_click(move |_, _, cx| {
                            star_entity.update(cx, |app, cx| app.media_hub_star_selected(cx));
                        }),
                    )
                    .child(
                        parts::icon_button(
                            "media-hub-bulk-forward",
                            Icon::new(ProductIcon::Forward),
                            "Forward selected",
                            metrics.icon_button(),
                        )
                        .rounded_full()
                        .cursor_pointer()
                        .disabled(!can_act)
                        .on_click(move |_, window, cx| {
                            fwd_entity
                                .update(cx, |app, cx| app.media_hub_forward_selected(window, cx));
                        }),
                    ),
            )
    });

    let modal_card = div()
        .id("media-hub-card")
        .relative()
        .w(modal_w)
        .h(modal_h)
        .max_w_full()
        .max_h_full()
        .rounded(metrics.radius_lg() * 1.15)
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_lg()
        .overflow_hidden()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            if filter_open {
                card_dismiss_filter_entity.update(cx, |app, cx| app.close_media_hub_filter(cx));
            }
        })
        .flex()
        .flex_col()
        .child(header)
        .child(
            div()
                .relative()
                .flex_1()
                .min_h(Pixels::ZERO)
                .child(
                    div()
                        .id("media-hub-scroll")
                        .track_scroll(&scroll)
                        .size_full()
                        .overflow_y_scroll()
                        .on_scroll(|_, _, cx| cx.stop_propagation())
                        .child(body),
                )
                .child(
                    div()
                        .absolute()
                        .inset_0()
                        .child(gpui_component::scroll::Scrollbar::vertical(&scroll)),
                ),
        )
        .children(footer)
        .children(filter_popover);

    div()
        .id("media-hub-backdrop")
        .occlude()
        .absolute()
        .inset_0()
        .bg(parts::scrim(cx).opacity(0.42))
        .flex()
        .items_center()
        .justify_center()
        .on_scroll(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_mouse_up(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            backdrop_entity.update(cx, |app, cx| app.close_media_hub(cx));
        })
        .child(animate_layer(
            "media-hub-anim",
            TransitionKind::Overlay,
            metrics,
            modal_card,
        ))
}

fn render_tab_btn(
    label: &'static str,
    tab: MediaHubTab,
    active: MediaHubTab,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let is_active = tab == active;
    div()
        .id(SharedString::from(format!("media-hub-tab-{label}")))
        .relative()
        .h_full()
        .px(metrics.space_md())
        .cursor_pointer()
        .flex()
        .items_center()
        .justify_center()
        .text_size(metrics.text_body())
        .font_weight(if is_active {
            FontWeight::SEMIBOLD
        } else {
            FontWeight::MEDIUM
        })
        .text_color(if is_active {
            theme.foreground
        } else {
            parts::subtle(cx)
        })
        .hover(|s| s.text_color(theme.foreground))
        .on_click(move |_, _, cx| {
            entity.update(cx, |app, cx| app.set_media_hub_tab(tab, cx));
        })
        .when(is_active, |el| {
            el.child(
                div()
                    .absolute()
                    .bottom_0()
                    .left_0()
                    .right_0()
                    .h(px(2.5))
                    .rounded_t_full()
                    .bg(theme.primary),
            )
        })
        .child(label)
}

fn render_filter_glyph(color: gpui::Hsla) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(3.0))
        .child(div().w(px(15.0)).h(px(1.8)).rounded_full().bg(color))
        .child(div().w(px(11.0)).h(px(1.8)).rounded_full().bg(color))
        .child(div().w(px(6.0)).h(px(1.8)).rounded_full().bg(color))
}

fn render_filter_popover(
    sent_by: MediaSentBy,
    sort_by: MediaSortBy,
    entity: Entity<WhatsAppApp>,
    header_h: Pixels,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    let e1 = entity.clone();
    let e2 = entity.clone();
    let e3 = entity.clone();
    let e4 = entity.clone();
    let e5 = entity;

    div()
        .id("media-hub-filter-popover")
        .occlude()
        .absolute()
        .top(header_h - px(6.0))
        .right(metrics.space_xl() * 1.4)
        .w(px(192.0))
        .py(metrics.space_sm())
        .px(metrics.space_xs())
        .rounded(metrics.radius_lg())
        .bg(theme.popover)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .shadow_lg()
        .on_click(|_, _, cx| cx.stop_propagation())
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .px(metrics.space_md())
                .py(metrics.space_xs())
                .text_size(metrics.text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(parts::subtle(cx))
                .child("Sent by"),
        )
        .child(render_radio_row(
            "media-filter-all",
            "All",
            sent_by == MediaSentBy::All,
            metrics,
            cx,
            move |cx| {
                e1.update(cx, |app, cx| {
                    app.set_media_hub_sent_by(MediaSentBy::All, cx)
                })
            },
        ))
        .child(render_radio_row(
            "media-filter-you",
            "You",
            sent_by == MediaSentBy::You,
            metrics,
            cx,
            move |cx| {
                e2.update(cx, |app, cx| {
                    app.set_media_hub_sent_by(MediaSentBy::You, cx)
                })
            },
        ))
        .child(render_radio_row(
            "media-filter-others",
            "Others",
            sent_by == MediaSentBy::Others,
            metrics,
            cx,
            move |cx| {
                e3.update(cx, |app, cx| {
                    app.set_media_hub_sent_by(MediaSentBy::Others, cx)
                })
            },
        ))
        .child(
            div()
                .my(metrics.space_xs())
                .mx(metrics.space_sm())
                .h(px(1.0))
                .bg(parts::border_subtle(cx)),
        )
        .child(
            div()
                .px(metrics.space_md())
                .py(metrics.space_xs())
                .text_size(metrics.text_meta())
                .font_weight(FontWeight::MEDIUM)
                .text_color(parts::subtle(cx))
                .child("Sort by"),
        )
        .child(render_radio_row(
            "media-sort-newest",
            "Newest",
            sort_by == MediaSortBy::Newest,
            metrics,
            cx,
            move |cx| {
                e4.update(cx, |app, cx| {
                    app.set_media_hub_sort_by(MediaSortBy::Newest, cx)
                })
            },
        ))
        .child(render_radio_row(
            "media-sort-oldest",
            "Oldest",
            sort_by == MediaSortBy::Oldest,
            metrics,
            cx,
            move |cx| {
                e5.update(cx, |app, cx| {
                    app.set_media_hub_sort_by(MediaSortBy::Oldest, cx)
                })
            },
        ))
}

fn render_radio_row(
    id: &'static str,
    label: &'static str,
    active: bool,
    metrics: Metrics,
    cx: &App,
    on_pick: impl Fn(&mut gpui::App) + 'static,
) -> gpui::Stateful<gpui::Div> {
    let theme = cx.theme();
    div()
        .id(id)
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(metrics.radius_md())
        .cursor_pointer()
        .border_1()
        .border_color(if active {
            theme.primary
        } else {
            gpui::transparent_black()
        })
        .hover(|s| s.bg(theme.list_hover))
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            on_pick(cx);
        })
        .child(
            div()
                .size(px(16.0))
                .flex_shrink_0()
                .rounded_full()
                .border_2()
                .border_color(theme.foreground)
                .flex()
                .items_center()
                .justify_center()
                .when(active, |el| {
                    el.child(div().size(px(7.5)).rounded_full().bg(theme.foreground))
                }),
        )
        .child(
            div()
                .text_size(metrics.text_body())
                .text_color(theme.foreground)
                .child(label),
        )
}

#[derive(Clone)]
struct MediaEntry {
    chat_jid: String,
    message_id: String,
    timestamp: DateTime<Utc>,
    sender_name: String,
    is_video: bool,
    is_gif: bool,
    duration_secs: Option<u32>,
    image: Option<RetainedImage>,
    frame: Option<Arc<gpui::RenderImage>>,
}

#[allow(clippy::too_many_arguments)]
fn render_media_tab(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    modal_w: f32,
    sent_by: MediaSentBy,
    sort_by: MediaSortBy,
    query: &str,
    selecting: bool,
    selected: &BTreeSet<(String, String)>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut entries: Vec<MediaEntry> = Vec::new();
    for chat in app.all_chats() {
        if chat.is_status || chat.jid.ends_with("@newsletter") {
            continue;
        }
        for msg in &chat.messages {
            let Some(media) = msg.media.as_ref() else {
                continue;
            };
            if !matches!(media.media_type, MediaType::Image | MediaType::Video) {
                continue;
            }
            if !matches_sent_by(msg, sent_by) {
                continue;
            }
            let sender = resolve_sender_name(app, chat, msg);
            if !query.is_empty()
                && !msg.content.to_lowercase().contains(query)
                && !sender.to_lowercase().contains(query)
                && !chat.name.to_lowercase().contains(query)
            {
                continue;
            }
            let is_video = media.media_type == MediaType::Video;
            let is_gif = media.mime_type.eq_ignore_ascii_case("image/gif")
                || (is_video && msg.content.trim().eq_ignore_ascii_case("gif"));
            let image = (!media.data.is_empty())
                .then(|| app.get_decoded_image(&msg.id, media, cx))
                .flatten();
            let frame = if is_video && image.is_none() {
                app.video_current_frame(&msg.id)
            } else {
                None
            };
            entries.push(MediaEntry {
                chat_jid: chat.jid.clone(),
                message_id: msg.id.clone(),
                timestamp: msg.timestamp,
                sender_name: sender,
                is_video,
                is_gif,
                duration_secs: media.duration_secs,
                image,
                frame,
            });
        }
    }

    sort_entries(&mut entries, sort_by, |e| e.timestamp);
    entries.truncate(MAX_MEDIA_ITEMS);

    if entries.is_empty() {
        return render_hub_empty(
            ProductIcon::Image,
            "No media found",
            "Photos and videos from your loaded chats will appear here.",
            metrics,
            cx,
        )
        .into_any_element();
    }

    let pad_x = 16.0_f32;
    let gap = 4.0_f32;
    let scrollbar_allowance = 14.0_f32;
    let cols = 5usize;
    let tile_w = ((modal_w - pad_x * 2.0 - scrollbar_allowance - gap * (cols as f32 - 1.0))
        / cols as f32)
        .floor()
        .max(88.0);
    let tile_sz = px(tile_w);

    let groups = group_by_bucket(entries, !query.is_empty(), |e| e.timestamp);
    let theme = cx.theme();

    div()
        .w_full()
        .px(px(pad_x))
        .pb(metrics.space_xl())
        .flex()
        .flex_col()
        .children(groups.into_iter().map(|(label, sublabel, items)| {
            let mut rows: Vec<Vec<MediaEntry>> = Vec::new();
            let mut iter = items.into_iter();
            loop {
                let chunk: Vec<MediaEntry> = iter.by_ref().take(cols).collect();
                if chunk.is_empty() {
                    break;
                }
                rows.push(chunk);
            }
            div()
                .flex()
                .flex_col()
                .gap(px(gap))
                .pt(metrics.space_lg())
                .children(label.map(|title| render_bucket_header(title, sublabel, metrics, cx)))
                .children(rows.into_iter().map(|row| {
                    div()
                        .flex()
                        .gap(px(gap))
                        .children(row.into_iter().map(|entry| {
                            let key = (entry.chat_jid.clone(), entry.message_id.clone());
                            let is_selected = selected.contains(&key);
                            let click_entity = entity.clone();
                            let jid = entry.chat_jid.clone();
                            let msg_id = entry.message_id.clone();
                            let scrim = parts::scrim(cx);
                            let on_scrim = parts::on_scrim(cx);
                            let primary_col = theme.primary;
                            let primary_fg = theme.primary_foreground;
                            let fallback_bg = theme.secondary;

                            let media_layer: AnyElement = if let Some(cached) = entry.image {
                                img(cached.source(false))
                                    .size_full()
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else if let Some(frame) = entry.frame {
                                img(frame)
                                    .size_full()
                                    .object_fit(ObjectFit::Cover)
                                    .into_any_element()
                            } else {
                                div()
                                    .size_full()
                                    .bg(fallback_bg)
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        Icon::new(if entry.is_video {
                                            ProductIcon::Film
                                        } else {
                                            ProductIcon::Image
                                        })
                                        .size(metrics.icon() * 1.4)
                                        .text_color(parts::subtle(cx)),
                                    )
                                    .into_any_element()
                            };

                            let video_badge = if entry.is_gif {
                                Some("GIF".to_string())
                            } else if entry.is_video {
                                Some(format_duration(entry.duration_secs.unwrap_or(0)))
                            } else {
                                None
                            };

                            div()
                                .id(SharedString::from(format!(
                                    "hub-media-{}-{}",
                                    entry.chat_jid, entry.message_id
                                )))
                                .relative()
                                .w(tile_sz)
                                .h(tile_sz)
                                .flex_shrink_0()
                                .overflow_hidden()
                                .cursor_pointer()
                                .bg(fallback_bg)
                                .when(is_selected, |el| el.border_2().border_color(primary_col))
                                .on_click(move |_, window, cx| {
                                    click_entity.update(cx, |app, cx| {
                                        if selecting {
                                            app.toggle_media_hub_item(
                                                jid.clone(),
                                                msg_id.clone(),
                                                cx,
                                            );
                                        } else {
                                            app.open_media_viewer_in_chat(
                                                jid.clone(),
                                                &msg_id,
                                                window,
                                                cx,
                                            );
                                        }
                                    });
                                })
                                .child(media_layer)
                                .when(selecting, |el| {
                                    el.child(
                                        div()
                                            .absolute()
                                            .top(px(6.0))
                                            .left(px(6.0))
                                            .size(px(20.0))
                                            .rounded(px(4.0))
                                            .border_2()
                                            .border_color(if is_selected {
                                                primary_col
                                            } else {
                                                on_scrim
                                            })
                                            .bg(if is_selected {
                                                primary_col
                                            } else {
                                                scrim.opacity(0.45)
                                            })
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .when(is_selected, |el| {
                                                el.child(
                                                    Icon::new(IconName::Check)
                                                        .size(px(12.0))
                                                        .text_color(primary_fg),
                                                )
                                            }),
                                    )
                                })
                                .child(
                                    div()
                                        .absolute()
                                        .left_0()
                                        .right_0()
                                        .bottom_0()
                                        .pt(px(18.0))
                                        .pb(px(6.0))
                                        .px(px(8.0))
                                        .bg(scrim.opacity(0.55))
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .when_some(video_badge, |el, badge| {
                                            el.child(
                                                div()
                                                    .flex()
                                                    .items_center()
                                                    .gap(px(4.0))
                                                    .when(entry.is_video && !entry.is_gif, |el| {
                                                        el.child(
                                                            Icon::new(ProductIcon::Video)
                                                                .size(px(12.0))
                                                                .text_color(on_scrim),
                                                        )
                                                    })
                                                    .child(
                                                        div()
                                                            .text_size(metrics.text_micro())
                                                            .font_weight(FontWeight::SEMIBOLD)
                                                            .text_color(on_scrim)
                                                            .child(badge),
                                                    ),
                                            )
                                        })
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_meta())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(on_scrim)
                                                .child(entry.sender_name),
                                        ),
                                )
                        }))
                }))
        }))
        .into_any_element()
}

struct DocEntry {
    chat_jid: String,
    message_id: String,
    timestamp: DateTime<Utc>,
    file_name: String,
    ext: String,
    size_bytes: Option<u64>,
    caption: Option<String>,
    sender_name: String,
    sender_avatar: Option<String>,
    sender_is_group: bool,
    starred: bool,
    downloadable: Option<DownloadableMedia>,
}

#[allow(clippy::too_many_arguments)]
fn render_docs_tab(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    sent_by: MediaSentBy,
    sort_by: MediaSortBy,
    query: &str,
    selecting: bool,
    selected: &BTreeSet<(String, String)>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut entries = Vec::new();
    for chat in app.all_chats() {
        if chat.is_status || chat.jid.ends_with("@newsletter") {
            continue;
        }
        for msg in &chat.messages {
            let Some(media) = msg.media.as_ref() else {
                continue;
            };
            if media.media_type != MediaType::Document {
                continue;
            }
            if !matches_sent_by(msg, sent_by) {
                continue;
            }
            let file_name = media
                .file_name
                .clone()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or_else(|| format!("document-{}", &msg.id[..msg.id.len().min(8)]));
            let ext = doc_extension(&file_name, &media.mime_type);
            let caption = (!msg.content.trim().is_empty() && msg.content.trim() != file_name)
                .then(|| msg.content.trim().to_string());
            let sender = resolve_sender_name(app, chat, msg);
            if !query.is_empty()
                && !file_name.to_lowercase().contains(query)
                && !caption
                    .as_deref()
                    .is_some_and(|c| c.to_lowercase().contains(query))
                && !sender.to_lowercase().contains(query)
            {
                continue;
            }
            let sender_avatar = sender_avatar_key(app, chat, msg);
            entries.push(DocEntry {
                chat_jid: chat.jid.clone(),
                message_id: msg.id.clone(),
                timestamp: msg.timestamp,
                file_name,
                ext,
                size_bytes: media
                    .downloadable
                    .as_ref()
                    .map(|d| d.file_length)
                    .filter(|&len| len > 0)
                    .or_else(|| (!media.data.is_empty()).then_some(media.data.len() as u64)),
                caption,
                sender_name: sender,
                sender_avatar,
                sender_is_group: chat.is_group && !msg.is_from_me,
                starred: msg.starred,
                downloadable: media.downloadable.clone(),
            });
        }
    }

    sort_entries(&mut entries, sort_by, |e| e.timestamp);
    entries.truncate(MAX_DOC_ITEMS);

    if entries.is_empty() {
        return render_hub_empty(
            ProductIcon::FileText,
            "No documents found",
            "Files and documents shared across your loaded chats will appear here.",
            metrics,
            cx,
        )
        .into_any_element();
    }

    let groups = group_by_bucket(entries, !query.is_empty(), |e| e.timestamp);
    let theme = cx.theme();

    div()
        .w_full()
        .flex()
        .flex_col()
        .pb(metrics.space_xl())
        .child(render_table_header(
            "Doc", "Caption", "Sent by", selecting, metrics, cx,
        ))
        .children(groups.into_iter().map(|(label, sublabel, items)| {
            div()
                .flex()
                .flex_col()
                .children(label.map(|title| {
                    div()
                        .px(metrics.space_xl())
                        .pt(metrics.space_lg())
                        .pb(metrics.space_xs())
                        .child(render_bucket_header(title, sublabel, metrics, cx))
                }))
                .children(items.into_iter().map(|entry| {
                    let key = (entry.chat_jid.clone(), entry.message_id.clone());
                    let is_selected = selected.contains(&key);
                    let row_click_entity = entity.clone();
                    let row_jid = entry.chat_jid.clone();
                    let row_msg_id = entry.message_id.clone();
                    let dl_entity = entity.clone();
                    let dl_jid = entry.chat_jid.clone();
                    let dl_msg_id = entry.message_id.clone();
                    let dl_name = entry.file_name.clone();
                    let dl_info = entry.downloadable.clone();
                    let menu_entity = entity.clone();
                    let menu_jid = entry.chat_jid.clone();
                    let menu_msg_id = entry.message_id.clone();
                    let starred = entry.starred;

                    let is_pdf = entry.ext.eq_ignore_ascii_case("PDF");
                    let badge_bg = if is_pdf {
                        theme.danger.opacity(0.14)
                    } else {
                        theme.secondary
                    };
                    let badge_fg = if is_pdf {
                        theme.danger
                    } else {
                        theme.foreground
                    };
                    let meta_line = match entry.size_bytes {
                        Some(bytes) => format!("{} • {}", format_size(bytes), entry.ext),
                        None => entry.ext.clone(),
                    };
                    let avatar_src = entry
                        .sender_avatar
                        .as_deref()
                        .and_then(crate::session::get_avatar_image);
                    let time_str = format_list_time(&entry.timestamp);
                    let caption_text = entry.caption.clone();

                    div()
                        .id(SharedString::from(format!(
                            "hub-doc-{}-{}",
                            entry.chat_jid, entry.message_id
                        )))
                        .w_full()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .border_b_1()
                        .border_color(parts::border_subtle(cx))
                        .cursor_pointer()
                        .when(is_selected, |el| el.bg(parts::primary_soft(cx)))
                        .hover(|s| s.bg(theme.list_hover))
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .on_click(move |_, _, cx| {
                            if selecting {
                                row_click_entity.update(cx, |app, cx| {
                                    app.toggle_media_hub_item(
                                        row_jid.clone(),
                                        row_msg_id.clone(),
                                        cx,
                                    );
                                });
                            }
                        })
                        .when(selecting, |el| {
                            el.child(render_row_checkbox(
                                is_selected,
                                theme.primary,
                                theme.primary_foreground,
                                theme.border,
                            ))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(
                                    div()
                                        .size(px(44.0))
                                        .flex_shrink_0()
                                        .rounded(metrics.radius_md())
                                        .bg(badge_bg)
                                        .flex()
                                        .items_center()
                                        .justify_center()
                                        .child(
                                            div()
                                                .px(px(4.0))
                                                .py(px(1.5))
                                                .rounded(px(3.0))
                                                .bg(badge_fg)
                                                .text_size(px(9.5))
                                                .font_weight(FontWeight::BOLD)
                                                .text_color(theme.popover)
                                                .child(if entry.ext.len() > 4 {
                                                    entry.ext[..4].to_string()
                                                } else {
                                                    entry.ext.clone()
                                                }),
                                        ),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(entry.file_name),
                                        )
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_meta())
                                                .text_color(parts::subtle(cx))
                                                .child(meta_line),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w(px(210.0))
                                .flex_shrink_0()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(caption_text.unwrap_or_else(|| "No caption".to_string())),
                        )
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_shrink_0()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .child(
                                    AvatarNode::new(
                                        SharedString::from(format!("doc-av-{}", entry.message_id)),
                                        &entry.sender_name,
                                        px(30.0),
                                    )
                                    .group(entry.sender_is_group)
                                    .image(avatar_src)
                                    .on(theme.popover),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_small())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(entry.sender_name),
                                        )
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_micro())
                                                .text_color(parts::subtle(cx))
                                                .child(time_str),
                                        ),
                                ),
                        )
                        .when(!selecting, |el| {
                            el.child(
                                div()
                                    .w(px(68.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(2.0))
                                    .child(
                                        parts::icon_button(
                                            SharedString::from(format!(
                                                "hub-doc-dl-{}",
                                                entry.message_id
                                            )),
                                            Icon::new(IconName::ArrowDown),
                                            "Download",
                                            metrics.icon_button() * 0.85,
                                        )
                                        .rounded_full()
                                        .cursor_pointer()
                                        .disabled(dl_info.is_none())
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.stop_propagation();
                                                if let Some(downloadable) = dl_info.clone() {
                                                    dl_entity.update(cx, |app, cx| {
                                                        app.download_document_in_chat(
                                                            dl_jid.clone(),
                                                            dl_msg_id.clone(),
                                                            dl_name.clone(),
                                                            downloadable,
                                                            cx,
                                                        );
                                                    });
                                                }
                                            },
                                        ),
                                    )
                                    .child(render_doc_row_menu(
                                        menu_jid,
                                        menu_msg_id,
                                        starred,
                                        menu_entity,
                                        metrics,
                                    )),
                            )
                        })
                }))
        }))
        .into_any_element()
}

struct LinkEntry {
    chat_jid: String,
    message_id: String,
    timestamp: DateTime<Utc>,
    url: String,
    title: String,
    host: String,
    snippet: Option<String>,
    thumbnail: Option<Vec<u8>>,
    sender_name: String,
    sender_avatar: Option<String>,
    sender_is_group: bool,
    starred: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_links_tab(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    sent_by: MediaSentBy,
    sort_by: MediaSortBy,
    query: &str,
    selecting: bool,
    selected: &BTreeSet<(String, String)>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let mut entries = Vec::new();
    for chat in app.all_chats() {
        if chat.is_status || chat.jid.ends_with("@newsletter") {
            continue;
        }
        for msg in &chat.messages {
            if !matches_sent_by(msg, sent_by) {
                continue;
            }
            let sender = resolve_sender_name(app, chat, msg);
            let sender_avatar = sender_avatar_key(app, chat, msg);
            let mut found = false;
            if let Some(preview) = msg.link_preview.as_ref() {
                found = true;
                let url = preview.url.clone();
                let host = url_host(&url);
                let title = preview
                    .title
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .unwrap_or(&url)
                    .to_string();
                let snippet = {
                    let trimmed = msg.content.trim();
                    (!trimmed.is_empty() && trimmed != url).then(|| trimmed.to_string())
                };
                if query.is_empty()
                    || url.to_lowercase().contains(query)
                    || title.to_lowercase().contains(query)
                    || host.to_lowercase().contains(query)
                    || snippet
                        .as_deref()
                        .is_some_and(|s| s.to_lowercase().contains(query))
                    || sender.to_lowercase().contains(query)
                {
                    entries.push(LinkEntry {
                        chat_jid: chat.jid.clone(),
                        message_id: msg.id.clone(),
                        timestamp: msg.timestamp,
                        url,
                        title,
                        host,
                        snippet,
                        thumbnail: preview.thumbnail.clone(),
                        sender_name: sender.clone(),
                        sender_avatar: sender_avatar.clone(),
                        sender_is_group: chat.is_group && !msg.is_from_me,
                        starred: msg.starred,
                    });
                }
            }
            if !found {
                for url in extract_urls(&msg.content) {
                    let host = url_host(&url);
                    let snippet = {
                        let trimmed = msg.content.trim();
                        (!trimmed.is_empty() && trimmed != url).then(|| trimmed.to_string())
                    };
                    if query.is_empty()
                        || url.to_lowercase().contains(query)
                        || host.to_lowercase().contains(query)
                        || snippet
                            .as_deref()
                            .is_some_and(|s| s.to_lowercase().contains(query))
                        || sender.to_lowercase().contains(query)
                    {
                        entries.push(LinkEntry {
                            chat_jid: chat.jid.clone(),
                            message_id: msg.id.clone(),
                            timestamp: msg.timestamp,
                            title: url.clone(),
                            url,
                            host,
                            snippet,
                            thumbnail: None,
                            sender_name: sender.clone(),
                            sender_avatar: sender_avatar.clone(),
                            sender_is_group: chat.is_group && !msg.is_from_me,
                            starred: msg.starred,
                        });
                    }
                }
            }
        }
    }

    sort_entries(&mut entries, sort_by, |e| e.timestamp);
    entries.truncate(MAX_LINK_ITEMS);

    if entries.is_empty() {
        return render_hub_empty(
            ProductIcon::Grid,
            "No links found",
            "Links shared across your loaded chats will appear here.",
            metrics,
            cx,
        )
        .into_any_element();
    }

    let groups = group_by_bucket(entries, !query.is_empty(), |e| e.timestamp);
    let theme = cx.theme();

    div()
        .w_full()
        .flex()
        .flex_col()
        .pb(metrics.space_xl())
        .child(render_table_header(
            "Link", "Message", "Sent by", selecting, metrics, cx,
        ))
        .children(groups.into_iter().map(|(label, sublabel, items)| {
            div()
                .flex()
                .flex_col()
                .children(label.map(|title| {
                    div()
                        .px(metrics.space_xl())
                        .pt(metrics.space_lg())
                        .pb(metrics.space_xs())
                        .child(render_bucket_header(title, sublabel, metrics, cx))
                }))
                .children(items.into_iter().map(|entry| {
                    let key = (entry.chat_jid.clone(), entry.message_id.clone());
                    let is_selected = selected.contains(&key);
                    let row_click_entity = entity.clone();
                    let row_jid = entry.chat_jid.clone();
                    let row_msg_id = entry.message_id.clone();
                    let open_url = entry.url.clone();
                    let menu_url = entry.url.clone();
                    let menu_entity = entity.clone();
                    let menu_jid = entry.chat_jid.clone();
                    let menu_msg_id = entry.message_id.clone();
                    let starred = entry.starred;

                    let thumb_el: AnyElement = if let Some(bytes) = entry.thumbnail {
                        let format =
                            mime_to_image_format("image/jpeg").unwrap_or(gpui::ImageFormat::Jpeg);
                        let image = Arc::new(Image::from_bytes(format, bytes));
                        img(image)
                            .size(px(44.0))
                            .flex_shrink_0()
                            .rounded(metrics.radius_md())
                            .object_fit(ObjectFit::Cover)
                            .into_any_element()
                    } else {
                        div()
                            .size(px(44.0))
                            .flex_shrink_0()
                            .rounded(metrics.radius_md())
                            .bg(theme.secondary)
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                Icon::new(IconName::Globe)
                                    .size(metrics.icon_small())
                                    .text_color(parts::subtle(cx)),
                            )
                            .into_any_element()
                    };

                    let avatar_src = entry
                        .sender_avatar
                        .as_deref()
                        .and_then(crate::session::get_avatar_image);
                    let time_str = format_list_time(&entry.timestamp);

                    div()
                        .id(SharedString::from(format!(
                            "hub-link-{}-{}-{}",
                            entry.chat_jid, entry.message_id, entry.host
                        )))
                        .w_full()
                        .px(metrics.space_xl())
                        .py(metrics.space_md())
                        .border_b_1()
                        .border_color(parts::border_subtle(cx))
                        .cursor_pointer()
                        .when(is_selected, |el| el.bg(parts::primary_soft(cx)))
                        .hover(|s| s.bg(theme.list_hover))
                        .flex()
                        .items_center()
                        .gap(metrics.space_md())
                        .on_click(move |_, _, cx| {
                            if selecting {
                                row_click_entity.update(cx, |app, cx| {
                                    app.toggle_media_hub_item(
                                        row_jid.clone(),
                                        row_msg_id.clone(),
                                        cx,
                                    );
                                });
                            }
                        })
                        .when(selecting, |el| {
                            el.child(render_row_checkbox(
                                is_selected,
                                theme.primary,
                                theme.primary_foreground,
                                theme.border,
                            ))
                        })
                        .child(
                            div()
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .items_center()
                                .gap(metrics.space_md())
                                .child(thumb_el)
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .gap(px(2.0))
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_body())
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme.foreground)
                                                .child(entry.title),
                                        )
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_meta())
                                                .text_color(parts::subtle(cx))
                                                .child(entry.host),
                                        ),
                                ),
                        )
                        .child(
                            div()
                                .w(px(210.0))
                                .flex_shrink_0()
                                .min_w(Pixels::ZERO)
                                .text_size(metrics.text_small())
                                .text_color(parts::subtle(cx))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(entry.snippet.unwrap_or_else(|| "No caption".to_string())),
                        )
                        .child(
                            div()
                                .w(px(150.0))
                                .flex_shrink_0()
                                .min_w(Pixels::ZERO)
                                .flex()
                                .items_center()
                                .gap(metrics.space_sm())
                                .child(
                                    AvatarNode::new(
                                        SharedString::from(format!("link-av-{}", entry.message_id)),
                                        &entry.sender_name,
                                        px(30.0),
                                    )
                                    .group(entry.sender_is_group)
                                    .image(avatar_src)
                                    .on(theme.popover),
                                )
                                .child(
                                    div()
                                        .flex_1()
                                        .min_w(Pixels::ZERO)
                                        .flex()
                                        .flex_col()
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_small())
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.foreground)
                                                .child(entry.sender_name),
                                        )
                                        .child(
                                            parts::one_line()
                                                .text_size(metrics.text_micro())
                                                .text_color(parts::subtle(cx))
                                                .child(time_str),
                                        ),
                                ),
                        )
                        .when(!selecting, |el| {
                            el.child(
                                div()
                                    .w(px(68.0))
                                    .flex_shrink_0()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap(px(2.0))
                                    .child(
                                        parts::icon_button(
                                            SharedString::from(format!(
                                                "hub-link-open-{}",
                                                entry.message_id
                                            )),
                                            Icon::new(IconName::ExternalLink),
                                            "Open link",
                                            metrics.icon_button() * 0.85,
                                        )
                                        .rounded_full()
                                        .cursor_pointer()
                                        .on_click(
                                            move |_, _, cx| {
                                                cx.stop_propagation();
                                                cx.open_url(&open_url);
                                            },
                                        ),
                                    )
                                    .child(render_link_row_menu(
                                        menu_jid,
                                        menu_msg_id,
                                        menu_url,
                                        starred,
                                        menu_entity,
                                        metrics,
                                    )),
                            )
                        })
                }))
        }))
        .into_any_element()
}

fn render_doc_row_menu(
    jid: String,
    msg_id: String,
    starred: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let e_sel = entity.clone();
    let e_go = entity.clone();
    let e_fwd = entity.clone();
    let e_star = entity;
    let id_sel = msg_id.clone();
    let id_go = msg_id.clone();
    let id_fwd = msg_id.clone();
    let id_star = msg_id.clone();
    let jid_sel = jid.clone();
    let jid_go = jid.clone();
    let jid_fwd = jid.clone();
    let jid_star = jid;

    parts::icon_button(
        SharedString::from(format!("hub-doc-menu-{id_sel}")),
        Icon::new(IconName::ChevronDown),
        "More actions",
        metrics.icon_button() * 0.85,
    )
    .rounded_full()
    .cursor_pointer()
    .dropdown_menu(move |menu, _, _| {
        let e_sel = e_sel.clone();
        let e_go = e_go.clone();
        let e_fwd = e_fwd.clone();
        let e_star = e_star.clone();
        let jid_sel = jid_sel.clone();
        let jid_go = jid_go.clone();
        let jid_fwd = jid_fwd.clone();
        let jid_star = jid_star.clone();
        let id_sel = id_sel.clone();
        let id_go = id_go.clone();
        let id_fwd = id_fwd.clone();
        let id_star = id_star.clone();
        menu.item(
            PopupMenuItem::new("Select")
                .icon(IconName::Check)
                .on_click(move |_, _, cx| {
                    e_sel.update(cx, |app, cx| {
                        app.enter_media_hub_selecting_with(jid_sel.clone(), id_sel.clone(), cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new("Go to message")
                .icon(Icon::from(ProductIcon::MessageSquare))
                .on_click(move |_, window, cx| {
                    e_go.update(cx, |app, cx| {
                        app.media_hub_jump_to_message(jid_go.clone(), id_go.clone(), window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new("Forward")
                .icon(Icon::from(ProductIcon::Forward))
                .on_click(move |_, window, cx| {
                    e_fwd.update(cx, |app, cx| {
                        app.begin_forward_from(jid_fwd.clone(), vec![id_fwd.clone()], window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(if starred { "Unstar" } else { "Star" })
                .icon(IconName::Star)
                .on_click(move |_, _, cx| {
                    e_star.update(cx, |app, cx| {
                        app.toggle_star_message(&jid_star, &id_star, cx);
                    });
                }),
        )
    })
}

fn render_link_row_menu(
    jid: String,
    msg_id: String,
    url: String,
    starred: bool,
    entity: Entity<WhatsAppApp>,
    metrics: Metrics,
) -> impl IntoElement + use<> {
    let e_sel = entity.clone();
    let e_go = entity.clone();
    let e_fwd = entity.clone();
    let e_star = entity;
    let id_sel = msg_id.clone();
    let id_go = msg_id.clone();
    let id_fwd = msg_id.clone();
    let id_star = msg_id.clone();
    let jid_sel = jid.clone();
    let jid_go = jid.clone();
    let jid_fwd = jid.clone();
    let jid_star = jid;
    let open_url = url.clone();
    let copy_url = url;

    parts::icon_button(
        SharedString::from(format!("hub-link-menu-{id_sel}")),
        Icon::new(IconName::ChevronDown),
        "More actions",
        metrics.icon_button() * 0.85,
    )
    .rounded_full()
    .cursor_pointer()
    .dropdown_menu(move |menu, _, _| {
        let e_sel = e_sel.clone();
        let e_go = e_go.clone();
        let e_fwd = e_fwd.clone();
        let e_star = e_star.clone();
        let jid_sel = jid_sel.clone();
        let jid_go = jid_go.clone();
        let jid_fwd = jid_fwd.clone();
        let jid_star = jid_star.clone();
        let id_sel = id_sel.clone();
        let id_go = id_go.clone();
        let id_fwd = id_fwd.clone();
        let id_star = id_star.clone();
        let open_url = open_url.clone();
        let copy_url = copy_url.clone();
        menu.item(
            PopupMenuItem::new("Select")
                .icon(IconName::Check)
                .on_click(move |_, _, cx| {
                    e_sel.update(cx, |app, cx| {
                        app.enter_media_hub_selecting_with(jid_sel.clone(), id_sel.clone(), cx);
                    });
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new("Open link in a new tab")
                .icon(IconName::ExternalLink)
                .on_click(move |_, _, cx| {
                    cx.open_url(&open_url);
                }),
        )
        .item(
            PopupMenuItem::new("Go to message")
                .icon(Icon::from(ProductIcon::MessageSquare))
                .on_click(move |_, window, cx| {
                    e_go.update(cx, |app, cx| {
                        app.media_hub_jump_to_message(jid_go.clone(), id_go.clone(), window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new("Copy")
                .icon(IconName::Copy)
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(gpui::ClipboardItem::new_string(copy_url.clone()));
                }),
        )
        .item(
            PopupMenuItem::new("Forward")
                .icon(Icon::from(ProductIcon::Forward))
                .on_click(move |_, window, cx| {
                    e_fwd.update(cx, |app, cx| {
                        app.begin_forward_from(jid_fwd.clone(), vec![id_fwd.clone()], window, cx);
                    });
                }),
        )
        .item(
            PopupMenuItem::new(if starred { "Unstar" } else { "Star" })
                .icon(IconName::Star)
                .on_click(move |_, _, cx| {
                    e_star.update(cx, |app, cx| {
                        app.toggle_star_message(&jid_star, &id_star, cx);
                    });
                }),
        )
    })
}

fn render_table_header(
    col1: &'static str,
    col2: &'static str,
    col3: &'static str,
    selecting: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .w_full()
        .px(metrics.space_xl())
        .py(metrics.space_sm())
        .border_b_1()
        .border_color(parts::border_subtle(cx))
        .bg(theme.popover)
        .flex()
        .items_center()
        .gap(metrics.space_md())
        .when(selecting, |el| el.child(div().w(px(18.0)).flex_shrink_0()))
        .child(
            div()
                .flex_1()
                .min_w(Pixels::ZERO)
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(col1),
        )
        .child(
            div()
                .w(px(210.0))
                .flex_shrink_0()
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(col2),
        )
        .child(
            div()
                .w(px(150.0))
                .flex_shrink_0()
                .text_size(metrics.text_small())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.foreground)
                .child(col3),
        )
        .when(!selecting, |el| el.child(div().w(px(68.0)).flex_shrink_0()))
}

fn render_row_checkbox(
    checked: bool,
    primary: gpui::Hsla,
    primary_fg: gpui::Hsla,
    border: gpui::Hsla,
) -> impl IntoElement + use<> {
    div()
        .size(px(18.0))
        .flex_shrink_0()
        .rounded(px(4.0))
        .border_2()
        .border_color(if checked { primary } else { border })
        .when(checked, |el| el.bg(primary))
        .flex()
        .items_center()
        .justify_center()
        .when(checked, |el| {
            el.child(
                Icon::new(IconName::Check)
                    .size(px(12.0))
                    .text_color(primary_fg),
            )
        })
}

fn render_bucket_header(
    title: &'static str,
    sublabel: Option<String>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .pb(metrics.space_xs())
        .child(
            div()
                .text_size(metrics.text_body())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(title),
        )
        .when_some(sublabel, |el, sub| {
            el.child(
                div()
                    .text_size(metrics.text_meta())
                    .text_color(parts::subtle(cx))
                    .child(sub),
            )
        })
}

fn render_hub_empty(
    icon: ProductIcon,
    title: &'static str,
    description: &'static str,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .w_full()
        .min_h(px(320.0))
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(metrics.space_md())
        .p(metrics.space_xxl())
        .child(
            Icon::new(icon)
                .size(metrics.icon() * 2.2)
                .text_color(parts::subtle(cx)),
        )
        .child(
            div()
                .text_size(metrics.text_title())
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().foreground)
                .child(title),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child(description),
        )
}

fn matches_sent_by(msg: &ChatMessage, filter: MediaSentBy) -> bool {
    match filter {
        MediaSentBy::All => true,
        MediaSentBy::You => msg.is_from_me,
        MediaSentBy::Others => !msg.is_from_me,
    }
}

fn sort_entries<T>(items: &mut [T], sort_by: MediaSortBy, ts: impl Fn(&T) -> DateTime<Utc>) {
    match sort_by {
        MediaSortBy::Newest => items.sort_by_key(|item| std::cmp::Reverse(ts(item))),
        MediaSortBy::Oldest => items.sort_by_key(|item| ts(item)),
    }
}

fn group_by_bucket<T>(
    items: Vec<T>,
    is_search: bool,
    ts: impl Fn(&T) -> DateTime<Utc>,
) -> Vec<(Option<&'static str>, Option<String>, Vec<T>)> {
    if is_search {
        return vec![(Some("Matches"), None, items)];
    }
    let today = oxidezap_core::time::now_utc()
        .with_timezone(&Local)
        .date_naive();
    let mut groups: Vec<(Option<&'static str>, Option<String>, Vec<T>)> = Vec::new();
    for item in items {
        let local = ts(&item).with_timezone(&Local);
        let date = local.date_naive();
        let days = (today - date).num_days();
        let (title, sublabel) = if days <= 0 {
            ("Today", None)
        } else if days == 1 {
            ("Yesterday", Some(local.format("%d %B %Y").to_string()))
        } else if days <= 7 {
            ("Last week", None)
        } else if local.year() == today.year() && local.month() == today.month() {
            ("This month", None)
        } else {
            ("Older", None)
        };
        if let Some(last) = groups.last_mut()
            && last.0 == Some(title)
        {
            last.2.push(item);
        } else {
            groups.push((Some(title), sublabel, vec![item]));
        }
    }
    groups
}

fn resolve_sender_name(app: &WhatsAppApp, chat: &Chat, msg: &ChatMessage) -> String {
    if msg.is_from_me {
        "You".to_string()
    } else if chat.is_group {
        chat.author_name(msg)
            .map(str::to_owned)
            .unwrap_or_else(|| msg.author_label().into_owned())
    } else {
        let _ = app;
        chat.name.clone()
    }
}

fn sender_avatar_key(app: &WhatsAppApp, chat: &Chat, msg: &ChatMessage) -> Option<String> {
    if msg.is_from_me {
        app.self_avatar_key().map(str::to_owned)
    } else if !chat.is_group {
        chat.avatar_cache_key.clone()
    } else {
        app.all_chats()
            .iter()
            .find(|c| c.jid == msg.sender)
            .and_then(|c| c.avatar_cache_key.clone())
    }
}

fn doc_extension(file_name: &str, mime: &str) -> String {
    if let Some((_, ext)) = file_name.rsplit_once('.')
        && !ext.is_empty()
        && ext.len() <= 6
    {
        return ext.to_ascii_uppercase();
    }
    let subtype = mime
        .split(';')
        .next()
        .unwrap_or(mime)
        .split('/')
        .nth(1)
        .unwrap_or("FILE");
    match subtype.to_ascii_lowercase().as_str() {
        "pdf" => "PDF".to_string(),
        "plain" => "TXT".to_string(),
        "javascript" | "x-javascript" => "JS".to_string(),
        "x-tar" => "TAR".to_string(),
        "zip" | "x-zip-compressed" => "ZIP".to_string(),
        other if other.len() <= 4 => other.to_ascii_uppercase(),
        _ => "FILE".to_string(),
    }
}

fn format_duration(secs: u32) -> String {
    let mins = secs / 60;
    let rem = secs % 60;
    format!("{mins}:{rem:02}")
}

fn url_host(url: &str) -> String {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .unwrap_or(url)
        .split('/')
        .next()
        .unwrap_or(url)
        .trim_start_matches("www.")
        .to_string()
}

fn extract_urls(text: &str) -> Vec<String> {
    let mut urls = Vec::new();
    for token in text.split_whitespace() {
        let trimmed = token.trim_matches(|c: char| {
            matches!(
                c,
                '(' | ')' | '[' | ']' | '<' | '>' | '"' | '\'' | ',' | ';' | '!' | '?'
            )
        });
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && trimmed.len() > 10
            && !urls.iter().any(|existing: &String| existing == trimmed)
        {
            urls.push(trimmed.to_string());
        }
    }
    urls
}
