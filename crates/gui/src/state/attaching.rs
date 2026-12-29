//! Attaching files: choose, confirm, send, and draw the bubble for it.
//!
//! Files from the chooser, clipboard or a drop share one confirmation and
//! media-send path. Nothing is staged until Send; refusals from the chooser
//! are still reported by name, without consuming a reply draft on cancel.

use std::rc::Rc;
use std::sync::Arc;

use gpui::Image;
use gpui_component::input::{InputEvent, InputState};
use oxidezap_core::OutgoingMedia;

use super::*;

/// One file waiting in the send-confirmation modal, with its preview decoded
/// where drawable.
pub struct PreviewFile {
    pub file: crate::platform::picker::Picked,
    pub image: Option<Arc<Image>>,
}

impl PreviewFile {
    /// One file waiting in the modal, decoding its preview image only where
    /// asked.
    pub fn with_preview(file: crate::platform::picker::Picked, decode: bool) -> Self {
        let image = (decode && file.kind == OutgoingMedia::Image)
            .then(|| crate::platform::picker::previewable_image_mime(&file.bytes))
            .flatten()
            .and_then(gpui::ImageFormat::from_mime_type)
            .map(|format| Arc::new(Image::from_bytes(format, file.bytes.clone())));
        Self { file, image }
    }

    pub fn kind(&self) -> OutgoingMedia {
        self.file.kind
    }
}

fn composer_media_chat(jid: &str) -> bool {
    jid.rsplit_once('@')
        .is_some_and(|(_, server)| matches!(server, "s.whatsapp.net" | "lid" | "g.us"))
}

impl WhatsAppApp {
    pub(super) fn load_picker_media(
        &self,
        tab: PickerTab,
        input: &Rc<dyn ComposerControl>,
        cx: &mut Context<Self>,
    ) {
        let Some(target) = self
            .selected_chat
            .as_deref()
            .filter(|jid| composer_media_chat(jid))
        else {
            input.set_picker_items(tab, Vec::new(), cx);
            return;
        };

        if matches!(tab, PickerTab::Favorites | PickerTab::Stickers) {
            self.load_sticker_library(tab, target.to_owned(), input, cx);
            return;
        }

        let mut candidates = Vec::new();
        for chat in &self.chats {
            if !composer_media_chat(&chat.jid) {
                continue;
            }
            for message in &chat.messages {
                if !message.revoked
                    && let Some(media) = &message.media
                    && media.downloadable.is_some()
                    && tab.matches(media)
                {
                    candidates.push((chat.as_ref(), message, media));
                }
            }
        }
        candidates.sort_unstable_by(|(_, left, _), (_, right, _)| {
            right
                .timestamp
                .cmp(&left.timestamp)
                .then_with(|| right.id.cmp(&left.id))
        });

        let mut seen = std::collections::HashSet::new();
        let items = candidates
            .into_iter()
            .filter_map(|(source, message, media)| {
                let hash = &media.downloadable.as_ref()?.file_sha256;
                if !hash.is_empty() && !seen.insert(hash.as_slice()) {
                    return None;
                }
                let request = PickerRequest {
                    source: Some(source.jid.clone()),
                    message_id: message.id.clone(),
                    target: target.to_owned(),
                    generation: self.document_state_generation,
                };
                Some(PickerItem {
                    request,
                    description: format!(
                        "{} · {}",
                        source.name,
                        crate::utils::format_status_time(&message.timestamp)
                    ),
                    preview: (!media.data.is_empty())
                        .then(|| self.get_decoded_image(&message.id, media, cx))
                        .flatten(),
                    decode_as_sticker: false,
                })
            })
            .take(12)
            .collect();
        input.set_picker_items(tab, items, cx);
    }

    fn load_sticker_library(
        &self,
        tab: PickerTab,
        target: String,
        input: &Rc<dyn ComposerControl>,
        cx: &mut Context<Self>,
    ) {
        let Some(client) = self.client.as_ref().map(|session| session.handle()) else {
            return;
        };
        input.set_picker_status(
            tab,
            Some(
                if tab == PickerTab::Favorites {
                    crate::tr!(SyncingStickerFavorites)
                } else {
                    crate::tr!(LoadingRecentStickers)
                }
                .into(),
            ),
            cx,
        );
        let generation = self.document_state_generation;
        let answer = client.sticker_library(tab == PickerTab::Favorites);
        let input = input.downgrade();
        cx.spawn(async move |app, cx| {
            let response = answer
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            let Some(input) = input.upgrade() else {
                return;
            };
            let Ok(Some(items)) = app.update(cx, |app, cx| {
                if app.document_state_generation != generation
                    || app.selected_chat.as_deref() != Some(target.as_str())
                {
                    return None;
                }
                let media = match response {
                    Ok(items) => items,
                    Err(error) => {
                        input.set_picker_status(tab, Some(error), cx);
                        return None;
                    }
                };
                let mut seen = std::collections::HashSet::new();
                let items: Vec<_> = media
                    .into_iter()
                    .filter(|item| {
                        let hash = &item.media.file_sha256;
                        hash.is_empty() || seen.insert(hash.clone())
                    })
                    .map(|item| {
                        let request = PickerRequest {
                            source: item.source,
                            message_id: item.id,
                            target: target.clone(),
                            generation,
                        };
                        (request, item.media)
                    })
                    .collect();
                input.set_picker_items(
                    tab,
                    items
                        .iter()
                        .map(|(request, _)| PickerItem {
                            request: request.clone(),
                            preview: None,
                            decode_as_sticker: true,
                            description: if tab == PickerTab::Favorites {
                                crate::tr!(StickerFavorites)
                            } else {
                                crate::tr!(RecentStickers)
                            }
                            .into(),
                        })
                        .collect(),
                    cx,
                );
                Some(items)
            }) else {
                return;
            };

            for batch in items.chunks(8) {
                if !app
                    .update(cx, |app, cx| {
                        app.document_state_generation == generation
                            && input.has_picker_item(&batch[0].0, cx)
                    })
                    .unwrap_or(false)
                {
                    break;
                }
                let downloads: Vec<_> = batch
                    .iter()
                    .map(|(request, media)| {
                        (
                            request,
                            client.download_downloadable_media(media.clone()),
                            crate::utils::mime_to_image_format(&media.mime_type),
                        )
                    })
                    .collect();
                for (request, download, format) in downloads {
                    let downloaded = download_with_timeout(download).await;
                    let (bytes, format) = match (downloaded, format) {
                        (Ok(bytes), Some(format)) => (bytes, format),
                        (Err(failure), Some(_)) if failure.retryable => continue,
                        _ => {
                            let _ = app.update(cx, |_, cx| {
                                input.drop_picker_item(request, cx);
                            });
                            continue;
                        }
                    };
                    let _ = app.update(cx, |app, cx| {
                        if app.document_state_generation != generation {
                            return;
                        }
                        let image = crate::retained_image::RetainedImage::new(
                            gpui::Image::from_bytes(format, bytes.to_vec()),
                        );
                        input.set_picker_preview(request, image, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub(super) fn send_picker_media(&mut self, request: &PickerRequest, cx: &mut Context<Self>) {
        if !self.can_send()
            || self.edit_draft.is_some()
            || self.selected_chat.as_deref() != Some(request.target.as_str())
            || self.document_state_generation != request.generation
            || !composer_media_chat(&request.target)
        {
            return;
        }
        let Some(client) = &self.client else {
            return;
        };
        let generation = request.generation;
        let sent = client.reuse_composer_media(
            request.source.clone(),
            request.message_id.clone(),
            request.target.clone(),
        );
        cx.spawn(async move |app, cx| {
            let result = sent
                .await
                .map_err(|error| error.to_string())
                .and_then(|result| result.map_err(|error| error.to_string()));
            if let Err(error) = result {
                let _ = app.update(cx, |app, cx| {
                    if app.document_state_generation == generation {
                        app.notify_user(error, notices::Tone::Problem, cx);
                    }
                });
            }
        })
        .detach();
    }

    pub fn ensure_file_drop(&mut self, cx: &mut Context<Self>) {
        if self.file_drop_listener.is_none() {
            match crate::platform::drop::install(cx.entity().downgrade(), cx.to_async()) {
                Ok(listener) => self.file_drop_listener = Some(listener),
                Err(error) => warn!("file drops are unavailable: {error}"),
            }
        }
    }

    pub fn drop_paths(&mut self, paths: Vec<std::path::PathBuf>, cx: &mut Context<Self>) {
        if self.incoming_files_busy() {
            self.warn_preview_busy(cx);
            return;
        }
        let Some((jid, reply, epoch)) = self.prepare_incoming_files(cx) else {
            return;
        };
        let task = cx
            .background_executor()
            .spawn(async move { crate::platform::drop::read_paths(paths) });
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let chosen = task.await;
            let _ = entity.update(cx, |app, cx| {
                if !app.finish_incoming_file_read(epoch) {
                    return;
                }
                match chosen {
                    Ok(chosen) => app.offer_dropped_files(jid, reply, chosen, cx),
                    Err(error) => app.notify_user(error, notices::Tone::Problem, cx),
                }
            });
        })
        .detach();
    }

    /// Whether accepting another dropped or pasted file would waste a read.
    pub fn incoming_files_busy(&self) -> bool {
        self.edit_draft.is_some() || self.paste_preview.is_some() || self.incoming_file_reading
    }

    /// Complete the read only for the account that began it.
    pub fn finish_incoming_file_read(&mut self, epoch: u64) -> bool {
        if self.incoming_file_epoch != epoch {
            return false;
        }
        self.incoming_file_reading = false;
        true
    }

    /// Finish a drop (or a web paste) that arrived with its files already read.
    pub fn offer_dropped_files(
        &mut self,
        jid: String,
        reply: Option<ReplyDraft>,
        chosen: crate::platform::picker::Chosen,
        cx: &mut Context<Self>,
    ) {
        if !self.incoming_chat_still_visible(&jid, cx) {
            return;
        }
        if !chosen.files.is_empty() && self.paste_preview.is_some() {
            for refusal in &chosen.refused {
                self.notify_user(refusal.clone(), notices::Tone::Problem, cx);
            }
            self.warn_preview_busy(cx);
            return;
        }
        self.open_confirmation(jid, reply, chosen, cx);
    }

    /// Tell whoever dropped a file onto a busy window to come back.
    pub fn warn_preview_busy(&mut self, cx: &mut Context<Self>) {
        self.notify_user(
            if self.edit_draft.is_some() {
                crate::tr!(FinishEditingTheMessageBeforeAddingAFile)
            } else {
                crate::tr!(FinishOrCancelThePendingFileFirstThenDropAgain)
            },
            notices::Tone::Problem,
            cx,
        );
    }

    /// The destination an incoming file — dropped or pasted — would go to.
    pub fn prepare_incoming_files(
        &mut self,
        cx: &mut Context<Self>,
    ) -> Option<(String, Option<ReplyDraft>, u64)> {
        if !self.destination.has_conversations() || self.showing_settings(cx) {
            return None;
        }
        let jid = self.selected_chat.clone()?;
        if self.visible_chat.as_deref() != Some(jid.as_str()) || self.incoming_files_busy() {
            return None;
        }
        if !self.is_connected() {
            self.notify_user(
                crate::tr!(FilesCannotBeSentRightNowNotConnected),
                notices::Tone::Problem,
                cx,
            );
            return None;
        }
        self.incoming_file_reading = true;
        Some((jid, self.reply_to.clone(), self.incoming_file_epoch))
    }

    /// Whether the captured chat is still visible after a file read.
    pub fn incoming_chat_still_visible(&self, jid: &str, cx: &App) -> bool {
        self.destination.has_conversations()
            && !self.showing_settings(cx)
            && self.visible_chat.as_deref() == Some(jid)
    }

    /// Offer files for confirmation instead of sending them outright.
    pub fn open_confirmation(
        &mut self,
        jid: String,
        reply: Option<ReplyDraft>,
        chosen: crate::platform::picker::Chosen,
        cx: &mut Context<Self>,
    ) -> bool {
        if chosen.is_empty() {
            return false;
        }
        for refusal in chosen.refused {
            self.notify_user(refusal, notices::Tone::Problem, cx);
        }
        if chosen.files.is_empty() || self.paste_preview.is_some() {
            return false;
        }
        let sole = chosen.files.len() == 1;
        let files = chosen
            .files
            .into_iter()
            .map(|file| PreviewFile::with_preview(file, sole))
            .collect::<Vec<_>>();
        let caption = self.modal_window.and_then(|window| {
            window
                .update(cx, |_, window, cx| {
                    cx.new(|cx| InputState::new(window, cx).placeholder(crate::tr!(AddACaption)))
                })
                .ok()
        });
        if let Some(caption) = &caption {
            cx.subscribe(caption, |app, _, event: &InputEvent, cx| {
                if matches!(event, InputEvent::PressEnter { .. }) {
                    app.confirm_paste_preview(cx);
                }
            })
            .detach();
        }
        let chat_was_visible = self.visible_chat.as_deref() == Some(jid.as_str());
        self.paste_preview = Some(PendingPastePreview {
            jid,
            reply,
            files,
            caption,
            list_scroll: gpui::ScrollHandle::new(),
            chat_was_visible,
        });
        cx.notify();
        true
    }

    pub(super) fn paste_media(&mut self, cx: &mut Context<Self>) {
        if !crate::platform::clipboard::reads_composer_paste() {
            return;
        }
        let Some((jid, reply, epoch)) = self.prepare_incoming_files(cx) else {
            return;
        };
        let task = crate::platform::clipboard::read(cx);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let chosen = task.await;
            let _ = entity.update(cx, |app, cx| {
                if !app.finish_incoming_file_read(epoch)
                    || !app.incoming_chat_still_visible(&jid, cx)
                {
                    return;
                }
                match chosen {
                    Ok(chosen) => {
                        app.open_confirmation(jid, reply, chosen, cx);
                    }
                    Err(error) => app.notify_user(error, notices::Tone::Problem, cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn attach_category(
        &mut self,
        category: crate::platform::picker::AttachmentCategory,
        cx: &mut Context<Self>,
    ) {
        let Some((jid, reply, epoch)) = self.prepare_incoming_files(cx) else {
            return;
        };
        let chosen = crate::platform::picker::choose_category(cx, category);
        cx.spawn(async move |entity: WeakEntity<Self>, cx| {
            let chosen = chosen.await;
            let _ = entity.update(cx, |app, cx| {
                app.finish_attaching(jid, reply, epoch, chosen, cx);
            });
        })
        .detach();
    }

    pub fn finish_attaching(
        &mut self,
        jid: String,
        reply: Option<ReplyDraft>,
        epoch: u64,
        chosen: Result<crate::platform::picker::Chosen, String>,
        cx: &mut Context<Self>,
    ) {
        if !self.finish_incoming_file_read(epoch) || !self.incoming_chat_still_visible(&jid, cx) {
            return;
        }
        match chosen {
            Ok(chosen) => {
                self.open_confirmation(jid, reply, chosen, cx);
            }
            Err(e) => {
                error!("the file chooser failed: {e}");
                self.notify_user(e, notices::Tone::Problem, cx);
            }
        }
    }

    pub(super) fn take_reply_draft(
        &mut self,
        reply: Option<ReplyDraft>,
        cx: &mut Context<Self>,
    ) -> Option<QuotedMessage> {
        let draft = reply?;
        if self
            .reply_to
            .as_ref()
            .is_some_and(|current| current.message_id == draft.message_id)
        {
            self.reply_to = None;
            if let Some(input) = &self.input_area {
                input.set_reply(None, cx);
            }
        }
        Some(QuotedMessage::from(draft))
    }

    pub fn cancel_paste_preview(&mut self, cx: &mut Context<Self>) -> bool {
        let cancelled = self.paste_preview.take().is_some();
        if cancelled {
            cx.notify();
        }
        cancelled
    }

    pub fn confirm_paste_preview(&mut self, cx: &mut Context<Self>) {
        if !self.can_send() {
            return;
        }
        let Some(preview) = self.paste_preview.take() else {
            return;
        };
        let caption = preview
            .caption
            .as_ref()
            .map(|caption| caption.read(cx).value().to_string())
            .map(|text| text.trim().to_string())
            .filter(|text| !text.is_empty());
        let super::PendingPastePreview {
            jid,
            reply,
            files,
            caption: _,
            list_scroll: _,
            chat_was_visible,
        } = preview;
        let quoted = self.take_reply_draft(reply, cx);
        let mut quoted = quoted;
        let mut caption = caption;
        let mut drawn = false;
        for file in files {
            drawn |= self.send_attachment(&jid, file.file, quoted.take(), caption.take(), cx);
        }
        let destination_still_open = self.destination.has_conversations()
            && self.selected_chat.as_deref() == Some(jid.as_str());
        if drawn && chat_was_visible && destination_still_open {
            self.scroll_to_last_message();
        }
        cx.notify();
    }

    /// Hand one file to the session and draw its bubble.
    pub(super) fn send_attachment(
        &mut self,
        jid: &str,
        file: crate::platform::picker::Picked,
        quoted: Option<QuotedMessage>,
        caption: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        if !self.is_connected() {
            warn!("Cannot send attachment: not connected");
            return false;
        }
        let Some(client) = &self.client else {
            warn!("Cannot send attachment: client is unavailable");
            return false;
        };
        let local_id = Self::next_local_id("local");
        let caption_text = caption.clone().unwrap_or_default();
        let crate::platform::picker::Picked {
            file_name,
            mime_type,
            kind,
            bytes,
        } = file;

        let media = match kind {
            OutgoingMedia::Image => {
                let mut content =
                    MediaContent::image(Arc::new(bytes.clone()), mime_type.clone(), false);
                content.file_name = Some(file_name.clone());
                content
            }
            OutgoingMedia::Video => {
                let mut content = MediaContent::video(Arc::new(Vec::new()), None);
                content.file_name = Some(file_name.clone());
                content
            }
            OutgoingMedia::Document => {
                MediaContent::document(mime_type.clone(), Some(file_name.clone()))
            }
        }
        .with_caption(caption.clone());

        client.send_media_message(
            jid,
            crate::session::Attachment {
                bytes,
                kind,
                mime_type,
                file_name,
                caption,
            },
            local_id.clone(),
            quoted.clone(),
        );

        let mut msg = ChatMessage::new_outgoing_with_media(local_id, caption_text, media);
        msg.quoted = quoted;
        self.ensure_chat(jid);
        self.add_message_to_chat(jid, msg, cx)
    }
}
