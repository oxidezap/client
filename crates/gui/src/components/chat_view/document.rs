use std::sync::Arc;

use gpui::{ObjectFit, StyledImage as _, img};
use oxidezap_core::{ChatMessage, MediaContent};

use super::*;
use crate::widgets::{Modal, Spinner};

#[derive(Clone, Copy)]
pub(super) enum Action {
    Open,
    Save,
}

pub(super) type Callback = Rc<dyn Fn(Arc<ChatMessage>, Action, &mut App)>;

fn name(media: &MediaContent) -> &str {
    media
        .file_name
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| crate::tr!(Document))
}

fn metadata(media: &MediaContent) -> String {
    let kind = crate::components::media_modal::extract_extension(
        media.file_name.as_deref(),
        Some(&media.mime_type),
    )
    .to_ascii_uppercase();
    let bytes = media.downloadable.as_ref().map_or(0, |d| d.file_length);
    let size = if bytes > 0 || media.data_is_preview {
        bytes
    } else {
        media.data.len() as u64
    };
    if size > 0 {
        format!("{kind} · {}", crate::utils::format_file_size(size))
    } else {
        kind
    }
}

pub(super) fn available(media: &MediaContent) -> bool {
    media.downloadable.is_some()
        || media.cache_key.is_some()
        || (!media.data_is_preview && !media.data.is_empty())
}

pub(super) fn card(
    id: &str,
    media: &MediaContent,
    width: Pixels,
    fg: gpui::Hsla,
    muted: gpui::Hsla,
    cx: &App,
) -> impl IntoElement + use<> {
    let m = cx.product().metrics;

    let details = if available(media) {
        metadata(media)
    } else {
        format!("{} · {}", metadata(media), crate::tr!(Unavailable))
    };
    div()
        .debug_selector(|| format!("document-{id}"))
        .w((width - m.space_md() * 2.).min(m.sticker_pack_card_width()))
        .flex()
        .items_center()
        .gap(m.space_md())
        .rounded(cx.theme().radius_sm)
        .bg(fg.opacity(0.07))
        .p(m.space_md())
        .child(
            svg()
                .path(IconName::FileText.path())
                .size(m.icon_media_large())
                .flex_shrink_0()
                .text_color(muted),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_w(Pixels::ZERO)
                .gap(m.space_xxs())
                .child(
                    div()
                        .truncate()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(m.text_body())
                        .text_color(fg)
                        .child(name(media).to_owned()),
                )
                .child(
                    div()
                        .truncate()
                        .text_size(m.text_small())
                        .text_color(muted)
                        .child(details),
                ),
        )
}

pub(super) fn actions(
    row: Arc<ChatMessage>,
    media: &MediaContent,
    act: Callback,
    selecting: bool,
    fg: gpui::Hsla,
    cx: &App,
) -> impl IntoElement + use<> {
    let m = cx.product().metrics;
    let button = |action, key: &str, label: &'static str| {
        let act = act.clone();
        let row = row.clone();
        let id = format!("document-{key}-{}", row.id);
        div()
            .id(SharedString::from(id.clone()))
            .debug_selector(move || id)
            .flex_1()
            .min_w(Pixels::ZERO)
            .flex()
            .justify_center()
            .py(m.space_sm())
            .text_size(m.text_secondary())
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(fg)
            .rounded(cx.theme().radius_sm)
            .when(!selecting, |el| {
                el.cursor_pointer()
                    .hover(move |s| s.bg(fg.opacity(0.08)))
                    .on_click(move |_, _, cx| {
                        cx.stop_propagation();
                        act(row.clone(), action, cx)
                    })
            })
            .child(label)
    };
    let can_preview = media.mime_type.starts_with("image/")
        || media.mime_type.starts_with("text/")
        || matches!(
            crate::components::media_modal::extract_extension(
                media.file_name.as_deref(),
                Some(&media.mime_type)
            )
            .as_str(),
            "png" | "jpg" | "jpeg" | "webp" | "gif" | "txt" | "csv" | "json" | "md" | "log"
        );
    div()
        .w_full()
        .flex()
        .flex_col()
        .child(Divider::new())
        .child(
            div()
                .w_full()
                .flex()
                .items_center()
                .when(can_preview, |el| {
                    el.child(button(Action::Open, "open", crate::tr!(Open)))
                        .child(div().w(m.hairline()).h(m.space_lg()).bg(fg.opacity(0.16)))
                })
                .child(button(Action::Save, "save", crate::tr!(DocumentSaveAs))),
        )
}

enum Body {
    Pending { _task: Task<()> },
    Text(SharedString),
    Image(Arc<gpui::RenderImage>),
    Error(&'static str),
}

pub(super) struct Dialog {
    source: Arc<ChatMessage>,
    body: Body,
}

impl Drop for Dialog {
    fn drop(&mut self) {
        if let Body::Image(image) = &self.body {
            crate::utils::queue_gpu_drop(image.clone());
        }
    }
}

fn live(row: &ChatMessage, rows: &[Arc<ChatMessage>]) -> bool {
    rows.iter().any(|m| {
        m.id == row.id
            && m.sender == row.sender
            && m.is_from_me == row.is_from_me
            && !m.revoked
            && m.view_once.is_none()
            && m.media
                .as_ref()
                .is_some_and(|asset| asset.media_type == MediaType::Document)
    })
}

impl Dialog {
    pub(super) fn render(
        &self,
        rows: &[Arc<ChatMessage>],
        view: Entity<ChatView>,
        cx: &App,
    ) -> Option<Modal> {
        if !live(&self.source, rows) || stores::ui(cx).read(cx).is_app_locked() {
            return None;
        }
        let media = self.source.media.as_ref()?;
        let m = cx.product().metrics;
        let body = match &self.body {
            Body::Pending { .. } => Spinner::new("document-loading")
                .size(m.icon_media())
                .into_any_element(),
            Body::Text(text) => div().child(text.clone()).into_any_element(),
            Body::Image(image) => img(image.clone())
                .w_full()
                .max_h(m.media_max_size())
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Body::Error(message) => div()
                .text_color(cx.theme().danger)
                .child(*message)
                .into_any_element(),
        };
        Some(
            Modal::new("document-modal", name(media).to_owned())
                .subtitle(metadata(media))
                .body(
                    div()
                        .debug_selector(|| "document-preview".to_string())
                        .child(body),
                )
                .on_close(move |_, cx| view.update(cx, |v, cx| v.dismiss_popovers(cx))),
        )
    }
}

impl ChatView {
    pub(super) fn document_action(
        &mut self,
        jid: &str,
        row: Arc<ChatMessage>,
        action: Action,
        cx: &mut Context<Self>,
    ) {
        if !self.owns_composer(jid, cx)
            || stores::ui(cx).read(cx).is_app_locked()
            || row.revoked
            || row.view_once.is_some()
        {
            return;
        }
        let Some(media) = row
            .media
            .as_ref()
            .filter(|m| m.media_type == MediaType::Document)
        else {
            return;
        };
        let file_name = name(media).to_owned();
        let inline = (!media.data_is_preview && !media.data.is_empty()).then(|| media.data.clone());
        let client = stores::session(cx).read(cx).client_arc();
        let disk = if inline.is_none() {
            media.cache_key.as_deref().and_then(|key| {
                let cache = client
                    .as_ref()
                    .map(|c| c.media_cache())
                    .or_else(crate::session::Session::retained_media_cache)?;
                Some(cache.read_deferred(key, crate::hooks::media_queue::MAX_VIDEO_BYTES))
            })
        } else {
            None
        };
        let download = media.downloadable.clone();
        let jid = jid.to_owned();
        self.dismiss_popovers(cx);
        let task = cx.spawn(async move |view, cx| {
            let bytes = if inline.is_some() {
                inline
            } else if let Some(read) = disk
                && let Ok(Ok(bytes)) = read.await
                && !bytes.is_empty()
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
            let preview = match (&bytes, action) {
                (Some(data), Action::Open) => {
                    let data = data.clone();
                    let (image, text) = cx
                        .background_spawn(async move {
                            let image = crate::utils::original_photo(&data);
                            let text = image
                                .is_none()
                                .then(|| super::view_once::document_text(&data))
                                .flatten();
                            (image, text)
                        })
                        .await;
                    Some(if let Some(image) = image {
                        Body::Image(image)
                    } else if let Some(text) = text {
                        Body::Text(text.into())
                    } else {
                        Body::Error(crate::tr!(DocumentNoPreview))
                    })
                }
                _ => None,
            };
            let Ok(Some(save)) = view.update(cx, |v, cx| {
                if !v.owns_composer(&jid, cx) || stores::ui(cx).read(cx).is_app_locked() {
                    return None;
                }
                let dialog = v.document.as_mut()?;
                if !live(
                    &dialog.source,
                    &stores::timeline(cx).read(cx).messages_for(&jid),
                ) {
                    return None;
                }
                if let (Some(bytes), Action::Save) = (bytes, action) {
                    return Some(crate::platform::download::save_with_dialog(
                        cx, &file_name, bytes,
                    ));
                }
                dialog.body = preview.unwrap_or(Body::Error(crate::tr!(CouldNotDownloadThatFile)));
                cx.notify();
                None
            }) else {
                return;
            };
            let result = save.await;
            let _ = view.update(cx, |v, cx| {
                if result.is_err() {
                    if let Some(dialog) = &mut v.document {
                        dialog.body = Body::Error(crate::tr!(DocumentSaveFailed));
                    }
                } else {
                    v.document = None;
                }
                cx.notify();
            });
        });
        self.document = Some(Dialog {
            source: row,
            body: Body::Pending { _task: task },
        });
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(debug_assertions)]
    use oxidezap_core::fixtures;

    #[test]
    fn a_picture_sent_as_a_document_uses_file_metadata() {
        let mut media = MediaContent::document("image/png".into(), Some("Scan.png".into()));
        media.data = Arc::new(vec![0; 531 * 1024]);
        assert_eq!(metadata(&media), "PNG · 531 KB");
        media.data_is_preview = true;
        assert_eq!(metadata(&media), "PNG");
        assert!(!available(&media));
        media.file_name = None;
        assert_eq!(metadata(&media), "PNG");
    }

    #[cfg(debug_assertions)]
    #[gpui::test]
    fn history_document_keeps_its_card_after_image_bytes_arrive(cx: &mut gpui::TestAppContext) {
        use gpui::{px, size};
        let mut row = fixtures::message("scan", fixtures::PEER, "");
        let mut media = MediaContent::document("image/png".into(), Some("Scan.png".into()));
        media.cache_key = Some("fixture".into());
        row.media = Some(media);
        cx.update(|cx| {
            crate::platform::fonts(cx);
            crate::theme::init(cx);
            stores::init(cx);
            crate::hooks::init(cx);
            stores::chats(cx).update(cx, |chats, cx| {
                chats.set_test_chats(vec![fixtures::chat(fixtures::PEER, 0)], cx);
                chats.select_chat(Some(fixtures::PEER.into()), cx);
            });
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.open_chat(fixtures::PEER.into(), cx);
                tl.set_test_messages(fixtures::PEER, vec![row.clone()], cx);
            });
        });
        let window = cx.open_window(size(px(1050.), px(750.)), |_, cx| ChatView::new(cx));
        let mut visual = gpui::VisualTestContext::from_window(window.into(), cx);
        visual.run_until_parked();
        assert!(visual.debug_bounds("document-scan").is_some());
        row.media.as_mut().unwrap().data = Arc::new(stores::generate_qr_png("scan").unwrap());
        visual.update(|_, cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, vec![row.clone()], cx)
            });
        });
        visual.run_until_parked();
        let open = visual.debug_bounds("document-open-scan").unwrap();
        let save = visual.debug_bounds("document-save-scan").unwrap();
        assert!(open.origin.x < save.origin.x && open.size.width > Pixels::ZERO);
        visual.simulate_click(save.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.did_prompt_for_new_path());
        let dir = std::env::temp_dir().join(format!("oxidezap-document-{}", std::process::id()));
        std::fs::create_dir(&dir).unwrap();
        let output = dir.join("saved.png");
        visual.simulate_new_path_selection(|_| Some(output.clone()));
        visual.run_until_parked();
        assert_eq!(
            std::fs::read(&output).unwrap(),
            *row.media.as_ref().unwrap().data
        );
        std::fs::remove_file(output).unwrap();
        std::fs::remove_dir(dir).unwrap();
        assert!(visual.debug_bounds("document-preview").is_none());
        assert!(visual.debug_bounds("document-scan").is_some());
        visual.simulate_click(open.center(), gpui::Modifiers::default());
        visual.run_until_parked();
        assert!(visual.debug_bounds("document-preview").is_some());
        window
            .update(&mut visual, |view, _, _| {
                assert!(matches!(
                    view.document.as_ref().map(|d| &d.body),
                    Some(Body::Image(_))
                ));
            })
            .unwrap();
        row.mark_revoked();
        visual.update(|_, cx| {
            stores::timeline(cx).update(cx, |tl, cx| {
                tl.set_test_messages(fixtures::PEER, vec![row], cx)
            });
        });
        visual.run_until_parked();
        assert!(visual.debug_bounds("document-preview").is_none());
        assert!(visual.debug_bounds("document-scan").is_none());
    }
}
