//! Fullscreen media viewer modal composed via `OverlayLayer::fullscreen` and `MediaFrame`.

use std::sync::Arc;

use gpui::{
    App, Entity, FocusHandle, InteractiveElement as _, IntoElement, ParentElement as _, Pixels,
    RenderImage, SharedString, StatefulInteractiveElement as _, Styled as _, StyledImage as _, div,
    img,
};
use gpui_component::ActiveTheme as _;
use gpui_component::FocusTrapElement as _;
use gpui_component::menu::{DropdownMenu as _, PopupMenuItem};
use gpui_component::spinner::Spinner;
use gpui_component::{Icon, IconName, Sizable as _};
use oxidezap_core::{ChatMessage, MediaType};

use crate::retained_image::RetainedImage;
use crate::state::{MediaViewer, VIEWER_CONTEXT, ViewerNext, ViewerPrev, WhatsAppApp};
use crate::theme::Metrics;
use crate::ui::{
    ActionButton, MediaFrame, OverlayLayer, ProductIcon, RadiusRole, SurfaceRole, TransitionKind,
    parts,
};
use crate::utils::format_list_time;

/// How much of a caption the viewer shows before it scrolls, in multiples of
/// its own type size.
pub(crate) const CAPTION_LINES: f32 = 9.0;

/// What the viewer needs that only the app can resolve.
pub struct ViewerProps {
    pub message: ChatMessage,
    pub in_selected_chat: bool,
    pub image: Option<RetainedImage>,
    pub frame: Option<Arc<RenderImage>>,
    pub is_loading: bool,
    pub author: SharedString,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DeleteOptions {
    Local,
    Both,
}

fn album_delete_options(message: &ChatMessage, now: i64) -> Option<DeleteOptions> {
    message.album.as_ref()?.parent_album_id.as_ref()?;
    if crate::state::can_delete_sent(message, true, now) {
        Some(DeleteOptions::Both)
    } else {
        crate::state::can_delete_sent(message, false, now).then_some(DeleteOptions::Local)
    }
}

pub fn render_media_viewer(
    viewer: &MediaViewer,
    props: ViewerProps,
    entity: Entity<WhatsAppApp>,
    focus_handle: &FocusHandle,
    viewport: gpui::Size<Pixels>,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let scrim_entity = entity.clone();
    let key_prev_entity = entity.clone();
    let key_next_entity = entity.clone();
    let prev_entity = entity.clone();
    let next_entity = entity.clone();
    let close_entity = entity.clone();
    let save_entity = entity;
    let message_id = props.message.id.clone();
    let can_step = viewer.can_step();
    let position: Option<SharedString> = viewer.position().map(Into::into);
    let is_video = props
        .message
        .media
        .as_ref()
        .is_some_and(|media| media.media_type == MediaType::Video);
    let caption: Option<SharedString> = props
        .message
        .media
        .as_ref()
        .and_then(|media| media.caption.clone())
        .filter(|caption| !caption.is_empty())
        .or_else(|| Some(props.message.content.clone()).filter(|content| !content.is_empty()))
        .map(Into::into);
    let when: SharedString = format_list_time(&props.message.timestamp).into();

    OverlayLayer::fullscreen(metrics)
        .id("media-viewer-layer")
        .scrim(false)
        .transition("media-viewer-anim", TransitionKind::Overlay)
        .child(
            div()
                .id("media-viewer")
                .key_context(VIEWER_CONTEXT)
                .track_focus(focus_handle)
                .on_scroll(|_, _window, cx| cx.stop_propagation())
                .on_mouse_down(gpui::MouseButton::Left, |_, _window, cx| {
                    cx.stop_propagation();
                })
                .on_mouse_up(gpui::MouseButton::Left, |_, _window, cx| {
                    cx.stop_propagation();
                })
                .on_click(|_, _window, cx| cx.stop_propagation())
                .occlude()
                .on_action(move |_: &ViewerPrev, _window, cx| {
                    key_prev_entity.update(cx, |app, cx| app.step_media_viewer(false, cx));
                })
                .on_action(move |_: &ViewerNext, _window, cx| {
                    key_next_entity.update(cx, |app, cx| app.step_media_viewer(true, cx));
                })
                .size_full()
                .flex()
                .flex_col()
                .bg(parts::scrim(cx).opacity(0.92))
                .child(render_bar(
                    props.author,
                    when,
                    position,
                    props
                        .message
                        .media
                        .as_ref()
                        .is_some_and(|media| !media.data.is_empty() && !media.data_is_preview),
                    if props.in_selected_chat {
                        album_delete_options(&props.message, wacore::time::now_millis())
                    } else {
                        None
                    },
                    close_entity,
                    save_entity,
                    viewer.jid.clone(),
                    message_id.clone(),
                    metrics,
                    cx,
                ))
                .child(
                    div()
                        .flex_1()
                        .min_h(Pixels::ZERO)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(metrics.space_lg())
                        .px(metrics.space_xl())
                        .child(step_button(
                            "viewer-prev",
                            IconName::ChevronLeft,
                            crate::tr!(Previous),
                            can_step,
                            metrics,
                            cx,
                            move |cx| {
                                prev_entity.update(cx, |app, cx| app.step_media_viewer(false, cx));
                            },
                        ))
                        .child(
                            div()
                                .id("viewer-scrim")
                                .flex_1()
                                .min_w(Pixels::ZERO)
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .cursor_pointer()
                                .on_click(move |_, _window, cx| {
                                    scrim_entity.update(cx, |app, cx| {
                                        app.close_media_viewer(cx);
                                    });
                                })
                                .child(
                                    div()
                                        .id("viewer-frame")
                                        .flex()
                                        .max_w_full()
                                        .max_h_full()
                                        .on_click(|_, _window, cx| cx.stop_propagation())
                                        .child(render_frame(
                                            &message_id,
                                            props.image,
                                            props.frame,
                                            is_video,
                                            props.is_loading,
                                            viewport,
                                            caption.is_some(),
                                            metrics,
                                            cx,
                                        )),
                                ),
                        )
                        .child(step_button(
                            "viewer-next",
                            IconName::ChevronRight,
                            crate::tr!(Next),
                            can_step,
                            metrics,
                            cx,
                            move |cx| {
                                next_entity.update(cx, |app, cx| app.step_media_viewer(true, cx));
                            },
                        )),
                )
                .children(caption.map(|caption| {
                    div()
                        .id("viewer-caption")
                        .flex_shrink_0()
                        .max_h(metrics.text_secondary() * CAPTION_LINES)
                        .overflow_y_scroll()
                        .px(metrics.space_xxxl())
                        .py(metrics.space_xl())
                        .flex()
                        .justify_center()
                        .child(
                            div()
                                .max_w(metrics.reading_width())
                                .text_size(metrics.text_secondary())
                                .text_color(parts::on_scrim(cx))
                                .child(caption),
                        )
                }))
                .focus_trap("media-viewer-trap", focus_handle),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_bar(
    author: SharedString,
    when: SharedString,
    position: Option<SharedString>,
    can_save: bool,
    deletion: Option<DeleteOptions>,
    close_entity: Entity<WhatsAppApp>,
    save_entity: Entity<WhatsAppApp>,
    chat_jid: String,
    message_id: String,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let theme = cx.theme();

    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .px(metrics.space_xxl())
        .py(metrics.space_lg())
        .bg(theme.popover)
        .text_color(theme.popover_foreground)
        .border_b_1()
        .border_color(theme.border)
        .child(
            parts::detail_stack()
                .gap(metrics.space_xxs())
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.popover_foreground)
                        .child(author),
                )
                .child(
                    div()
                        .font_family(theme.mono_font_family.clone())
                        .text_size(metrics.text_meta())
                        .text_color(parts::subtle(cx))
                        .child(when),
                ),
        )
        .children(position.map(|position| {
            div()
                .flex_shrink_0()
                .px(metrics.space_md())
                .py(metrics.space_xxs())
                .rounded_full()
                .bg(theme.secondary)
                .border_1()
                .border_color(parts::border_subtle(cx))
                .font_family(theme.mono_font_family.clone())
                .text_size(metrics.text_meta())
                .text_color(theme.muted_foreground)
                .child(position)
        }))
        .children(deletion.map(|scopes| {
            let entity = close_entity.clone();
            let jid = chat_jid.clone();
            let id = message_id.clone();
            parts::icon_button(
                "viewer-delete",
                Icon::new(IconName::Delete),
                crate::tr!(More),
                metrics.icon_button(),
            )
            .rounded_full()
            .cursor_pointer()
            .dropdown_menu(move |mut menu, _, _| {
                for everyone in [true, false] {
                    if everyone && scopes == DeleteOptions::Local {
                        continue;
                    }
                    let entity = entity.clone();
                    let jid = jid.clone();
                    let id = id.clone();
                    let label = if everyone {
                        crate::tr!(DeleteForEveryone)
                    } else {
                        crate::tr!(DeleteForMe)
                    };
                    menu = menu.item(PopupMenuItem::new(label).on_click(move |_, _, cx| {
                        entity.update(cx, |app, cx| {
                            if app.media_viewer(cx).is_some_and(|viewer| {
                                viewer.jid == jid && viewer.current_id() == Some(id.as_str())
                            }) {
                                app.close_media_viewer(cx);
                                app.begin_message_delete(&jid, &id, everyone, cx);
                            }
                        });
                    }));
                }
                menu
            })
        }))
        .child(
            ActionButton::new("viewer-save")
                .ghost()
                .icon(IconName::ArrowDown)
                .disabled(!can_save)
                .tooltip(if can_save {
                    crate::tr!(SaveToDownloads)
                } else {
                    crate::tr!(NothingToSaveThisFileCouldNotBeRead)
                })
                .on_click(move |_, _window, cx| {
                    save_entity.update(cx, |app, cx| app.save_media(&chat_jid, &message_id, cx));
                }),
        )
        .child(
            ActionButton::new("viewer-close")
                .ghost()
                .icon(IconName::Close)
                .tooltip(crate::tr!(Close))
                .on_click(move |_, _window, cx| {
                    close_entity.update(cx, |app, cx| {
                        app.close_media_viewer(cx);
                    });
                }),
        )
}

#[allow(clippy::too_many_arguments)]
fn render_frame(
    message_id: &str,
    image: Option<RetainedImage>,
    frame: Option<Arc<RenderImage>>,
    is_video: bool,
    is_loading: bool,
    viewport: gpui::Size<Pixels>,
    has_caption: bool,
    metrics: Metrics,
    cx: &App,
) -> impl IntoElement + use<> {
    let chrome_w = f32::from(
        metrics.icon_button() * 2.0 + metrics.space_xl() * 2.0 + metrics.space_lg() * 2.0,
    );
    let caption_h = if has_caption {
        f32::from(metrics.text_secondary() * CAPTION_LINES + metrics.space_xl() * 2.0)
    } else {
        0.0
    };
    let chrome_h = f32::from(metrics.header_height() + metrics.space_xl() * 2.0) + caption_h;
    let avail_w = (f32::from(viewport.width) - chrome_w).max(160.0);
    let avail_h = (f32::from(viewport.height) - chrome_h).max(160.0);

    let fit_size = |nat_w: u32, nat_h: u32| -> (Pixels, Pixels) {
        let w = nat_w.max(1) as f32;
        let h = nat_h.max(1) as f32;
        let scale = (avail_w / w).min(avail_h / h);
        (Pixels::from(w * scale), Pixels::from(h * scale))
    };

    if let Some(frame) = frame {
        let size = frame.size(0);
        let (fit_w, fit_h) = fit_size(
            u32::try_from(size.width.0.max(1)).unwrap_or(1),
            u32::try_from(size.height.0.max(1)).unwrap_or(1),
        );
        return MediaFrame::new(
            SharedString::from(format!("viewer-video-{message_id}")),
            metrics,
        )
        .width(fit_w)
        .height(fit_h)
        .surface(SurfaceRole::Scrim)
        .radius(RadiusRole::Md)
        .already_settled(true)
        .child(
            img(crate::video::video_image(frame))
                .w(fit_w)
                .h(fit_h)
                .object_fit(gpui::ObjectFit::Contain)
                .rounded(metrics.radius_md()),
        )
        .into_any_element();
    }
    if let Some(image) = image {
        let (nat_w, nat_h) = image::ImageReader::new(std::io::Cursor::new(&image.bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
            .unwrap_or((1280, 720));
        let (fit_w, fit_h) = fit_size(nat_w, nat_h);
        return MediaFrame::new(
            SharedString::from(format!("viewer-img-{message_id}")),
            metrics,
        )
        .width(fit_w)
        .height(fit_h)
        .surface(SurfaceRole::Scrim)
        .radius(RadiusRole::Md)
        .already_settled(true)
        .child(
            img(image.source(false))
                .w(fit_w)
                .h(fit_h)
                .object_fit(gpui::ObjectFit::Contain)
                .rounded(metrics.radius_md()),
        )
        .into_any_element();
    }

    if is_loading {
        return div()
            .id("viewer-loading")
            .debug_selector(|| "viewer-loading".into())
            .flex()
            .flex_col()
            .items_center()
            .gap(metrics.space_lg())
            .child(
                Spinner::new()
                    .small()
                    .color(parts::on_scrim(cx).opacity(0.6)),
            )
            .child(
                div()
                    .text_size(metrics.text_secondary())
                    .text_color(parts::on_scrim(cx).opacity(0.6))
                    .child(crate::tr!(LoadingImage)),
            )
            .into_any_element();
    }

    div()
        .id("viewer-unavailable")
        .debug_selector(|| "viewer-unavailable".into())
        .flex()
        .flex_col()
        .items_center()
        .gap(metrics.space_lg())
        .child(
            Icon::new(if is_video {
                ProductIcon::Film
            } else {
                ProductIcon::Image
            })
            .size(metrics.icon())
            .text_color(parts::on_scrim(cx).opacity(0.6)),
        )
        .child(
            div()
                .text_size(metrics.text_secondary())
                .text_color(parts::on_scrim(cx).opacity(0.6))
                .child(crate::tr!(ThisFileCannotBeShownHere)),
        )
        .into_any_element()
}

fn step_button<F: Fn(&mut App) + 'static>(
    id: &'static str,
    icon: IconName,
    tooltip: &'static str,
    enabled: bool,
    metrics: Metrics,
    cx: &App,
    on_click: F,
) -> impl IntoElement + use<F> {
    div()
        .rounded_full()
        .bg(cx.theme().popover)
        .border_1()
        .border_color(cx.theme().border)
        .shadow_lg()
        .p(metrics.space_xxs())
        .child(
            ActionButton::new(id)
                .ghost()
                .icon(icon)
                .tooltip(tooltip)
                .disabled(!enabled)
                .on_click(move |_, _window, cx| on_click(cx)),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::{AlbumContent, MessageStatus, fixtures};

    #[test]
    fn album_viewer_offers_both_scopes_only_for_eligible_children() {
        let mut child = fixtures::outgoing("item", "photo");
        let now = child.timestamp.timestamp_millis();
        child.album = Some(AlbumContent {
            parent_album_id: Some("album".into()),
            expected_image_count: 0,
            expected_video_count: 0,
        });
        assert_eq!(album_delete_options(&child, now), None);
        child.status = MessageStatus::Sent;
        assert_eq!(album_delete_options(&child, now), Some(DeleteOptions::Both));
        assert_eq!(
            album_delete_options(&child, now + 3 * 86_400_000),
            Some(DeleteOptions::Local)
        );
        child.album.as_mut().unwrap().parent_album_id = None;
        assert_eq!(album_delete_options(&child, now), None);
        child.is_from_me = false;
        child.album.as_mut().unwrap().parent_album_id = Some("album".into());
        assert_eq!(album_delete_options(&child, now), None);
    }
}
