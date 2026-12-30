use super::*;
use crate::widgets::Spinner;
use oxidezap_core::{ChatMessage, ViewOnceKind};

pub(super) enum Reveal {
    Loading { _task: Task<()> },
    Text(SharedString),
    Photo(std::sync::Arc<gpui::RenderImage>),
    Video,
    Audio,
    Failed(&'static str),
}

impl Drop for Reveal {
    fn drop(&mut self) {
        if let Self::Photo(image) = self {
            crate::utils::queue_gpu_drop(image.clone());
        }
    }
}

pub(super) fn icon(color: gpui::Hsla, cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    div()
        .size(metrics.icon_button())
        .flex_shrink_0()
        .rounded_full()
        .border_1()
        .border_dashed()
        .border_color(color)
        .flex()
        .items_center()
        .justify_center()
        .text_color(color)
        .text_size(metrics.text_small())
        .font_weight(FontWeight::BOLD)
        .child("1")
}

pub(super) fn badge(cx: &App) -> impl IntoElement + use<> {
    let metrics = cx.product().metrics;
    div()
        .flex()
        .items_center()
        .gap(metrics.space_sm())
        .text_color(cx.theme().foreground)
        .text_size(metrics.text_small())
        .child(icon(cx.theme().primary, cx))
        .child(crate::tr!(ViewOnce))
}

pub(super) fn document_text(bytes: &[u8]) -> Option<String> {
    // Never feed an arbitrary binary attachment or an unbounded line to text layout.
    if bytes.len() > 1024 * 1024 || bytes.contains(&0) || bytes.starts_with(b"%PDF-") {
        return None;
    }
    std::str::from_utf8(bytes)
        .ok()
        .filter(|text| !text.is_empty())
        .map(str::to_owned)
}

fn reveal_body(
    kind: ViewOnceKind,
    bytes: &[u8],
    preview: Option<&[u8]>,
) -> (Option<std::sync::Arc<gpui::RenderImage>>, Option<String>) {
    let image = crate::utils::original_photo(bytes);
    if image.is_some() || kind != ViewOnceKind::Document {
        return (image, None);
    }
    if let Some(text) = document_text(bytes) {
        return (None, Some(text));
    }
    (preview.and_then(crate::utils::original_photo), None)
}

impl ChatView {
    pub(super) fn open_view_once(
        &mut self,
        row: &ChatMessage,
        kind: ViewOnceKind,
        cx: &mut Context<Self>,
    ) {
        match kind {
            ViewOnceKind::Text => {
                self.reveal = Some(Reveal::Text(row.content.clone().into()));
                return;
            }
            ViewOnceKind::Audio => {
                self.reveal = Some(Reveal::Audio);
                self.play_message_audio(row.id.clone(), false, cx);
                return;
            }
            ViewOnceKind::Video => self.audio_player.unlock(),
            _ => {}
        }
        let Some(media) = &row.media else {
            self.reveal = Some(Reveal::Failed(crate::tr!(ViewOnceMissing)));
            return;
        };
        let inline = (!media.data_is_preview && !media.data.is_empty()).then(|| media.data.clone());
        let client = stores::session(cx).read(cx).client_arc();
        let read = if inline.is_none() && !media.data_is_preview {
            media.cache_key.as_deref().and_then(|key| {
                Some(
                    client
                        .as_ref()?
                        .media_cache()
                        .read_deferred(key, crate::hooks::media_queue::MAX_VIDEO_BYTES),
                )
            })
        } else {
            None
        };
        let preview =
            (kind == ViewOnceKind::Document && media.data_is_preview).then(|| media.data.clone());
        let download = media.downloadable.clone();
        let seq = self.media_viewer_seq;
        let task = cx.spawn(async move |this, cx| {
            let bytes = if let Some(bytes) = inline {
                Some(bytes)
            } else if let Some(rx) = read
                && let Ok(Ok(bytes)) = rx.await
            {
                Some(bytes)
            } else if let (Some(client), Some(dl)) = (client, download) {
                client
                    .download_downloadable_media(dl)
                    .await
                    .ok()
                    .and_then(Result::ok)
            } else {
                None
            };
            let mut video = None;
            let reveal = match bytes {
                None => Reveal::Failed(crate::tr!(ViewOnceRetry)),
                Some(bytes) if kind == ViewOnceKind::Video => {
                    match crate::video::build_decoder(cx, bytes).await {
                        Ok(decoder) => {
                            video = Some(decoder);
                            Reveal::Video
                        }
                        Err(_) => Reveal::Failed(crate::tr!(ViewOnceVideoError)),
                    }
                }
                Some(bytes) => {
                    let (image, text) = cx
                        .background_spawn(async move {
                            reveal_body(kind, &bytes, preview.as_deref().map(Vec::as_slice))
                        })
                        .await;
                    if let Some(image) = image {
                        Reveal::Photo(image)
                    } else if let Some(text) = text {
                        Reveal::Text(text.into())
                    } else {
                        Reveal::Failed(crate::tr!(ViewOncePhoneFile))
                    }
                }
            };
            let _ = this.update(cx, |view, cx| {
                if view.media_viewer_seq != seq
                    || !matches!(view.reveal, Some(Reveal::Loading { .. }))
                {
                    return;
                }
                view.reveal = Some(reveal);
                if let Some(mut decoder) = video {
                    if let Some(audio) = decoder.take_audio() {
                        view.video_player.set_audio(audio);
                    }
                    view.video_player.load(decoder);
                    view.video_loaded(cx);
                }
                cx.notify();
            });
        });
        self.reveal = Some(Reveal::Loading { _task: task });
    }

    pub(super) fn render_reveal_modal(
        &self,
        window: &Window,
        cx: &Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let theme = cx.theme();
        let metrics = cx.product().metrics;
        let body = match self.reveal.as_ref()? {
            Reveal::Photo(_) | Reveal::Video => return None,
            Reveal::Loading { .. } => Spinner::new("once-loading")
                .size(metrics.icon_button())
                .into_any_element(),
            Reveal::Failed(error) => div()
                .text_color(theme.danger)
                .child(*error)
                .into_any_element(),
            Reveal::Text(text) => div()
                .id("once-body")
                .max_h(window.viewport_size().height * 0.65)
                .overflow_y_scroll()
                .child(text.clone())
                .into_any_element(),
            Reveal::Audio => {
                let active = self.audio_player.is_active();
                let loading = self.voice_downloading_id.is_some() || self.audio_player.is_loading();
                let view = cx.entity();
                let elapsed =
                    bubble::format_media_duration(self.audio_player.elapsed_secs() as u32);
                let total = bubble::format_media_duration(self.audio_player.total_secs() as u32);
                div()
                    .flex()
                    .items_center()
                    .gap(metrics.space_md())
                    .when(loading, |el| {
                        el.child(Spinner::new("once-audio-loading").size(metrics.icon_button()))
                    })
                    .when(!loading && self.voice_msg_id.is_some(), |el| {
                        el.child(
                            IconButton::new(
                                "once-audio-play",
                                if active {
                                    IconName::Pause
                                } else {
                                    IconName::Play
                                },
                            )
                            .circular()
                            .on_click(move |_, cx| {
                                view.update(cx, |v, cx| {
                                    if v.voice_msg_id.is_none()
                                        || !matches!(v.reveal, Some(Reveal::Audio))
                                    {
                                        return;
                                    }
                                    if v.audio_player.is_active() {
                                        v.audio_player.pause();
                                    } else {
                                        v.audio_player.resume();
                                    }
                                    v.spawn_voice_tick(cx);
                                    cx.notify();
                                })
                            }),
                        )
                    })
                    .child(if self.voice_error.is_some() {
                        crate::tr!(ViewOnceAudioError).to_owned()
                    } else if self.voice_msg_id.is_none() {
                        crate::tr!(ViewOnceFinished).to_owned()
                    } else {
                        format!("{}  {elapsed} / {total}", crate::tr!(VoiceMessage))
                    })
                    .into_any_element()
            }
        };
        let view = cx.entity();
        let size = window.viewport_size();
        Some(
            deferred(
                anchored()
                    .position(point(Pixels::ZERO, Pixels::ZERO))
                    .child(
                        div()
                            .id("once-overlay")
                            .w(size.width)
                            .h(size.height)
                            .bg(theme.scrim)
                            .occlude()
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .flex()
                            .items_center()
                            .justify_center()
                            .child(
                                div()
                                    .w(metrics.sidebar_width().min(size.width * 0.9))
                                    .p(metrics.space_lg())
                                    .rounded(theme.radius_lg)
                                    .bg(theme.elevated)
                                    .text_color(theme.foreground)
                                    .text_size(metrics.text_body())
                                    .flex()
                                    .flex_col()
                                    .gap(metrics.space_lg())
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .child(badge(cx))
                                            .child(
                                                IconButton::new("once-close", IconName::X)
                                                    .circular()
                                                    .on_click(move |_, cx| {
                                                        view.update(cx, |v, cx| {
                                                            v.close_media_viewer(cx)
                                                        })
                                                    }),
                                            ),
                                    )
                                    .child(body),
                            ),
                    ),
            )
            .with_priority(40)
            .into_any_element(),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use oxidezap_core::{ViewOnceContent, fixtures};

    #[test]
    fn binary_documents_use_the_sender_preview_and_plain_text_keeps_its_body() {
        let mut bytes = std::io::Cursor::new(Vec::new());
        image::RgbaImage::new(2, 2)
            .write_to(&mut bytes, image::ImageFormat::Png)
            .unwrap();
        let preview = Some(bytes.get_ref().as_slice());
        let (picture, text) = reveal_body(ViewOnceKind::Document, b"%PDF-1.7", preview);
        assert!(picture.is_some() && text.is_none());
        let (picture, text) = reveal_body(ViewOnceKind::Document, b"note", preview);
        assert!(picture.is_none());
        assert_eq!(text.as_deref(), Some("note"));
        assert!(
            reveal_body(ViewOnceKind::Document, b"%PDF-1.7", None)
                .0
                .is_none()
        );
        assert!(
            reveal_body(ViewOnceKind::Image, b"invalid", preview)
                .0
                .is_none()
        );
    }

    fn row(id: &str, kind: ViewOnceKind, media: MediaType, bytes: Vec<u8>) -> ChatMessage {
        let mut message = fixtures::message(id, fixtures::PEER, "private");
        let mut media = fixtures::media(media);
        media.adopt_full_bytes(std::sync::Arc::new(bytes));
        message.media = Some(media);
        message.view_once = Some(ViewOnceContent {
            kind,
            available: true,
        });
        message
    }

    #[gpui::test]
    fn view_once_text_opens_on_tap_and_closes_on_revoke(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        let mut row = fixtures::message("once", fixtures::PEER, "private");
        row.view_once = Some(oxidezap_core::ViewOnceContent {
            kind: oxidezap_core::ViewOnceKind::Text,
            available: true,
        });
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            stores::timeline(cx).update(cx, |s, cx| {
                s.set_test_messages(fixtures::PEER, vec![row.clone()], cx)
            });
        });
        view.update(cx, |v, cx| v.open_media_viewer("once".into(), cx));
        cx.update(|cx| {
            assert!(stores::nav(cx).read(cx).viewer_open());
            row.mark_revoked();
            stores::timeline(cx).update(cx, |s, cx| {
                s.set_test_messages(fixtures::PEER, vec![row], cx)
            });
        });
        view.read_with(cx, |v, cx| {
            assert!(v.media_viewer_msg_id.is_none());
            assert!(!stores::nav(cx).read(cx).viewer_open());
        });
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn view_once_only_the_available_card_responds_to_a_click(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |c, cx| {
                c.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                c.select_chat(Some(fixtures::PEER.into()), cx);
            });
            let mut locked = row("locked", ViewOnceKind::Unknown, MediaType::Image, vec![]);
            locked.view_once.as_mut().unwrap().available = false;
            let mut photo = row("photo", ViewOnceKind::Image, MediaType::Image, vec![]);
            let mut dl = crate::stores::stickers::tests::sample_sticker("once", 1).media;
            dl.download_type = wacore::download::MediaType::Image;
            photo.media.as_mut().unwrap().downloadable = Some(dl);
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, vec![locked, photo], cx);
            });
        });
        let handle = cx.open_window(size(px(900.), px(700.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(handle.into(), cx);
        visual.run_until_parked();
        let locked = visual.debug_bounds("once-locked").unwrap();
        visual.simulate_click(locked.center(), Default::default());
        visual.run_until_parked();
        handle
            .update(&mut visual, |v, _, cx| {
                assert!(v.reveal.is_none());
                assert!(stores::timeline(cx).read(cx).needs_media_download("photo"));
            })
            .unwrap();
        let photo = visual.debug_bounds("once-card").unwrap();
        visual.simulate_click(photo.center(), Default::default());
        visual.run_until_parked();
        handle
            .update(&mut visual, |v, _, cx| {
                assert_eq!(v.media_viewer_msg_id.as_deref(), Some("photo"));
                assert!(matches!(v.reveal, Some(Reveal::Failed(_))));
                stores::ui(cx).update(cx, |ui, cx| {
                    ui.enable_app_lock("test".into(), cx);
                    ui.lock_app(cx);
                });
            })
            .unwrap();
        visual.run_until_parked();
        handle
            .update(&mut visual, |v, _, cx| {
                assert!(v.reveal.is_none());
                assert!(!stores::nav(cx).read(cx).viewer_open());
            })
            .unwrap();
    }

    #[gpui::test]
    fn view_once_cards_only_load_on_tap_and_never_join_media_hub(cx: &mut gpui::TestAppContext) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(2, 2)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let mut locked = row("locked", ViewOnceKind::Unknown, MediaType::Image, vec![1]);
        locked.view_once.as_mut().unwrap().available = false;
        let rows = vec![
            locked,
            row(
                "photo",
                ViewOnceKind::Image,
                MediaType::Image,
                png.into_inner(),
            ),
            row(
                "doc",
                ViewOnceKind::Document,
                MediaType::Document,
                b"synthetic text".to_vec(),
            ),
            row("voice", ViewOnceKind::Audio, MediaType::Audio, vec![1, 2]),
        ];
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, rows, cx);
                assert!(tl.all_messages_snapshot().is_empty());
            });
        });
        view.update(cx, |v, cx| {
            v.open_media_viewer("locked".into(), cx);
            assert!(v.reveal.is_none());
            assert!(!stores::nav(cx).read(cx).viewer_open());
            v.open_media_viewer("photo".into(), cx);
            assert!(matches!(v.reveal, Some(Reveal::Loading { .. })));
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert!(matches!(v.reveal, Some(Reveal::Photo(_))));
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .downloaded_media_for("photo")
                    .is_none()
            );
            v.open_media_viewer("doc".into(), cx);
        });
        cx.run_until_parked();
        view.update(cx, |v, cx| {
            assert!(
                matches!(&v.reveal, Some(Reveal::Text(text)) if text.as_str() == "synthetic text")
            );
            v.open_media_viewer("voice".into(), cx);
            assert!(matches!(v.reveal, Some(Reveal::Audio)));
            v.close_media_viewer(cx);
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(v.reveal.is_none() && v.voice_error.is_none());
            assert!(
                stores::timeline(cx)
                    .read(cx)
                    .downloaded_audio_for("voice")
                    .is_none()
            );
        });
    }

    #[cfg(not(target_family = "wasm"))]
    #[gpui::test]
    fn view_once_video_does_not_publish_a_poster_or_survive_a_chat_switch(
        cx: &mut gpui::TestAppContext,
    ) {
        cx.update(|cx| {
            stores::init(cx);
            crate::hooks::init(cx);
        });
        let view = cx.new(ChatView::new);
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(Some(fixtures::PEER.into()), cx));
            let clip = row(
                "video",
                ViewOnceKind::Video,
                MediaType::Video,
                crate::video::synthetic_video(),
            );
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, vec![clip], cx)
            });
        });
        view.update(cx, |v, cx| {
            v.open_media_viewer("video".into(), cx);
            v.video_muted = true;
        });
        cx.run_until_parked();
        view.read_with(cx, |v, cx| {
            assert!(matches!(v.reveal, Some(Reveal::Video)));
            assert!(v.video_player.has_frame());
            let timeline = stores::timeline(cx);
            assert!(timeline.read(cx).video_poster_for("video").is_none());
            assert!(timeline.read(cx).downloaded_video_for("video").is_none());
        });
        cx.update(|cx| {
            stores::chats(cx).update(cx, |c, cx| c.select_chat(None, cx));
        });
        view.read_with(cx, |v, _| {
            assert!(v.reveal.is_none() && !v.video_player.has_frame());
        });
    }
}
