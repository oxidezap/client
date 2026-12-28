//! Media attachments inside a message bubble: images, stickers, video, audio, documents.

use std::io::Cursor;
use std::sync::Arc;

use gpui::StyledImage as _;
use gpui::{
    App, Entity, Image, InteractiveElement as _, IntoElement, ObjectFit, ParentElement as _,
    Pixels, RenderImage, SharedString, StatefulInteractiveElement as _, Styled as _, div, img,
    prelude::FluentBuilder as _,
};
use gpui_component::ActiveTheme as _;
use gpui_component::button::{Button, ButtonVariants as _};
use gpui_component::{Disableable as _, Icon, IconName};
use image::{AnimationDecoder as _, ImageDecoder as _};
use oxidezap_core::{DownloadableMedia, MediaType};

use crate::retained_image::{RetainedImage, blurred_preview_image};
use crate::state::WhatsAppApp;
use crate::theme::ActiveProductTheme as _;
use crate::ui::{MediaFrame, ProductIcon, RadiusRole, SurfaceRole, parts, sticker};
use crate::utils::{mime_to_image_format, scale_media_dimensions_in_bounds};
use crate::video::VideoPlayerState;

fn channel_dimensions(
    width: f32,
    height_limit: f32,
    natural: (u32, u32),
    metrics: crate::theme::Metrics,
) -> (f32, f32) {
    let aspect = natural.1.max(1) as f32 / natural.0.max(1) as f32;
    let height = (width * aspect)
        .max(metrics.rem_size() * 7.5)
        .min(height_limit);
    (width, height)
}

#[test]
fn channel_dimensions_never_expand_small_media_bounds() {
    for natural in [(100, 240), (300, 100), (0, 0)] {
        let (w, h) = channel_dimensions(75.0, 55.0, natural, crate::theme::Metrics::default());
        assert_eq!(w, 75.0);
        assert!(h <= 55.0);
    }
}

pub(super) struct MediaProps {
    pub chat_jid: SharedString,
    pub video_player_state: Option<VideoPlayerState>,
    pub video_frame: Option<Arc<RenderImage>>,
    pub decoded_image: Option<RetainedImage>,
    pub media_settled: bool,
    pub audio: Option<super::AudioProgress>,
    pub playback_speed: f32,
    pub listened: Option<&'static str>,
    pub is_downloading: bool,
    pub is_preparing: bool,
    pub saved_document_path: Option<std::path::PathBuf>,
    pub max_media_size: f32,
    pub max_media_height: f32,
    pub sticker_size: f32,
    pub fill_width: bool,
}

/// Resolve natural pixel dimensions for an image or video attachment from
/// metadata first, then header-only sniffing of cached/inline bytes.
pub(super) fn resolve_media_dimensions(
    media: &oxidezap_core::MediaContent,
    decoded: Option<&RetainedImage>,
    fallback: (u32, u32),
) -> (u32, u32) {
    if let (Some(w), Some(h)) = (media.width, media.height)
        && w > 0
        && h > 0
    {
        return (w, h);
    }
    let sniff = |bytes: &[u8]| {
        image::ImageReader::new(Cursor::new(bytes))
            .with_guessed_format()
            .ok()
            .and_then(|reader| reader.into_dimensions().ok())
            .filter(|&(w, h)| w > 0 && h > 0)
    };
    if let Some(cached) = decoded
        && let Some(dims) = sniff(&cached.bytes)
    {
        return dims;
    }
    if !media.data.is_empty()
        && let Some(dims) = sniff(&media.data)
    {
        return dims;
    }
    fallback
}

/// Animated translucent water-movement shimmer rendered over blurred media
/// previews while high-quality images, link previews, or videos load.
pub(super) fn render_water_blur_veil(id: SharedString, cx: &App) -> impl IntoElement + use<> {
    use gpui::{Animation, AnimationExt as _, relative};
    use std::time::Duration;

    let scrim = parts::scrim(cx);
    let sheen = parts::on_scrim(cx);

    div()
        .absolute()
        .inset_0()
        .overflow_hidden()
        .bg(scrim.opacity(0.18))
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(relative(0.55))
                .bg(sheen.opacity(0.16))
                .with_animation(
                    SharedString::from(format!("water-wave-a-{id}")),
                    Animation::new(Duration::from_millis(1650))
                        .repeat()
                        .with_easing(gpui::ease_in_out),
                    move |el, delta| el.left(relative(-0.6 + delta * 1.8)),
                ),
        )
        .child(
            div()
                .absolute()
                .top_0()
                .bottom_0()
                .w(relative(0.28))
                .bg(sheen.opacity(0.22))
                .with_animation(
                    SharedString::from(format!("water-wave-b-{id}")),
                    Animation::new(Duration::from_millis(1650))
                        .repeat()
                        .with_easing(gpui::ease_in_out),
                    move |el, delta| {
                        let shifted = (delta + 0.35).fract();
                        el.left(relative(-0.4 + shifted * 1.7))
                    },
                ),
        )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn render_media_content(
    el: gpui::Div,
    media_content: oxidezap_core::MediaContent,
    message_id: String,
    is_from_me: bool,
    is_playing: bool,
    entity: Entity<WhatsAppApp>,
    props: MediaProps,
    cx: &App,
) -> gpui::Div {
    let MediaProps {
        chat_jid,
        video_player_state,
        video_frame,
        decoded_image,
        media_settled,
        audio,
        playback_speed,
        listened,
        is_downloading,
        is_preparing,
        saved_document_path,
        max_media_size,
        max_media_height,
        sticker_size,
        fill_width,
    } = props;
    let metrics = cx.product().metrics;

    match media_content.media_type {
        MediaType::Image => {
            let (nat_w, nat_h) =
                resolve_media_dimensions(&media_content, decoded_image.as_ref(), (300, 225));
            let (display_w, display_h) = if fill_width {
                channel_dimensions(
                    max_media_size,
                    max_media_height,
                    (nat_w, nat_h),
                    cx.product().metrics,
                )
            } else {
                scale_media_dimensions_in_bounds(nat_w, nat_h, max_media_size, max_media_height)
            };
            let img_fit = ObjectFit::Contain;
            let w_px = Pixels::from(display_w);
            let h_px = Pixels::from(display_h);
            let max_w_px = Pixels::from(max_media_size);
            let max_h_px = Pixels::from(max_media_height);

            if let Some(format) = still_image_format(&media_content) {
                let is_preview =
                    media_content.data_is_preview && !media_content.data_is_server_preview;
                let preview_bytes = is_preview.then(|| media_content.data.clone());
                let image = if is_preview
                    && let Some(blurred) = preview_bytes
                        .as_deref()
                        .and_then(|b| blurred_preview_image(b))
                {
                    img(blurred)
                        .w(w_px)
                        .h(h_px)
                        .max_w(max_w_px)
                        .max_h(max_h_px)
                        .object_fit(ObjectFit::Cover)
                        .rounded(metrics.radius_sm())
                        .into_any_element()
                } else {
                    match decoded_image.clone() {
                        Some(cached) if !is_preview && is_webp_bytes(&media_content.data) => {
                            let webp_id = SharedString::from(format!("webp-img-{message_id}"));
                            div()
                                .w(w_px)
                                .h(h_px)
                                .max_w(max_w_px)
                                .max_h(max_h_px)
                                .overflow_hidden()
                                .rounded(metrics.radius_sm())
                                .child(sticker(webp_id, cached))
                                .into_any_element()
                        }
                        Some(cached) => MediaFrame::new(
                            SharedString::from(format!("media-reveal-img-{message_id}")),
                            metrics,
                        )
                        .already_settled(media_settled)
                        .width(w_px)
                        .height(h_px)
                        .radius(RadiusRole::Sm)
                        .child(
                            img(cached.source(false))
                                .w(w_px)
                                .h(h_px)
                                .max_w(max_w_px)
                                .max_h(max_h_px)
                                .object_fit(img_fit)
                                .rounded(metrics.radius_sm()),
                        )
                        .into_any_element(),
                        None => render_image_from_bytes(
                            media_content.data,
                            format,
                            w_px,
                            h_px,
                            metrics.radius_lg(),
                            true,
                        )
                        .max_w(max_w_px)
                        .max_h(max_h_px)
                        .into_any_element(),
                    }
                };
                if is_preview && let Some(dl) = media_content.downloadable.clone() {
                    let preview_id: SharedString = format!("img-preview-{}", message_id).into();
                    let hide_dl_icon = fill_width || is_downloading;
                    let scrim = parts::scrim(cx);
                    let on_scrim = parts::on_scrim(cx);
                    let veil_id = SharedString::from(format!("img-{message_id}"));
                    el.child(
                        div()
                            .id(preview_id)
                            .relative()
                            .w(w_px)
                            .h(h_px)
                            .max_w(max_w_px)
                            .max_h(max_h_px)
                            .overflow_hidden()
                            .rounded(metrics.radius_sm())
                            .when(!is_downloading, |d| d.cursor_pointer())
                            .on_click(move |_, _window, cx| {
                                let msg_id = message_id.clone();
                                let dl = dl.clone();
                                entity.update(cx, |app, cx| {
                                    app.download_image(chat_jid.to_string(), msg_id, dl, cx);
                                });
                            })
                            .child(image)
                            .child(if hide_dl_icon {
                                render_water_blur_veil(veil_id, cx).into_any_element()
                            } else {
                                div()
                                    .absolute()
                                    .inset_0()
                                    .bg(scrim.opacity(0.28))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(
                                        div()
                                            .size(metrics.icon_button())
                                            .rounded_full()
                                            .bg(scrim.opacity(0.62))
                                            .flex()
                                            .items_center()
                                            .justify_center()
                                            .child(
                                                Icon::new(IconName::ArrowDown)
                                                    .size(metrics.icon())
                                                    .text_color(on_scrim),
                                            ),
                                    )
                                    .into_any_element()
                            }),
                    )
                } else {
                    let open_id: SharedString = format!("img-open-{message_id}").into();
                    el.child(
                        div()
                            .id(open_id)
                            .cursor_pointer()
                            .on_click(move |_, window, cx| {
                                let msg_id = message_id.clone();
                                entity.update(cx, |app, cx| {
                                    app.open_media_viewer(&msg_id, window, cx)
                                });
                            })
                            .child(image),
                    )
                }
            } else if let Some(dl) = media_content.downloadable.clone() {
                el.child(render_download_placeholder(
                    "img-dl",
                    crate::tr!(ImageTapToDownload),
                    chat_jid,
                    message_id,
                    dl,
                    entity,
                    is_downloading,
                    w_px,
                    h_px,
                    cx,
                ))
            } else {
                el.child(render_media_placeholder(crate::tr!(Image), w_px, h_px, cx))
            }
        }
        MediaType::Sticker => {
            let side = Pixels::from(sticker_size);

            if media_content.data_is_preview
                && let Some(format) = still_image_format(&media_content)
                && let Some(dl) = media_content.downloadable.clone()
            {
                let image = match decoded_image {
                    Some(cached) => img(cached.source(false))
                        .w(side)
                        .h(side)
                        .aspect_square()
                        .when(cfg!(test), |image| {
                            image.debug_selector(|| "sticker-image".into())
                        })
                        .object_fit(ObjectFit::Contain),
                    None => render_image_from_bytes(
                        media_content.data,
                        format,
                        side,
                        side,
                        metrics.radius_lg(),
                        false,
                    )
                    .aspect_square()
                    .when(cfg!(test), |image| {
                        image.debug_selector(|| "sticker-image".into())
                    }),
                };
                let preview_id: SharedString = format!("sticker-preview-{}", message_id).into();
                el.child(
                    div()
                        .id(preview_id)
                        .cursor_pointer()
                        .on_click(move |_, _window, cx| {
                            let msg_id = message_id.clone();
                            let dl = dl.clone();
                            entity.update(cx, |app, cx| {
                                app.download_image(chat_jid.to_string(), msg_id, dl, cx);
                            });
                        })
                        .child(image),
                )
            } else {
                match (sticker_render_kind(&media_content), decoded_image) {
                    (Some(_kind), Some(cached_image)) => {
                        let sticker_id: SharedString = format!("sticker-{}", message_id).into();
                        let image = div()
                            .w(side)
                            .h(side)
                            .aspect_square()
                            .when(cfg!(test), |image| {
                                image.debug_selector(|| "sticker-image".into())
                            })
                            .child(sticker(sticker_id, cached_image));
                        el.child(image)
                    }
                    (_, cached_image) => {
                        if media_content.downloadable.is_none()
                            && let Some(format) = still_image_format(&media_content)
                            && format != gpui::ImageFormat::Webp
                        {
                            el.child(match cached_image {
                                Some(cached) => img(cached.source(false))
                                    .w(side)
                                    .h(side)
                                    .aspect_square()
                                    .when(cfg!(test), |image| {
                                        image.debug_selector(|| "sticker-image".into())
                                    })
                                    .object_fit(ObjectFit::Contain)
                                    .into_any_element(),
                                None => render_image_from_bytes(
                                    media_content.data,
                                    format,
                                    side,
                                    side,
                                    metrics.radius_lg(),
                                    false,
                                )
                                .aspect_square()
                                .when(cfg!(test), |image| {
                                    image.debug_selector(|| "sticker-image".into())
                                })
                                .into_any_element(),
                            })
                        } else if let Some(dl) = media_content.downloadable.clone() {
                            el.child(render_download_placeholder(
                                "sticker-dl",
                                crate::tr!(StickerTapToDownload),
                                chat_jid,
                                message_id,
                                dl,
                                entity,
                                is_downloading,
                                side,
                                side,
                                cx,
                            ))
                        } else {
                            el.child(render_media_placeholder(
                                crate::tr!(Sticker),
                                side,
                                side,
                                cx,
                            ))
                        }
                    }
                }
            }
        }
        MediaType::Video => el.child(render_video_player(
            media_content,
            chat_jid,
            message_id,
            entity,
            VideoProps {
                state: video_player_state,
                frame: video_frame,
                poster: decoded_image,
                settled: media_settled,
            },
            max_media_size,
            max_media_height,
            fill_width,
            cx,
        )),
        MediaType::Audio => el.child(super::audio::render_audio_player(
            media_content,
            message_id,
            is_from_me,
            listened,
            is_playing,
            audio,
            playback_speed,
            is_downloading,
            is_preparing,
            entity,
            cx,
        )),
        MediaType::Document => el.child(render_document_placeholder(
            media_content,
            message_id,
            entity,
            is_downloading,
            saved_document_path,
            cx,
        )),
    }
}

#[allow(clippy::too_many_arguments)]
fn render_download_placeholder(
    id_prefix: &str,
    label: &'static str,
    chat_jid: SharedString,
    message_id: String,
    dl: DownloadableMedia,
    entity: Entity<WhatsAppApp>,
    is_downloading: bool,
    width: Pixels,
    height: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let placeholder_id: SharedString = format!("{id_prefix}-{message_id}").into();
    let size = dl.file_length;

    div()
        .id(placeholder_id)
        .w(width)
        .h(height)
        .overflow_hidden()
        .px(metrics.space_md())
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .rounded(metrics.radius_lg())
        .flex()
        .flex_col()
        .justify_center()
        .items_center()
        .gap(metrics.space_md())
        .when(!is_downloading, |el| el.cursor_pointer())
        .map(|el| {
            if is_downloading {
                el.child(
                    Icon::new(IconName::LoaderCircle)
                        .size(metrics.icon())
                        .text_color(cx.theme().primary),
                )
                .child(
                    div()
                        .text_size(metrics.text_small())
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(Downloading)),
                )
            } else {
                el.child(
                    div()
                        .size(metrics.icon_button())
                        .rounded_full()
                        .bg(cx.theme().background.opacity(0.65))
                        .border_1()
                        .border_color(parts::border_subtle(cx))
                        .flex()
                        .items_center()
                        .justify_center()
                        .child(
                            Icon::new(IconName::ArrowDown)
                                .size(metrics.icon())
                                .text_color(cx.theme().foreground),
                        ),
                )
                .child(
                    div()
                        .w_full()
                        .min_w(Pixels::ZERO)
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(metrics.space_xxs())
                        .child(
                            div()
                                .w_full()
                                .min_w(Pixels::ZERO)
                                .text_center()
                                .text_size(metrics.text_small())
                                .text_color(cx.theme().muted_foreground)
                                .child(label),
                        )
                        .children(format_bytes(size).map(|size| {
                            div()
                                .font_family(cx.theme().mono_font_family.clone())
                                .text_size(metrics.text_micro())
                                .text_color(parts::subtle(cx))
                                .child(size)
                        })),
                )
            }
        })
        .when(!is_downloading, |el| {
            el.on_click(move |_, _window, cx| {
                let msg_id = message_id.clone();
                let dl = dl.clone();
                entity.update(cx, |app, cx| {
                    app.download_image(chat_jid.to_string(), msg_id, dl, cx);
                });
            })
        })
}

fn render_media_placeholder(
    text: &'static str,
    width: Pixels,
    height: Pixels,
    cx: &App,
) -> impl IntoElement + use<> {
    div()
        .w(width)
        .h(height)
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .rounded(cx.product().metrics.radius_lg())
        .flex()
        .justify_center()
        .items_center()
        .child(
            div()
                .text_size(cx.product().metrics.text_small())
                .text_color(cx.theme().muted_foreground)
                .child(text),
        )
}

fn render_video_frame(frame: Arc<RenderImage>, width: Pixels, height: Pixels) -> gpui::AnyElement {
    div()
        .w_full()
        .h_full()
        .child(
            img(crate::video::video_image(frame))
                .w(width)
                .h(height)
                .object_fit(ObjectFit::Contain),
        )
        .into_any_element()
}

fn still_image_format(media: &oxidezap_core::MediaContent) -> Option<gpui::ImageFormat> {
    media
        .has_still_image()
        .then(|| mime_to_image_format(&media.mime_type))
        .flatten()
}

/// Decodes a static or animated WebP sticker payload into BGRA frames for GPUI.
pub fn decode_sticker(bytes: &[u8]) -> image::ImageResult<Arc<RenderImage>> {
    let mut decoder = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes))?;
    let frames: smallvec::SmallVec<[_; 1]> = if decoder.has_animation() {
        let _ = decoder.set_background_color(image::Rgba([0, 0, 0, 0]));
        decoder.into_frames().collect::<image::ImageResult<_>>()?
    } else {
        let image = image::DynamicImage::from_decoder(decoder)?.into_rgba8();
        smallvec::smallvec![image::Frame::new(image)]
    };
    let frames: smallvec::SmallVec<[_; 1]> = frames
        .into_iter()
        .map(|mut frame| {
            for pixel in frame.buffer_mut().as_chunks_mut::<4>().0 {
                pixel.swap(0, 2);
            }
            frame
        })
        .collect();
    Ok(Arc::new(RenderImage::new(frames)))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum StickerRenderKind {
    Static,
    Animated,
}

fn is_webp_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

fn sticker_render_kind(media: &oxidezap_core::MediaContent) -> Option<StickerRenderKind> {
    if media.data.is_empty()
        || (mime_to_image_format(&media.mime_type) != Some(gpui::ImageFormat::Webp)
            && !is_webp_bytes(&media.data))
    {
        return None;
    }

    Some(if media.is_animated {
        StickerRenderKind::Animated
    } else {
        StickerRenderKind::Static
    })
}

#[allow(dead_code)]
pub(crate) fn sticker_payload_is_valid(media: &oxidezap_core::MediaContent) -> bool {
    !media.data.is_empty()
        && mime_to_image_format(&media.mime_type) == Some(gpui::ImageFormat::Webp)
        && valid_webp_payload(media.data.as_slice())
}

#[allow(dead_code)]
fn valid_webp_payload(bytes: &[u8]) -> bool {
    let Ok(decoder) = image::codecs::webp::WebPDecoder::new(Cursor::new(bytes)) else {
        return false;
    };
    let (width, height) = decoder.dimensions();
    let Some(decoded_bytes) = u64::from(width)
        .checked_mul(u64::from(height))
        .and_then(|pixels| pixels.checked_mul(4))
    else {
        return false;
    };
    if decoded_bytes > oxidezap_core::DECODED_IMAGE_BUDGET_BYTES {
        return false;
    }
    if decoder.has_animation() {
        let mut frames = decoder.into_frames();
        const MAX_STICKER_FRAMES: usize = 256;
        const MAX_STICKER_VALIDATION_BYTES: usize = 128 * 1024 * 1024;
        let mut decoded_bytes = 0usize;
        for frame_number in 0..=MAX_STICKER_FRAMES {
            let Some(frame) = frames.next() else {
                return frame_number > 0;
            };
            let Ok(frame) = frame else {
                return false;
            };
            let Some(total) = decoded_bytes.checked_add(frame.buffer().len()) else {
                return false;
            };
            if total > MAX_STICKER_VALIDATION_BYTES {
                return false;
            }
            decoded_bytes = total;
        }
        false
    } else {
        let Ok(byte_count) = usize::try_from(decoder.total_bytes()) else {
            return false;
        };
        let mut decoded = vec![0; byte_count];
        decoder.read_image(&mut decoded).is_ok()
    }
}

fn render_image_from_bytes(
    data: Arc<Vec<u8>>,
    format: gpui::ImageFormat,
    width: Pixels,
    height: Pixels,
    radius: Pixels,
    rounded: bool,
) -> gpui::Img {
    let image_data = Arc::unwrap_or_clone(data);
    let image = Image::from_bytes(format, image_data);

    let img_el = img(RetainedImage::new(image).source(false))
        .w(width)
        .h(height)
        .object_fit(ObjectFit::Contain);

    if rounded {
        img_el.rounded(radius)
    } else {
        img_el
    }
}

fn render_document_placeholder(
    media_content: oxidezap_core::MediaContent,
    message_id: String,
    entity: Entity<WhatsAppApp>,
    is_downloading: bool,
    saved_document_path: Option<std::path::PathBuf>,
    cx: &App,
) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    let name = media_content
        .file_name
        .clone()
        .unwrap_or_else(|| crate::tr!(Document).to_string());
    let extension = extension_of(&name);
    let size = media_content
        .downloadable
        .as_ref()
        .and_then(|dl| format_bytes(dl.file_length));
    let detail = match (&extension, &size) {
        (Some(ext), Some(size)) => format!("{ext} · {size}"),
        (Some(ext), None) => ext.clone(),
        (None, Some(size)) => size.clone(),
        (None, None) => crate::tr!(Document).to_string(),
    };

    let row = div()
        .flex()
        .items_center()
        .gap(metrics.space_lg())
        .p(metrics.space_md())
        .rounded(metrics.radius_md())
        .bg(cx.theme().secondary)
        .border_1()
        .border_color(parts::border_subtle(cx))
        .child(
            div()
                .flex_shrink_0()
                .size(metrics.avatar_header())
                .rounded(metrics.radius_sm())
                .bg(cx.theme().background)
                .flex()
                .items_center()
                .justify_center()
                .map(|el| match &extension {
                    Some(ext) if ext.len() <= 4 => el
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(cx.theme().muted_foreground)
                        .child(ext.clone()),
                    _ => el.child(
                        Icon::new(ProductIcon::FileText)
                            .size(metrics.icon_small())
                            .text_color(cx.theme().muted_foreground),
                    ),
                }),
        )
        .child(
            parts::detail_stack()
                .child(
                    parts::one_line()
                        .text_size(metrics.text_secondary())
                        .text_color(cx.theme().foreground)
                        .child(name.clone()),
                )
                .child(
                    div()
                        .font_family(cx.theme().mono_font_family.clone())
                        .text_size(metrics.text_micro())
                        .text_color(parts::subtle(cx))
                        .child(if is_downloading {
                            crate::tr!(Saving).to_string()
                        } else {
                            detail
                        }),
                ),
        );

    match media_content.downloadable {
        Some(dl) => {
            let file_name = media_content
                .file_name
                .unwrap_or_else(|| "document".to_string());
            let save_entity = entity.clone();
            let save_id = message_id.clone();
            let row = row.child(
                parts::icon_button(
                    SharedString::from(format!("save-{message_id}")),
                    Icon::new(IconName::ArrowDown).size(metrics.icon_small()),
                    crate::tr!(SaveToDownloads),
                    metrics.icon_button(),
                )
                .disabled(is_downloading)
                .when(!is_downloading, |button| button.cursor_pointer())
                .on_click(move |_, _window, cx| {
                    let msg_id = save_id.clone();
                    let name = file_name.clone();
                    let dl = dl.clone();
                    save_entity.update(cx, |app, cx| {
                        app.download_document(msg_id, name, dl, cx);
                    });
                }),
            );
            let row = if crate::platform::download::SUPPORTS_SAVED_FILE_ACTIONS {
                if saved_document_path.is_some() {
                    let id = message_id.clone();
                    let open_entity = entity.clone();
                    let open = parts::icon_button(
                        SharedString::from(format!("open-{id}")),
                        Icon::new(IconName::ArrowRight).size(metrics.icon_small()),
                        crate::tr!(Open),
                        metrics.icon_button(),
                    )
                    .cursor_pointer()
                    .on_click({
                        let id = id.clone();
                        move |_, _, cx| {
                            let id = id.clone();
                            open_entity.update(cx, |app, cx| app.open_saved_document(&id, cx));
                        }
                    });
                    let reveal = parts::icon_button(
                        SharedString::from(format!("reveal-{id}")),
                        Icon::new(IconName::Folder).size(metrics.icon_small()),
                        crate::tr!(ShowInFolder),
                        metrics.icon_button(),
                    )
                    .cursor_pointer()
                    .on_click(move |_, _, cx| {
                        let id = id.clone();
                        entity.update(cx, |app, cx| app.reveal_saved_document(&id, cx));
                    });
                    row.child(open).child(reveal)
                } else {
                    row
                }
            } else {
                row
            };
            row.into_any_element()
        }
        None => row.into_any_element(),
    }
}

fn extension_of(name: &str) -> Option<String> {
    let ext = name.rsplit_once('.')?.1;
    let plausible =
        !ext.is_empty() && ext.len() <= 4 && ext.chars().all(|c| c.is_ascii_alphanumeric());
    plausible.then(|| ext.to_ascii_uppercase())
}

fn format_bytes(bytes: u64) -> Option<String> {
    if bytes == 0 {
        return None;
    }
    const UNITS: [&str; 4] = ["B", "KB", "MB", "GB"];

    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    Some(if unit == 0 || value >= 100.0 {
        format!("{:.0} {}", value, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    })
}

struct VideoProps {
    state: Option<VideoPlayerState>,
    frame: Option<Arc<RenderImage>>,
    poster: Option<RetainedImage>,
    settled: bool,
}

#[allow(clippy::too_many_arguments)]
fn render_video_player(
    media_content: oxidezap_core::MediaContent,
    chat_jid: SharedString,
    message_id: String,
    entity: Entity<WhatsAppApp>,
    video: VideoProps,
    max_media_size: f32,
    max_media_height: f32,
    fill_width: bool,
    cx: &App,
) -> impl IntoElement + use<> {
    let VideoProps {
        state: video_player_state,
        frame: video_frame,
        poster,
        settled,
    } = video;
    let (nat_w, nat_h) = resolve_media_dimensions(&media_content, poster.as_ref(), (300, 200));
    let (display_w, display_h) = if fill_width {
        channel_dimensions(
            max_media_size,
            max_media_height,
            (nat_w, nat_h),
            cx.product().metrics,
        )
    } else {
        scale_media_dimensions_in_bounds(nat_w, nat_h, max_media_size, max_media_height)
    };
    let w_px = Pixels::from(display_w);
    let h_px = Pixels::from(display_h);

    let button_id: SharedString = format!("video-{}", message_id).into();
    let state = video_player_state.unwrap_or(VideoPlayerState::Idle);
    let downloadable = media_content.downloadable.clone();
    let can_download = media_content.can_download();
    let is_playing = state.is_playing();
    let is_paused = state.is_paused();
    let is_loading = state.is_loading();
    let is_error = state.is_error();
    let scrim = parts::scrim(cx);
    let on_scrim = parts::on_scrim(cx);
    let metrics = cx.product().metrics;

    MediaFrame::new(
        SharedString::from(format!("media-reveal-vid-{message_id}")),
        metrics,
    )
    .already_settled(settled)
    .width(w_px)
    .height(h_px)
    .radius(RadiusRole::Sm)
    .surface(SurfaceRole::Secondary)
    .child(
        if let Some(frame) = video_frame.clone().filter(|_| is_playing || is_paused) {
            render_video_frame(frame, w_px, h_px)
        } else if media_content.data_is_preview
            && !media_content.data.is_empty()
            && let Some(blurred) = blurred_preview_image(&media_content.data)
        {
            div()
                .w_full()
                .h_full()
                .child(
                    img(blurred)
                        .w(w_px)
                        .h(h_px)
                        .object_fit(ObjectFit::Cover)
                        .rounded(metrics.radius_lg()),
                )
                .into_any_element()
        } else if let Some(cached) = poster {
            div()
                .w_full()
                .h_full()
                .child(
                    img(cached.source(false))
                        .w(w_px)
                        .h(h_px)
                        .object_fit(ObjectFit::Contain)
                        .rounded(metrics.radius_lg()),
                )
                .into_any_element()
        } else if let Some(format) = still_image_format(&media_content) {
            div()
                .w_full()
                .h_full()
                .child(render_image_from_bytes(
                    media_content.data,
                    format,
                    w_px,
                    h_px,
                    metrics.radius_lg(),
                    false,
                ))
                .into_any_element()
        } else if let Some(frame) = video_frame {
            render_video_frame(frame, w_px, h_px)
        } else {
            div()
                .w_full()
                .h_full()
                .bg(cx.theme().list_active)
                .flex()
                .justify_center()
                .items_center()
                .child(
                    div()
                        .text_color(cx.theme().muted_foreground)
                        .child(crate::tr!(VideoText)),
                )
                .into_any_element()
        },
    )
    .child(
        if is_loading
            || (fill_width
                && media_content.data_is_preview
                && !media_content.data_is_server_preview
                && !is_playing)
        {
            // Water-movement blur reveal: no download/hourglass icon.
            let dl_click = downloadable.clone();
            let vid_id = message_id.clone();
            let vid_chat = chat_jid.clone();
            let veil_id = SharedString::from(format!("vid-{message_id}"));
            let click_entity = entity;
            div()
                .id(button_id)
                .absolute()
                .inset_0()
                .when(!is_loading && can_download, |d| d.cursor_pointer())
                .when(!is_loading && can_download, |d| {
                    d.on_click(move |_, _window, cx| {
                        if let Some(dl) = dl_click.clone() {
                            let msg_id = vid_id.clone();
                            let chat_id = vid_chat.to_string();
                            click_entity.update(cx, |app, cx| {
                                app.toggle_video(chat_id, msg_id, dl, cx);
                            });
                        }
                    })
                })
                .child(render_water_blur_veil(veil_id, cx))
                .into_any_element()
        } else {
            div()
                .absolute()
                .inset_0()
                .flex()
                .justify_center()
                .items_center()
                .bg(scrim.opacity(0.4))
                .when(is_playing, |el| el.bg(scrim.opacity(0.)))
                .child(if is_error {
                    div()
                        .size(metrics.media_control())
                        .rounded_full()
                        .bg(cx.theme().danger.opacity(0.65))
                        .flex()
                        .justify_center()
                        .items_center()
                        .child(
                            Button::new(button_id)
                                .icon(
                                    Icon::new(IconName::Redo)
                                        .text_color(on_scrim)
                                        .size(metrics.icon_media()),
                                )
                                .ghost()
                                .disabled(downloadable.is_none())
                                .when(downloadable.is_some(), |button| button.cursor_pointer())
                                .on_click({
                                    let downloadable = downloadable.clone();
                                    let chat_jid = chat_jid.clone();
                                    move |_, _window, cx| {
                                        if let Some(dl) = downloadable.clone() {
                                            let msg_id = message_id.clone();
                                            let chat_id = chat_jid.to_string();
                                            entity.update(cx, |app, cx| {
                                                app.toggle_video(chat_id, msg_id, dl, cx);
                                            });
                                        }
                                    }
                                }),
                        )
                        .into_any_element()
                } else if !is_playing {
                    Button::new(button_id)
                        .icon(
                            Icon::default()
                                .path("icons/play.svg")
                                .text_color(on_scrim)
                                .size(metrics.icon_media_large()),
                        )
                        .ghost()
                        .disabled(!can_download)
                        .when(can_download, |button| button.cursor_pointer())
                        .on_click({
                            let downloadable = downloadable.clone();
                            let chat_jid = chat_jid.clone();
                            move |_, _window, cx| {
                                if let Some(dl) = downloadable.clone() {
                                    let msg_id = message_id.clone();
                                    let chat_id = chat_jid.to_string();
                                    entity.update(cx, |app, cx| {
                                        app.toggle_video(chat_id, msg_id, dl, cx);
                                    });
                                }
                            }
                        })
                        .into_any_element()
                } else {
                    Button::new(button_id)
                        .icon(
                            Icon::default()
                                .path("icons/pause.svg")
                                .text_color(on_scrim.opacity(0.6))
                                .size(metrics.icon_media_playing()),
                        )
                        .ghost()
                        .cursor_pointer()
                        .on_click({
                            let downloadable = downloadable.clone();
                            let chat_jid = chat_jid.clone();
                            move |_, _window, cx| {
                                if let Some(dl) = downloadable.clone() {
                                    let msg_id = message_id.clone();
                                    let chat_id = chat_jid.to_string();
                                    entity.update(cx, |app, cx| {
                                        app.toggle_video(chat_id, msg_id, dl, cx);
                                    });
                                }
                            }
                        })
                        .into_any_element()
                })
                .into_any_element()
        },
    )
}
