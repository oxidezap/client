//! Media / Photo gallery handler for the Media destination in the left navbar.
//!
//! Displays photos and media from loaded conversations in a dedicated surface
//! with click-to-preview in the full-screen media viewer.

use gpui::prelude::*;
use gpui::{App, Entity, IntoElement, Pixels, SharedString, div};
use gpui_component::ActiveTheme as _;
use oxidezap_core::MediaType;

use crate::state::WhatsAppApp;
use crate::ui::{
    CenteredStage, EmptyState, PageHeader, Panel, ProductIcon, ResponsiveLayout, SpacingScale,
    SurfaceRole, parts,
};

/// Sidebar panel shown when `Destination::Media` is active.
pub fn render_media_sidebar(
    app: &WhatsAppApp,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let photo_count = count_media_items(app, MediaType::Image);
    let video_count = count_media_items(app, MediaType::Video);
    let doc_count = count_media_items(app, MediaType::Document);

    let mut panel = Panel::new(metrics).surface(SurfaceRole::Sidebar);
    if !layout.is_mobile() {
        panel = panel.width(layout.sidebar_width()).border_right(true);
    }

    panel.child(
        div()
            .size_full()
            .flex()
            .flex_col()
            .child(
                PageHeader::new("Media", metrics)
                    .surface(SurfaceRole::Sidebar)
                    .height(metrics.sidebar_header_height())
                    .padding_x(SpacingScale::Xl)
                    .bordered(true),
            )
            .child(
                div()
                    .flex_1()
                    .min_h(Pixels::ZERO)
                    .p(metrics.space_lg())
                    .flex()
                    .flex_col()
                    .gap(metrics.space_sm())
                    .child(render_summary_row(
                        "Photos",
                        photo_count,
                        ProductIcon::Image,
                        metrics,
                        cx,
                    ))
                    .child(render_summary_row(
                        "Videos",
                        video_count,
                        ProductIcon::Film,
                        metrics,
                        cx,
                    ))
                    .child(render_summary_row(
                        "Documents",
                        doc_count,
                        ProductIcon::FileText,
                        metrics,
                        cx,
                    )),
            ),
    )
}

/// Main stage shown when `Destination::Media` is active: photo grid + empty state.
pub fn render_media_stage(
    app: &WhatsAppApp,
    entity: Entity<WhatsAppApp>,
    layout: ResponsiveLayout,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = *layout.metrics();
    let theme = cx.theme();
    let photos = collect_loaded_photos(app);

    if photos.is_empty() {
        return CenteredStage::new(metrics)
            .id("media-gallery-empty")
            .surface(SurfaceRole::Background)
            .padding(SpacingScale::Xxxl)
            .gap(SpacingScale::Xl)
            .child(
                EmptyState::new("Media & Photos")
                    .icon(ProductIcon::Image)
                    .description(
                        "Photos shared across your opened chats will appear here for quick browsing.",
                    ),
            )
            .into_any_element();
    }

    let tile_size = metrics.icon_button() * 3.4;

    div()
        .id("media-gallery-stage")
        .flex_1()
        .min_w(Pixels::ZERO)
        .h_full()
        .flex()
        .flex_col()
        .bg(theme.background)
        .child(
            PageHeader::new("Photos", metrics)
                .surface(SurfaceRole::Sidebar)
                .height(metrics.header_height())
                .padding_x(SpacingScale::Xl)
                .bordered(true),
        )
        .child(
            div()
                .id("media-gallery-scroll")
                .flex_1()
                .min_h(Pixels::ZERO)
                .overflow_y_scroll()
                .p(metrics.space_xl())
                .flex()
                .flex_wrap()
                .gap(metrics.space_md())
                .children(photos.into_iter().map(|item| {
                    let click_entity = entity.clone();
                    let jid = item.chat_jid.clone();
                    let msg_id = item.message_id.clone();
                    let caption = item.caption.unwrap_or_else(|| item.chat_name.clone());
                    div()
                        .id(SharedString::from(format!(
                            "media-tile-{}",
                            item.message_id
                        )))
                        .w(tile_size)
                        .h(tile_size)
                        .rounded(metrics.radius_lg())
                        .bg(theme.sidebar)
                        .border_1()
                        .border_color(parts::border_subtle(cx))
                        .overflow_hidden()
                        .cursor_pointer()
                        .flex()
                        .flex_col()
                        .items_center()
                        .justify_center()
                        .p(metrics.space_sm())
                        .gap(metrics.space_xs())
                        .on_click(move |_, window, cx| {
                            click_entity.update(cx, |app, cx| {
                                app.select_chat(
                                    jid.clone(),
                                    crate::state::ChatOpen::Restore,
                                    window,
                                    cx,
                                );
                                app.open_media_viewer(&msg_id, window, cx);
                            });
                        })
                        .child(
                            gpui_component::Icon::new(ProductIcon::Image)
                                .size(metrics.icon() * 1.5)
                                .text_color(parts::subtle(cx)),
                        )
                        .child(
                            div()
                                .w_full()
                                .text_size(metrics.text_micro())
                                .text_color(parts::subtle(cx))
                                .overflow_hidden()
                                .text_ellipsis()
                                .whitespace_nowrap()
                                .child(caption),
                        )
                })),
        )
        .into_any_element()
}

struct PhotoTile {
    chat_jid: String,
    chat_name: String,
    message_id: String,
    caption: Option<String>,
}

fn count_media_items(app: &WhatsAppApp, kind: MediaType) -> usize {
    app.loaded_media_count(kind)
}

fn collect_loaded_photos(app: &WhatsAppApp) -> Vec<PhotoTile> {
    app.loaded_photo_tiles()
        .into_iter()
        .map(|(chat_jid, chat_name, message_id, caption)| PhotoTile {
            chat_jid,
            chat_name,
            message_id,
            caption,
        })
        .collect()
}

fn render_summary_row(
    label: &'static str,
    count: usize,
    icon: ProductIcon,
    metrics: crate::theme::Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();
    div()
        .w_full()
        .px(metrics.space_md())
        .py(metrics.space_sm())
        .rounded(metrics.radius_lg())
        .bg(theme.background)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .flex()
        .items_center()
        .justify_between()
        .child(
            div()
                .flex()
                .items_center()
                .gap(metrics.space_sm())
                .child(
                    gpui_component::Icon::new(icon)
                        .size(metrics.icon())
                        .text_color(parts::subtle(cx)),
                )
                .child(
                    div()
                        .text_size(metrics.text_body())
                        .text_color(theme.foreground)
                        .child(label),
                ),
        )
        .child(
            div()
                .text_size(metrics.text_small())
                .text_color(parts::subtle(cx))
                .child(count.to_string()),
        )
}
