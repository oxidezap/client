//! Sends a scriptable front end asks for: text with quotes and mentions,
//! media and voice notes read from a filesystem path.
//!
//! The GUI stages payloads through the daemon's media cache because a frame
//! is capped at one megabyte; the CLI names a path the daemon can read
//! itself, so there is nothing to stage. What happens after the bytes exist
//! is the same upload-record-send as [`WhatsAppClient::send_media_message`],
//! and what comes back — rather than a bubble rename — is the id the server
//! assigned, which is what a script keys on.

use super::outgoing::Uploaded;
use whatsapp_rust::protobuf::MessageField;
use whatsapp_rust::wacore::download::MediaType;
use whatsapp_rust::wacore_binary::jid::Jid;
use whatsapp_rust::waproto::whatsapp as wa;

use super::WhatsAppClient;
use super::convert::quote_context;
use crate::exec::Task;

/// The server-assigned id and the send's timestamp, for a script to key on.
pub type SentReceipt = (String, i64);

impl WhatsAppClient {
    /// Send text, optionally as a reply and mentioning peers.
    ///
    /// The quote is resolved from the store rather than trusted from the
    /// caller: the wire carries a message id, and the sender, preview and
    /// kind behind it are facts this side holds. An unknown id is refused
    /// rather than sent as a hollow quote.
    ///
    /// `announce` exists for the one flow whose answer is the id *before* the
    /// send resolves: an enqueued send tells a client what to watch for, and
    /// the id it is told has to be the one the store records and WhatsApp is
    /// handed. It is sent after the outgoing record is admitted, then the send runs on.
    pub fn send_text_wire(
        &self,
        to: String,
        text: String,
        reply_to: Option<String>,
        mentions: Vec<String>,
        view_once: bool,
        announce: Option<tokio::sync::oneshot::Sender<String>>,
    ) -> Task<Result<SentReceipt, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            if text.is_empty() {
                return Err("message text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };

            let quoted = match reply_to {
                Some(id) => Some(quoted_for_reply(&live.chat_store, &chat, &id).await?),
                None => None,
            };
            let mentioned: Vec<String> =
                mentions.into_iter().filter(|jid| !jid.is_empty()).collect();
            let message = if quoted.is_some() || !mentioned.is_empty() {
                let mut context = quoted.as_ref().map(quote_context).unwrap_or_default();
                if !mentioned.is_empty() {
                    context.mentioned_jid = mentioned;
                }
                {
                    let mut constructed: wa::Message = Default::default();
                    constructed.extended_text_message =
                        whatsapp_rust::protobuf::MessageField::some({
                            let mut constructed: wa::message::ExtendedTextMessage =
                                Default::default();
                            constructed.text = Some(text.clone());
                            constructed.context_info =
                                whatsapp_rust::protobuf::MessageField::some(context);
                            constructed
                        });
                    constructed
                }
            } else {
                {
                    let mut constructed: wa::Message = Default::default();
                    constructed.conversation = Some(text.clone());
                    constructed
                }
            };

            let message = super::outgoing::wrap_once(message, view_once);
            let client = &live.client;
            let msg_id = client.generate_message_id();
            admit_announced_outgoing(
                &live.chat_store,
                &chat,
                msg_id.as_str(),
                &message,
                &live.resolve_chat_names,
                announce,
            )?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
            match client
                .send(whatsapp_rust::SendRequest::new(&chat, message).with_options(options))
                .await
            {
                Ok(_) => {
                    live.emit_outgoing_live_message(&chat, msg_id.as_str())
                        .await;
                    Ok((msg_id.into_string(), wacore::time::now_millis()))
                }
                Err(e) => {
                    super::mark_send_failed(&live.chat_store, &chat, msg_id.as_str());
                    Err(e.to_string())
                }
            }
        })
    }

    /// Send a file read from a daemon-local path.
    ///
    /// The kind comes from the mime — images and video inline, everything
    /// else as a document unless forced — because the wire carries a path,
    /// not a picker choice.
    pub fn send_media_from_path(
        &self,
        to: String,
        file_path: String,
        caption: Option<String>,
        mime_type: Option<String>,
        as_document: bool,
        view_once: bool,
    ) -> Task<Result<SentReceipt, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let path = std::path::PathBuf::from(&file_path);
            let data = crate::exec::unblock(move || std::fs::read(&path))
                .await
                .map_err(|e| format!("the send could not start: {e}"))?
                .map_err(|e| format!("could not read {file_path}: {e}"))?;
            if data.is_empty() {
                return Err(format!("{file_path} is empty"));
            }
            let file_name = file_path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(&file_path)
                .to_string();
            let mime = mime_type.unwrap_or_else(|| guess_mime(&file_name));
            let kind = if as_document {
                oxidezap_core::OutgoingMedia::Document
            } else {
                oxidezap_core::OutgoingMedia::for_mime(&mime)
            };
            let file = super::OutgoingFile {
                view_once,
                data,
                kind,
                mime_type: mime,
                file_name,
                caption,
            };

            let (shape, mut file) =
                match crate::exec::unblock(move || super::outgoing::prepare_for_send(file)).await {
                    Ok(Ok(prepared)) => prepared,
                    Ok(Err(reason)) => return Err(reason),
                    Err(e) => return Err(format!("that file could not be prepared: {e}")),
                };
            let data = std::mem::take(&mut file.data);
            let client = &live.client;
            let (media_type, options) = file.upload_options();
            let uploaded = match client.upload(data, media_type, options).await {
                Ok(response) => super::outgoing::Uploaded::from(response),
                Err(e) => return Err(e.to_string()),
            };
            let message = super::outgoing::message(&file, shape, uploaded, None);
            live.send_uploaded_media(&chat, message).await
        })
    }

    /// Send a voice note read from a daemon-local path.
    ///
    /// Duration and waveform are not derived: reading them means decoding
    /// the file, and a zeroed header sends where a refused one does not.
    pub fn send_audio_from_path(
        &self,
        to: String,
        file_path: String,
        ptt: bool,
        view_once: bool,
    ) -> Task<Result<SentReceipt, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let path = std::path::PathBuf::from(&file_path);
            let data = crate::exec::unblock(move || std::fs::read(&path))
                .await
                .map_err(|e| format!("the send could not start: {e}"))?
                .map_err(|e| format!("could not read {file_path}: {e}"))?;
            if data.is_empty() {
                return Err(format!("{file_path} is empty"));
            }
            let uploaded = live
                .client
                .upload(data, MediaType::Audio, Default::default())
                .await
                .map_err(|e| e.to_string())?;
            let mut message = wa::Message::default();
            message.audio_message = MessageField::some(uploaded_audio(uploaded.into(), ptt));
            live.send_uploaded_media(&chat, super::outgoing::wrap_once(message, view_once))
                .await
        })
    }

    pub fn send_sticker_from_path(
        &self,
        to: String,
        file_path: String,
        audio_path: Option<String>,
    ) -> Task<Result<SentReceipt, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let (data, audio) = crate::exec::unblock(move || {
                let data = read_sticker_file(&file_path)?;
                let audio = audio_path.as_deref().map(read_sticker_file).transpose()?;
                Ok::<_, String>((data, audio))
            })
            .await
            .map_err(|e| e.to_string())??;
            live.send_sticker_payload(&chat, data, audio).await
        })
    }
}

pub(super) fn read_sticker_file(path: &str) -> Result<Vec<u8>, String> {
    use std::io::Read as _;
    const MAX_BYTES: usize = oxidezap_core::sticker_pack::MAX_STICKER_BYTES;
    let mut data = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_BYTES as u64 + 1).read_to_end(&mut data))
        .map_err(|e| format!("could not read {path}: {e}"))?;
    if data.is_empty() || data.len() > MAX_BYTES {
        return Err(format!("{path} must contain 1 byte to 2 MiB"));
    }
    Ok(data)
}

fn uploaded_audio(upload: Uploaded, ptt: bool) -> wa::message::AudioMessage {
    let mut audio = wa::message::AudioMessage::default();
    audio.url = Some(upload.url);
    audio.direct_path = Some(upload.direct_path);
    audio.media_key = Some(upload.media_key);
    audio.file_sha256 = Some(upload.file_sha256);
    audio.file_enc_sha256 = Some(upload.file_enc_sha256);
    audio.file_length = Some(upload.file_length);
    audio.media_key_timestamp = Some(upload.media_key_timestamp);
    audio.mimetype = Some("audio/ogg; codecs=opus".to_string());
    audio.seconds = Some(0);
    audio.ptt = Some(ptt);
    audio
}

pub(super) fn sticker_metadata(data: &[u8]) -> Result<wa::message::StickerMessage, String> {
    use image::ImageDecoder as _;
    let decoder = image::codecs::webp::WebPDecoder::new(std::io::Cursor::new(data))
        .map_err(|e| format!("invalid WebP sticker: {e}"))?;
    let (width, height) = decoder.dimensions();
    let mut sticker = wa::message::StickerMessage::default();
    sticker.is_animated = Some(decoder.has_animation());
    sticker.width = Some(width);
    sticker.height = Some(height);
    sticker.mimetype = Some("image/webp".to_string());
    Ok(sticker)
}

fn uploaded_sticker(
    mut sticker: wa::message::StickerMessage,
    upload: Uploaded,
    audio: Option<Uploaded>,
) -> wa::Message {
    sticker.url = Some(upload.url);
    sticker.direct_path = Some(upload.direct_path);
    sticker.media_key = Some(upload.media_key);
    sticker.file_sha256 = Some(upload.file_sha256);
    sticker.file_enc_sha256 = Some(upload.file_enc_sha256);
    sticker.file_length = Some(upload.file_length);
    sticker.media_key_timestamp = Some(upload.media_key_timestamp);
    let mut msg = wa::Message::default();
    if let Some(audio) = audio {
        sticker.audio = Some(wa::message::sticker_message::Audio::AudioMessage(Box::new(
            uploaded_audio(audio, false),
        )));
        let mut inner = wa::Message::default();
        inner.sticker_message = MessageField::some(sticker);
        let mut wrapper = wa::message::FutureProofMessage::default();
        wrapper.message = MessageField::some(inner);
        msg.audio_sticker_message = MessageField::some(wrapper);
    } else {
        msg.sticker_message = MessageField::some(sticker);
    }
    msg
}

impl super::Session {
    pub(super) async fn send_sticker_payload(
        &self,
        chat: &Jid,
        data: Vec<u8>,
        audio: Option<Vec<u8>>,
    ) -> Result<SentReceipt, String> {
        let sticker = sticker_metadata(&data)?;
        let soundtrack = if let Some(bytes) = audio {
            let header = bytes
                .get(26)
                .and_then(|&segments| bytes.get(27 + usize::from(segments)..));
            if !bytes.starts_with(b"OggS")
                || !header.is_some_and(|p| p.len() >= 19 && p.starts_with(b"OpusHead"))
            {
                return Err("sticker audio must be Ogg Opus".to_string());
            }
            Some(
                self.client
                    .upload(bytes, MediaType::Audio, Default::default())
                    .await
                    .map_err(|e| e.to_string())?
                    .into(),
            )
        } else {
            None
        };
        let upload = self
            .client
            .upload(data, MediaType::Sticker, Default::default())
            .await
            .map_err(|e| e.to_string())?;
        self.send_uploaded_media(chat, uploaded_sticker(sticker, upload.into(), soundtrack))
            .await
    }

    async fn send_uploaded_media(
        &self,
        chat: &Jid,
        message: wa::Message,
    ) -> Result<SentReceipt, String> {
        let msg_id = self.client.generate_message_id();
        super::record_outgoing(
            &self.chat_store,
            chat,
            msg_id.as_str(),
            &message,
            &self.resolve_chat_names,
        )?;
        let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
        match self
            .client
            .send(whatsapp_rust::SendRequest::new(chat, message).with_options(options))
            .await
        {
            Ok(_) => {
                self.emit_outgoing_live_message(chat, msg_id.as_str()).await;
                Ok((msg_id.into_string(), wacore::time::now_millis()))
            }
            Err(e) => {
                super::mark_send_failed(&self.chat_store, chat, msg_id.as_str());
                Err(e.to_string())
            }
        }
    }
}

/// The wire's enqueue acknowledgement is valid only after local admission.
fn admit_announced_outgoing(
    store: &oxidezap_chat_store::ChatStore,
    chat: &Jid,
    message_id: &str,
    message: &wa::Message,
    names: &super::chat_names::ChatNameResolveSignal,
    announce: Option<tokio::sync::oneshot::Sender<String>>,
) -> Result<(), String> {
    super::record_outgoing(store, chat, message_id, message, names)?;
    if let Some(announce) = announce {
        let _ = announce.send(message_id.to_owned());
    }
    Ok(())
}

/// The quote behind a reply id, read from the store.
pub(super) async fn quoted_for_reply(
    store: &oxidezap_chat_store::ChatStore,
    chat: &Jid,
    message_id: &str,
) -> Result<oxidezap_core::QuotedMessage, String> {
    let stored = store
        .message(chat, message_id)
        .await
        .map_err(|e| format!("database query failed: {e}"))?
        .ok_or_else(|| format!("no message {message_id} to reply to"))?;
    let once = stored.is_view_once();
    // The stored proto is the original: its thumbnail, duration and
    // animation flag are the quote's, not defaults to invent.
    let base = stored
        .message
        .as_deref()
        .filter(|_| !once)
        .map(oxidezap_chat_store::normalized_message);
    Ok(oxidezap_core::QuotedMessage {
        remote_jid: None,
        message_id: stored.id,
        sender: stored.sender_jid.to_string(),
        sender_name: String::new(),
        preview: if once {
            stored
                .message
                .as_deref()
                .and_then(oxidezap_chat_store::view_once_kind)
                .unwrap_or(oxidezap_core::ViewOnceKind::Unknown)
                .preview()
        } else {
            stored.text.unwrap_or_default()
        },
        kind: if once {
            None
        } else {
            quoted_kind_of(&stored.kind)
        },
        thumbnail: base.and_then(crate::quoting::quoted_thumbnail),
        duration_secs: base.and_then(crate::quoting::quoted_duration_secs),
        is_animated: base.is_some_and(crate::quoting::quoted_is_animated),
    })
}

/// What the quote bar says about a non-text original.
fn quoted_kind_of(kind: &oxidezap_chat_store::MessageKind) -> Option<oxidezap_core::QuotedKind> {
    use oxidezap_chat_store::MessageKind as Stored;
    match kind {
        Stored::Image => Some(oxidezap_core::QuotedKind::Image),
        Stored::Video | Stored::VideoNote => Some(oxidezap_core::QuotedKind::Video),
        Stored::Audio | Stored::VoiceNote => Some(oxidezap_core::QuotedKind::Audio),
        Stored::Document => Some(oxidezap_core::QuotedKind::Document),
        Stored::Sticker => Some(oxidezap_core::QuotedKind::Sticker),
        _ => None,
    }
}

/// A mime from the file extension. Unknown extensions are documents, which
/// promise nothing about what is inside — the same rule the picker keeps.
fn guess_mime(file_name: &str) -> String {
    let ext = file_name
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    match ext.as_str() {
        "jpg" | "jpeg" | "jfif" => "image/jpeg",
        "png" => "image/png",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "heic" => "image/heic",
        "heif" => "image/heif",
        "avif" => "image/avif",
        "bmp" => "image/bmp",
        "tif" | "tiff" => "image/tiff",
        "mp4" | "m4v" => "video/mp4",
        "mov" => "video/quicktime",
        "webm" => "video/webm",
        "mkv" => "video/x-matroska",
        "avi" => "video/x-msvideo",
        "3gp" => "video/3gpp",
        "mp3" => "audio/mpeg",
        "ogg" | "opus" => "audio/ogg; codecs=opus",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "pdf" => "application/pdf",
        "txt" => "text/plain",
        "zip" => "application/zip",
        _ => "application/octet-stream",
    }
    .to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn audio_sticker_round_trips_through_history_normalization() {
        let upload = |id| Uploaded {
            url: String::new(),
            direct_path: format!("/media/{id}"),
            media_key: vec![id; 32],
            file_sha256: vec![id; 32],
            file_enc_sha256: vec![id; 32],
            file_length: 42,
            media_key_timestamp: 123,
            streaming_sidecar: None,
        };
        let mut raw = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgba8(12, 16)
            .write_to(&mut raw, image::ImageFormat::WebP)
            .unwrap();
        let sticker = sticker_metadata(raw.get_ref()).unwrap();
        assert_eq!(
            (sticker.width, sticker.height, sticker.is_animated),
            (Some(12), Some(16), Some(false))
        );
        let plain = uploaded_sticker(sticker.clone(), upload(1), None);
        assert!(plain.sticker_message.as_option().unwrap().audio.is_none());
        let message = uploaded_sticker(sticker, upload(1), Some(upload(2)));
        assert!(message.audio_sticker_message.as_option().is_some());
        let base = oxidezap_chat_store::normalized_message(&message);
        let media = super::super::media::media_of(base, None).unwrap();
        assert_eq!(
            super::super::media::media_of(&message, None),
            Some(media.clone())
        );
        assert_eq!(media.downloadable.unwrap().direct_path, "/media/1");
        let audio = media.sticker_audio.unwrap();
        assert_eq!(audio.direct_path, "/media/2");
        assert_eq!(audio.download_type, MediaType::Audio);
        assert!(sticker_metadata(b"not a WebP").is_err());
    }

    /// The kind decides inline versus document, so a photo with an odd
    /// extension still sends — as a document, which promises nothing.
    #[test]
    fn common_extensions_guess_their_mime() {
        assert_eq!(guess_mime("foto.jpg"), "image/jpeg");
        assert_eq!(guess_mime("foto.PNG"), "image/png");
        assert_eq!(guess_mime("clipe.mp4"), "video/mp4");
        assert_eq!(guess_mime("clipe.m4v"), "video/mp4");
        assert_eq!(guess_mime("clipe.mkv"), "video/x-matroska");
        assert_eq!(guess_mime("foto.HEIC"), "image/heic");
        assert_eq!(guess_mime("foto.avif"), "image/avif");
        assert_eq!(guess_mime("nota.ogg"), "audio/ogg; codecs=opus");
        assert_eq!(guess_mime("doc.pdf"), "application/pdf");
    }

    #[test]
    fn an_unknown_extension_is_a_document() {
        assert_eq!(guess_mime("arquivo.xyz"), "application/octet-stream");
        assert_eq!(guess_mime("sem-extensao"), "application/octet-stream");
    }

    #[test]
    fn quote_bars_name_the_original_kind() {
        use oxidezap_chat_store::MessageKind as Stored;
        assert_eq!(
            quoted_kind_of(&Stored::Image),
            Some(oxidezap_core::QuotedKind::Image)
        );
        assert_eq!(
            quoted_kind_of(&Stored::VoiceNote),
            Some(oxidezap_core::QuotedKind::Audio)
        );
        assert_eq!(quoted_kind_of(&Stored::Text), None);
        assert_eq!(quoted_kind_of(&Stored::Poll), None);
    }
}

#[cfg(all(test, not(target_family = "wasm")))]
mod announcement_tests {
    use super::*;
    use oxidezap_chat_store::ChatStore;
    use whatsapp_rust::store::SqliteStore;

    #[tokio::test(flavor = "current_thread")]
    async fn wire_id_announcement_requires_successful_outgoing_admission() {
        for mode in ["accepted", "full", "stopped"] {
            let backend = SqliteStore::open(&format!(
                "file:wire-announcement-{mode}-{}?mode=memory&cache=shared",
                std::process::id()
            ))
            .await
            .unwrap();
            backend
                .database()
                .provision_device(backend.device_id())
                .await
                .unwrap();
            let store = ChatStore::new(&backend).await.unwrap();
            let chat: Jid = "559900000001@s.whatsapp.net".parse().unwrap();
            let names = super::super::chat_names::ChatNameResolveSignal::new();
            let message = {
                let mut constructed: wa::Message = Default::default();
                constructed.conversation = Some("synthetic queued send".into());
                constructed
            };
            if mode == "full" {
                for index in 0..1024 {
                    store
                        .record_outgoing(
                            &chat,
                            format!("FILL-{index}"),
                            &message,
                            oxidezap_core::time::now_utc(),
                        )
                        .unwrap();
                }
            } else if mode == "stopped" {
                store.close().await.unwrap();
            }
            let (announce, mut announced) = tokio::sync::oneshot::channel();
            let result = admit_announced_outgoing(
                &store,
                &chat,
                "WIRE-ID",
                &message,
                &names,
                Some(announce),
            );
            if mode == "accepted" {
                result.unwrap();
                assert_eq!(announced.try_recv().unwrap(), "WIRE-ID");
                store.flush().await.unwrap();
                assert!(store.own_message(&chat, "WIRE-ID").await.unwrap().is_some());
                store.close().await.unwrap();
            } else {
                let error = result.unwrap_err();
                assert!(
                    error.contains(if mode == "full" {
                        "writer queue full"
                    } else {
                        "writer stopped"
                    }),
                    "{error}"
                );
                assert!(
                    matches!(
                        announced.try_recv(),
                        Err(tokio::sync::oneshot::error::TryRecvError::Closed)
                    ),
                    "{mode}: refused sends must not announce an enqueued ID"
                );
                if mode == "full" {
                    assert!(store.flush().await.is_err());
                    store.flush().await.unwrap();
                    assert!(store.own_message(&chat, "WIRE-ID").await.unwrap().is_none());
                    assert!(
                        store
                            .own_message(&chat, "FILL-1023")
                            .await
                            .unwrap()
                            .is_some()
                    );
                    store.close().await.unwrap();
                }
            }
        }
    }
}
