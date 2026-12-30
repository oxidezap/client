//! Pure event-to-row transforms: what a `wa::Message` means for the tables.
//! No I/O here so every rule is unit-testable without a database.

use wacore::proto_helpers::MessageExt;
use wacore::types::events::UnavailableType;
use waproto::whatsapp as wa;

use crate::types::MessageKind;

/// Relay keys describe the sending account's perspective. History keys
/// already describe the local account and do not go through this translation.
pub fn relay_revoke_target<'a>(
    source: &wacore::types::message::MessageSource,
    sender: &'a str,
    chat: &'a str,
    key_from_me: bool,
    participant: Option<&'a str>,
    own: &[String],
) -> (&'a str, bool) {
    if key_from_me {
        return (sender, source.is_from_me);
    }
    let direct = source.chat.is_pn() || source.chat.is_lid();
    let author = participant.unwrap_or(if source.is_from_me && direct {
        chat
    } else {
        sender
    });
    let mine = !source.is_from_me
        && (participant.is_none()
            || own.contains(&crate::store::message_identity::stored_sender(
                author, false,
            )));
    (author, mine)
}

/// Whether a pin-in-chat message pins or unpins its target.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PinOpKind {
    Pin,
    Unpin,
}

/// Payload extracted from a `pinInChatMessage`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PinInChatOp {
    pub(crate) target_msg_id: String,
    pub(crate) pin_type: PinOpKind,
    pub(crate) sender_ts_ms: Option<i64>,
    pub(crate) duration_secs: Option<u32>,
}

/// What the writer should do with one inbound message.
#[derive(Debug)]
pub(crate) enum MessageOp {
    /// Regular content: insert (or refresh) a message row.
    Store {
        kind: &'static str,
        text: Option<String>,
    },
    /// A reaction to another message. `emoji` empty means "remove my reaction".
    Reaction { target_id: String, emoji: String },
    /// A pin or unpin of another message in this chat.
    PinInChat(PinInChatOp),
    /// An encrypted poll vote envelope targeting a poll creation message.
    EventResponse {
        event_id: String,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
    },
    PollVote {
        poll_msg_id: String,
        enc_payload: Vec<u8>,
        enc_iv: Vec<u8>,
        sender_ts_ms: i64,
    },
    /// An edit of another message: replace its content in place.
    Edit {
        target_id: String,
        new_text: Option<String>,
        new_kind: &'static str,
        new_proto: Vec<u8>,
        sender_timestamp_ms: Option<i64>,
    },
    /// A revoke of another message: tombstone it. These are the raw key's
    /// `fromMe` and participant, not a resolved local author. The live relay
    /// path translates the sending account's perspective before row lookup;
    /// history has a separate producer and must not inherit that translation.
    Revoke {
        target_id: String,
        target_from_me: bool,
        target_participant: Option<String>,
    },
    /// A sender cancelling a scheduled message before its reveal: retire the
    /// pending envelope its key names. Same key fields as a revoke, kept a
    /// separate op because only a still-pending row may be retired this way.
    Unschedule {
        target_id: String,
        target_from_me: bool,
        target_participant: Option<String>,
    },
    /// A deliberately shared group-history attachment, persisted before ACK.
    HistoryBundle,
    /// Protocol/bookkeeping payloads that don't belong in a chat log.
    Ignore,
}

/// Content class of the unwrapped message, as a database label (the typed
/// read-model view is [`MessageKind`](crate::types::MessageKind)). Coarser
/// than the proto (one label per renderable bubble type), finer than WA's
/// stanza `type` attribute (which collapses everything to text/media).
pub fn message_kind(message: &wa::Message) -> &'static str {
    let base = normalized_message(message);
    if base.conversation.is_some() || base.extended_text_message.is_set() {
        "text"
    } else if base.image_message.is_set() {
        "image"
    } else if base.ptv_message.is_set() {
        "ptv"
    } else if base.video_message.is_set() {
        "video"
    } else if let Some(audio) = base.audio_message.as_option() {
        if audio.ptt.unwrap_or(false) {
            "ptt"
        } else {
            "audio"
        }
    } else if base.sticker_message.is_set() {
        "sticker"
    } else if base.sticker_pack_message.is_set() {
        "sticker_pack"
    } else if base.document_message.is_set() {
        "document"
    } else if base.contact_message.is_set() || base.contacts_array_message.is_set() {
        "contact"
    } else if base.location_message.is_set() || base.live_location_message.is_set() {
        "location"
    } else if poll_creation_message(message).is_some() {
        "poll"
    } else if base.message_history_notice.is_set() {
        "history_notice"
    } else if base.album_message.is_set() {
        "album"
    } else if base.product_message.is_set() {
        "product"
    } else if base.event_message.is_set() {
        "event"
    } else if base
        .call_log_messsage
        .as_option()
        .and_then(|call| call.call_outcome)
        == Some(wa::message::call_log_message::CallOutcome::MISSED)
    {
        "missed_call"
    } else if base.call_log_messsage.is_set() || base.scheduled_call_creation_message.is_set() {
        "call"
    } else if base.group_invite_message.is_set() {
        "group_invite"
    } else if base.newsletter_admin_invite_message.is_set() {
        "newsletter_admin_invite"
    } else if base.template_message.is_set() || base.highly_structured_message.is_set() {
        "template"
    } else if base.template_button_reply_message.is_set() {
        "template_reply"
    } else if base.buttons_message.is_set() {
        "buttons"
    } else if base.buttons_response_message.is_set() {
        "buttons_response"
    } else if base.list_message.is_set() {
        "list"
    } else if base.list_response_message.is_set() {
        "list_response"
    } else if base.interactive_message.is_set() {
        "interactive"
    } else if base.interactive_response_message.is_set() || base.question_response_message.is_set()
    {
        "interactive_response"
    } else if wacore::scheduled::ScheduledMessage::from_message(message).is_some() {
        KIND_SCHEDULED_MESSAGE
    } else {
        "unknown"
    }
}

/// Kind label for a placeholder row of a message we could not decrypt.
pub(crate) const KIND_UNDECRYPTABLE: &str = "undecryptable";

/// Kind label for a scheduled message's sealed envelope, kept until the
/// server releases its reveal key. Named for the content (the wire meta
/// calls it `scheduled_message`), not `pending`, which already means an
/// outgoing send still in flight in [`MessageStatus`](crate::types::MessageStatus).
/// The envelope proto stays on the row so the reveal can open it in place.
pub(crate) const KIND_SCHEDULED_MESSAGE: &str = "scheduled_message";

/// Kind label for an `<unavailable>` fanout, or `None` when the failure is the
/// ordinary kind a retry can still resolve.
///
/// The three unrecoverable subtypes are content the phone will never hand to a
/// companion, so their rows are permanent by design — a frontend has to render
/// them as their own thing (WA Web's one-time chip, for view-once) rather than
/// as "waiting for this message", and it can only do that if the store keeps
/// the distinction the wire made.
///
/// Deliberately re-stated here instead of forwarding `UnavailableType::as_str`:
/// that string is the wire value and belongs to the protocol, while these are
/// on-disk labels that must not move when a wire attribute is renamed.
pub(crate) fn unavailable_kind(unavailable_type: UnavailableType) -> Option<&'static str> {
    match unavailable_type {
        UnavailableType::ViewOnce => Some(MessageKind::ViewOnce.as_str()),
        UnavailableType::Hosted => Some(MessageKind::Hosted.as_str()),
        UnavailableType::Bot => Some(MessageKind::Bot.as_str()),
        // A plain fanout stays recoverable; PDO may still fill it in.
        UnavailableType::Unknown => None,
    }
}

/// Unwrap message containers using the same precedence for every consumer.
/// Repeating the pass handles valid nested combinations (for example a group
/// mention around an associated child around a future-proof poll).
pub fn normalized_message(message: &wa::Message) -> &wa::Message {
    message_layers(message).last().unwrap_or(message)
}

/// One peel step, in the engine's order: `device_sent_message`, then the
/// classified future-proof wrappers, then `edited_message`, matching
/// `for_each_base_wrapper!` in the engine's `wacore/src/proto_helpers.rs`.
/// The drift test in this module mirrors the same list against
/// `MessageExt::get_base_message`; keep both in step when the engine adds a
/// wrapper.
pub(crate) fn message_layers(msg: &wa::Message) -> impl Iterator<Item = &wa::Message> {
    std::iter::successors(Some(msg), |&base| {
        base.device_sent_message
            .as_option()
            .and_then(|w| w.message.as_option())
            .or_else(|| {
                [
                    &base.ephemeral_message,
                    &base.view_once_message,
                    &base.view_once_message_v2,
                    &base.view_once_message_v2_extension,
                    &base.document_with_caption_message,
                    &base.group_mentioned_message,
                    &base.bot_invoke_message,
                    &base.associated_child_message,
                    &base.poll_creation_option_image_message,
                    &base.event_cover_image,
                    &base.group_status_message,
                    &base.group_status_message_v2,
                    &base.group_status_mention_message,
                    &base.status_add_yours,
                    &base.status_mention_message,
                    &base.question_message,
                    &base.question_reply_message,
                    &base.spoiler_message,
                    &base.lottie_sticker_message,
                    &base.audio_sticker_message,
                    &base.limit_sharing_message,
                    &base.newsletter_admin_profile_message,
                    &base.newsletter_admin_profile_message_v2,
                    &base.poll_creation_message_v4,
                    &base.bot_forwarded_message,
                    &base.edited_message,
                ]
                .into_iter()
                .find_map(|w| w.as_option().and_then(|w| w.message.as_option()))
            })
    })
    .take(33)
}

pub fn view_once_kind(message: &wa::Message) -> Option<oxidezap_core::ViewOnceKind> {
    use oxidezap_core::ViewOnceKind as K;
    let mut base = message;
    let mut wrapped = false;
    for layer in message_layers(message) {
        wrapped |= layer.view_once_message.is_set()
            || layer.view_once_message_v2.is_set()
            || layer.view_once_message_v2_extension.is_set();
        base = layer;
    }
    if !wrapped
        && ![
            base.image_message.as_option().and_then(|m| m.view_once),
            base.video_message.as_option().and_then(|m| m.view_once),
            base.audio_message.as_option().and_then(|m| m.view_once),
            base.extended_text_message
                .as_option()
                .and_then(|m| m.view_once),
        ]
        .contains(&Some(true))
    {
        return None;
    }
    Some(if base.image_message.is_set() {
        K::Image
    } else if base.video_message.is_set() {
        K::Video
    } else if base.audio_message.is_set() {
        K::Audio
    } else if base.document_message.is_set() {
        K::Document
    } else if base.text_content().is_some() {
        K::Text
    } else {
        K::Unknown
    })
}

/// Association carried on any message layer, such as media albums, motion
/// photos, or dual-upload renditions.
pub fn message_association(msg: &wa::Message) -> Option<&wa::MessageAssociation> {
    message_layers(msg)
        .filter_map(|layer| {
            layer
                .message_context_info
                .as_option()?
                .message_association
                .as_option()
        })
        .last()
}

/// Parent key carried by a dual-upload image or video. The engine can deliver
/// the media unwrapped with its context, or retain context on a carrier.
pub fn rendition_parent_key(msg: &wa::Message) -> Option<&wa::MessageKey> {
    use wa::message_association::AssociationType as Type;
    let association = message_association(msg)?;
    let base = normalized_message(msg);
    let media_matches = match association.association_type? {
        Type::HD_IMAGE_DUAL_UPLOAD => base.image_message.is_set(),
        Type::HD_VIDEO_DUAL_UPLOAD
        | Type::HEVC_VIDEO_DUAL_UPLOAD
        | Type::AV1_VIDEO_DUAL_UPLOAD
        | Type::STREAMED_HD_VIDEO_DUAL_UPLOAD => base.video_message.is_set(),
        _ => false,
    };
    let key = association.parent_message_key.as_option()?;
    (media_matches && key.id.as_deref().is_some_and(|id| !id.is_empty())).then_some(key)
}

/// Shared poll-creation detector for classification and storage compaction.
pub fn poll_creation_message(message: &wa::Message) -> Option<&wa::message::PollCreationMessage> {
    let base = normalized_message(message);
    base.poll_creation_message_v6
        .as_option()
        .or_else(|| base.poll_creation_message_v5.as_option())
        .or_else(|| {
            base.poll_creation_message_v4
                .as_option()
                .and_then(|v| v.message.as_option())
                .and_then(|m| {
                    let normalized = normalized_message(m);
                    normalized
                        .poll_creation_message
                        .as_option()
                        .or_else(|| normalized.poll_creation_message_v2.as_option())
                        .or_else(|| normalized.poll_creation_message_v3.as_option())
                })
        })
        .or_else(|| base.poll_creation_message_v3.as_option())
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message.as_option())
}

/// Legacy textual poll formats currently supported by session voting. V5/V6
/// are still classified and retained, but intentionally do not become votable
/// until their extended option/capability semantics are implemented.
pub fn supported_poll_creation_message(
    message: &wa::Message,
) -> Option<&wa::message::PollCreationMessage> {
    let base = normalized_message(message);
    base.poll_creation_message_v3
        .as_option()
        .or_else(|| base.poll_creation_message_v2.as_option())
        .or_else(|| base.poll_creation_message.as_option())
}

/// Payloads that are bookkeeping for something else, not a message.
///
/// A vote, an encrypted reaction or comment, a pin, a keep-in-chat — each
/// amends a row somewhere rather than adding one. They reach `message_kind`
/// as "unknown" and `has_any_content` as content, so each used to insert a
/// row, raise the chat to the top of the list with a blank preview, and add
/// one to a badge nobody could clear, because no bubble corresponds to it.
pub(crate) fn is_control_carrier(base: &wa::Message) -> bool {
    base.poll_update_message.is_set()
        || base.enc_reaction_message.is_set()
        || base.enc_comment_message.is_set()
        || base.enc_event_response_message.is_set()
        || base.keep_in_chat_message.is_set()
        || base.sticker_sync_rmr_message.is_set()
        || base.placeholder_message.is_set()
        || base.status_notification_message.is_set()
}

/// Classify one decrypted message into its materialization op.
pub(crate) fn classify(msg: &wa::Message) -> MessageOp {
    let base = normalized_message(msg);

    if let Some(pin) = base.pin_in_chat_message.as_option() {
        let target_msg_id = pin
            .key
            .as_option()
            .and_then(|k| k.id.clone())
            .filter(|id| !id.is_empty());
        let pin_type = match pin.r#type {
            Some(wa::message::pin_in_chat_message::Type::PIN_FOR_ALL) => Some(PinOpKind::Pin),
            Some(wa::message::pin_in_chat_message::Type::UNPIN_FOR_ALL) => Some(PinOpKind::Unpin),
            _ => None,
        };
        if let (Some(target_msg_id), Some(pin_type)) = (target_msg_id, pin_type) {
            let duration_secs = message_layers(msg)
                .filter_map(|layer| {
                    layer
                        .message_context_info
                        .as_option()?
                        .message_add_on_duration_in_secs
                })
                .last();
            return MessageOp::PinInChat(PinInChatOp {
                target_msg_id,
                pin_type,
                sender_ts_ms: pin.sender_timestamp_ms,
                duration_secs,
            });
        }
        return MessageOp::Ignore;
    }

    if let Some(rsvp) = base.enc_event_response_message.as_option() {
        if let Some(id) = rsvp
            .event_creation_message_key
            .as_option()
            .and_then(|key| key.id.as_deref())
            .filter(|id| !id.is_empty())
            && let (Some(data), Some(iv)) = (&rsvp.enc_payload, &rsvp.enc_iv)
            && (16..=4096).contains(&data.len())
            && iv.len() == 12
        {
            return MessageOp::EventResponse {
                event_id: id.to_owned(),
                enc_payload: data.clone(),
                enc_iv: iv.clone(),
            };
        }
        return MessageOp::Ignore;
    }

    if let Some(poll_update) = base.poll_update_message.as_option() {
        let poll_msg_id = poll_update
            .poll_creation_message_key
            .as_option()
            .and_then(|k| k.id.clone())
            .filter(|id| !id.is_empty());
        let vote = poll_update.vote.as_option();
        let enc_payload = vote.and_then(|v| v.enc_payload.clone()).unwrap_or_default();
        let enc_iv = vote.and_then(|v| v.enc_iv.clone()).unwrap_or_default();
        if let Some(poll_msg_id) = poll_msg_id
            && !enc_payload.is_empty()
            && !enc_iv.is_empty()
        {
            return MessageOp::PollVote {
                poll_msg_id,
                enc_payload,
                enc_iv,
                sender_ts_ms: poll_update.sender_timestamp_ms.unwrap_or(0),
            };
        }
        return MessageOp::Ignore;
    }

    if let Some(reaction) = base.reaction_message.as_option() {
        let Some(target_id) = reaction.key.as_option().and_then(|k| k.id.clone()) else {
            return MessageOp::Ignore;
        };
        return MessageOp::Reaction {
            target_id,
            emoji: reaction.text.clone().unwrap_or_default(),
        };
    }

    if let Some(target_id) = sticker_annotation_target_id(msg) {
        return MessageOp::Reaction {
            target_id,
            emoji: sticker_reaction_emoji(base),
        };
    }

    if let Some(pm) = base.protocol_message.as_option() {
        use wa::message::protocol_message::Type as ProtocolType;
        let target_id = pm.key.as_option().and_then(|k| k.id.clone());
        match (pm.r#type, target_id) {
            (Some(ProtocolType::REVOKE), Some(target_id)) => {
                let key = pm.key.as_option();
                return MessageOp::Revoke {
                    target_id,
                    target_from_me: key.and_then(|k| k.from_me).unwrap_or(false),
                    target_participant: key.and_then(|k| k.participant.clone()),
                };
            }
            (Some(ProtocolType::MESSAGE_UNSCHEDULE), Some(target_id)) => {
                let key = pm.key.as_option();
                return MessageOp::Unschedule {
                    target_id,
                    target_from_me: key.and_then(|k| k.from_me).unwrap_or(false),
                    target_participant: key.and_then(|k| k.participant.clone()),
                };
            }
            (Some(ProtocolType::MESSAGE_EDIT), Some(target_id)) => {
                if let Some(edited) = pm.edited_message.as_option() {
                    let (new_kind, new_text) = storage_projection(edited);
                    return MessageOp::Edit {
                        target_id,
                        new_text,
                        new_kind,
                        new_proto: waproto::codec::message_to_vec(edited),
                        sender_timestamp_ms: pm.timestamp_ms,
                    };
                }
                return MessageOp::Ignore;
            }
            // Key shares, history-sync notifications, peer data requests, ...
            _ => return MessageOp::Ignore,
        }
    }

    if base.message_history_bundle.is_set() {
        return MessageOp::HistoryBundle;
    }

    if is_control_carrier(base) {
        return MessageOp::Ignore;
    }

    let (kind, text) = storage_projection(msg);
    if kind == "unknown" && !has_any_content(base) {
        // Bare senderKeyDistribution / messageContextInfo carriers.
        return MessageOp::Ignore;
    }
    MessageOp::Store { kind, text }
}

/// Keep the original proto for an explicit reveal. The columns used by FTS,
/// chat previews, gallery queries and bulk downloads carry only a label.
pub fn storage_projection(message: &wa::Message) -> (&'static str, Option<String>) {
    if let Some(kind) = view_once_kind(message) {
        return ("view_once", Some(kind.preview()));
    }
    let base = normalized_message(message);
    (message_kind(base), extract_text(base))
}

/// Text projection for list previews and full-text search: body text or media
/// caption.
pub(crate) fn extract_text(base: &wa::Message) -> Option<String> {
    if let Some(notice) = base.message_history_notice.as_option() {
        let metadata = notice.message_history_metadata.as_option();
        return Some(
            match metadata.and_then(|m| m.message_count).filter(|n| *n >= 0) {
                Some(count) => {
                    let receivers = metadata.map_or(0, |m| m.history_receivers.len());
                    let messages = if count == 1 { "message" } else { "messages" };
                    let members = if receivers == 1 { "member" } else { "members" };
                    format!("Shared {count} earlier {messages} with {receivers} group {members}")
                }
                None => "Shared earlier messages with group members".into(),
            },
        );
    }
    if let Some(business) = crate::business_content(base) {
        let body = if business.body.is_empty() {
            business.header
        } else {
            business.body
        };
        return (!body.is_empty()).then_some(body);
    }
    if let Some(event) = base.event_message.as_option() {
        let name = event.name.as_deref().unwrap_or("").trim();
        let desc = event.description.as_deref().unwrap_or("").trim();
        if !name.is_empty() {
            return Some(if desc.is_empty() {
                name.to_owned()
            } else {
                format!("{name}\n{desc}")
            });
        }
    }
    if let Some(invite) = base.newsletter_admin_invite_message.as_option() {
        let name = invite
            .newsletter_name
            .as_deref()
            .unwrap_or("Channel")
            .trim();
        let caption = invite.caption.as_deref().unwrap_or("").trim();
        return Some(if caption.is_empty() {
            format!("Channel admin invite: {name}")
        } else {
            format!("Channel admin invite: {name}\n{caption}")
        });
    }
    if let Some(call) = base.call_log_messsage.as_option() {
        let is_video = call.is_video.unwrap_or(false);
        let kind_word = if is_video { "video call" } else { "voice call" };
        let label = match call.call_outcome {
            Some(wa::message::call_log_message::CallOutcome::MISSED) => {
                format!("Missed {kind_word}")
            }
            Some(wa::message::call_log_message::CallOutcome::REJECTED) => {
                format!("Declined {kind_word}")
            }
            Some(wa::message::call_log_message::CallOutcome::FAILED) => {
                format!("Failed {kind_word}")
            }
            Some(wa::message::call_log_message::CallOutcome::ONGOING) => {
                format!(
                    "{} · In call",
                    if is_video { "Video call" } else { "Voice call" }
                )
            }
            Some(wa::message::call_log_message::CallOutcome::CONNECTED) => {
                let dur = call.duration_secs.unwrap_or(0);
                if dur > 0 {
                    format!(
                        "{} ({}s)",
                        if is_video { "Video call" } else { "Voice call" },
                        dur
                    )
                } else if is_video {
                    "Video call".to_string()
                } else {
                    "Voice call".to_string()
                }
            }
            _ => {
                if is_video {
                    "Video call".to_string()
                } else {
                    "Voice call".to_string()
                }
            }
        };
        return Some(label);
    }
    if let Some(sc) = base.scheduled_call_creation_message.as_option() {
        let title = sc.title.as_deref().unwrap_or("Scheduled call").trim();
        return Some(format!("Scheduled call: {title}"));
    }
    if let Some(album) = base.album_message.as_option() {
        let total = u64::from(album.expected_image_count.unwrap_or(0))
            + u64::from(album.expected_video_count.unwrap_or(0));
        return Some(format!("Album ({total} items)"));
    }
    crate::sticker_pack_text(base).or_else(|| {
        base.text_content()
            .or_else(|| base.get_caption())
            .map(str::to_owned)
            .or_else(|| crate::shared_contacts_text(base))
    })
}

/// Whether the unwrapped message carries anything a chat log should show.
/// Guards against storing rows for pure-bookkeeping payloads that classify as
/// "unknown". Decided structurally: strip the bookkeeping carriers and check
/// whether ANY other field remains set, so an unclassified-but-real bubble
/// (e.g. a future WA message type) that also carries `message_context_info`
/// is still stored.
fn has_any_content(base: &wa::Message) -> bool {
    let mut probe = base.clone();
    probe.sender_key_distribution_message = Default::default();
    probe.fast_ratchet_key_sender_key_distribution_message = Default::default();
    probe.message_context_info = Default::default();
    // Encoded emptiness, not PartialEq: presence of an empty submessage still
    // costs wire bytes, while protobuf's equality folds it into "absent".
    waproto::codec::message_encoded_len(&probe) > 0
}

/// Target message ID when `msg` is a WebP sticker reaction (`StickerAnnotation`).
fn sticker_annotation_target_id(msg: &wa::Message) -> Option<String> {
    let base = normalized_message(msg);
    if !base.sticker_message.is_set() {
        return None;
    }
    let assoc = message_association(msg)?;
    if assoc.association_type != Some(wa::message_association::AssociationType::StickerAnnotation) {
        return None;
    }
    assoc
        .parent_message_key
        .as_option()?
        .id
        .clone()
        .filter(|id| !id.is_empty())
}

/// The stored form of a sticker reaction: the sticker's thumbnail bytes in
/// the `webp:<base64>` spelling front ends already render (they sniff the
/// actual image format), falling back to the `[sticker]` placeholder only
/// when the payload carries no thumbnail. Storing just the placeholder —
/// the old behavior — threw the sticker away permanently on every path
/// that cannot download it first, history sync above all: the live session
/// downloads the full WebP and records it over this with a newer timestamp,
/// so the thumbnail is the floor, not the ceiling.
pub fn sticker_reaction_emoji(base: &wa::Message) -> String {
    match base
        .sticker_message
        .as_option()
        .and_then(|sticker| sticker.png_thumbnail.as_deref())
        .filter(|thumb| !thumb.is_empty())
    {
        Some(thumb) => format!("webp:{}", oxidezap_core::base64::encode(thumb)),
        None => "[sticker]".to_string(),
    }
}

/// Whether the live session should suppress a standalone bubble. Control
/// messages amend other rows. Media renditions keep a retrievable payload
/// but belong to the timeline entry identified by their parent key.
#[must_use]
pub fn is_control_only(msg: &wa::Message) -> bool {
    let base = normalized_message(msg);
    is_control_carrier(base)
        || base.pin_in_chat_message.is_set()
        || base.message_history_bundle.is_set()
        || match message_kind(base) {
            KIND_SCHEDULED_MESSAGE | "history_notice" => true,
            "unknown" => !has_any_content(base),
            _ => false,
        }
        || rendition_parent_key(msg).is_some()
        || sticker_annotation_target_id(msg).is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use wacore::proto_helpers::MessageBuilderExt;
    use waproto::protobuf::MessageField;

    fn key_for(id: &str) -> MessageField<wa::MessageKey> {
        MessageField::some({
            let mut constructed: wa::MessageKey = Default::default();
            constructed.id = Some(id.into());
            constructed
        })
    }

    #[test]
    fn view_once_never_indexes_text_or_captions_as_shared_media() {
        let mut wrapped = wa::Message::default();
        wrapped.view_once_message_v2_extension =
            MessageField::some(fp_wrap(image_with_caption("private")));
        let mut outer = wa::Message::default();
        outer.ephemeral_message = MessageField::some(fp_wrap(wrapped));
        assert_eq!(store_result(&outer), ("view_once", Some("① Photo".into())));

        let mut inline = wa::Message::default();
        let mut body = wa::message::ExtendedTextMessage::default();
        body.text = Some("private".into());
        body.view_once = Some(true);
        inline.extended_text_message = MessageField::some(body);
        assert_eq!(store_result(&inline), ("view_once", Some("① Text".into())));
    }

    #[test]
    fn classifies_plain_text() {
        let msg = wa::Message::text("hello");
        match classify(&msg) {
            MessageOp::Store { kind, text } => {
                assert_eq!(kind, "text");
                assert_eq!(text.as_deref(), Some("hello"));
            }
            other => panic!("expected Store, got {other:?}"),
        }
    }

    #[test]
    fn classifies_ephemeral_wrapped_text() {
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.ephemeral_message = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::from_box(Box::new(wa::Message::text("secret")));
                constructed
            });
            constructed
        };
        match classify(&msg) {
            MessageOp::Store { kind, text } => {
                assert_eq!(kind, "text");
                assert_eq!(text.as_deref(), Some("secret"));
            }
            other => panic!("expected Store, got {other:?}"),
        }
    }

    fn store_result(msg: &wa::Message) -> (&'static str, Option<String>) {
        match classify(msg) {
            MessageOp::Store { kind, text } => (kind, text),
            other => panic!("expected Store, got {other:?}"),
        }
    }

    #[test]
    fn classifies_hydrated_template_via_field() {
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.template_message = MessageField::some({
                let mut constructed: wa::message::TemplateMessage = Default::default();
                constructed.hydrated_template = MessageField::some({
                    let mut constructed: wa::message::template_message::HydratedFourRowTemplate =
                        Default::default();
                    constructed.hydrated_content_text =
                        Some("Dear customer, your bill is ready".into());
                    constructed.hydrated_footer_text = Some("footer stays display-side".into());
                    constructed
                });
                constructed
            });
            constructed
        };
        let (kind, text) = store_result(&msg);
        assert_eq!(kind, "template");
        assert_eq!(text.as_deref(), Some("Dear customer, your bill is ready"));
    }

    #[test]
    fn classifies_hydrated_template_via_format_oneof() {
        use wa::message::template_message::Format;
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.template_message = MessageField::some({
                let mut constructed: wa::message::TemplateMessage = Default::default();
                constructed.format = Some(Format::HydratedFourRowTemplate(Box::new({
                    let mut constructed: wa::message::template_message::HydratedFourRowTemplate =
                        Default::default();
                    constructed.hydrated_content_text = Some("Your OTP is 000000".into());
                    constructed
                })));
                constructed
            });
            constructed
        };
        let (kind, text) = store_result(&msg);
        assert_eq!(kind, "template");
        assert_eq!(text.as_deref(), Some("Your OTP is 000000"));
    }

    /// Non-hydrated template (placeholders not filled): stored as a template
    /// row, just without extractable text.
    #[test]
    fn template_without_hydrated_content_stores_with_null_text() {
        use wa::message::template_message::Format;
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.template_message = MessageField::some({
                let mut constructed: wa::message::TemplateMessage = Default::default();
                constructed.format = Some(Format::FourRowTemplate(Box::default()));
                constructed
            });
            constructed
        };
        let (kind, text) = store_result(&msg);
        assert_eq!(kind, "template");
        assert!(text.is_none());
    }

    #[test]
    fn classifies_buttons_list_and_interactive_bodies() {
        let buttons = {
            let mut constructed: wa::Message = Default::default();
            constructed.buttons_message = MessageField::some({
                let mut constructed: wa::message::ButtonsMessage = Default::default();
                constructed.content_text = Some("Choose an option".into());
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&buttons),
            ("buttons", Some("Choose an option".to_owned()))
        );

        let list = {
            let mut constructed: wa::Message = Default::default();
            constructed.list_message = MessageField::some({
                let mut constructed: wa::message::ListMessage = Default::default();
                constructed.description = Some("Pick a plan".into());
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&list),
            ("list", Some("Pick a plan".to_owned()))
        );

        let interactive = {
            let mut constructed: wa::Message = Default::default();
            constructed.interactive_message = MessageField::some({
                let mut constructed: wa::message::InteractiveMessage = Default::default();
                constructed.body = MessageField::some({
                    let mut constructed: wa::message::interactive_message::Body =
                        Default::default();
                    constructed.text = Some("Confirm your order".into());
                    constructed
                });
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&interactive),
            ("interactive", Some("Confirm your order".to_owned()))
        );
    }

    #[test]
    fn future_button_response_keeps_kind_without_inventing_display_text() {
        // Message.buttonsResponseMessage is field 43. Its nested field 99
        // represents a response arm that this generated schema does not know.
        let bytes = [
            0xda, 0x02, 0x09, 0x9a, 0x06, 0x06, b'f', b'u', b't', b'u', b'r', b'e',
        ];
        let message = waproto::codec::message_decode(&bytes).unwrap();
        assert_eq!(store_result(&message), ("buttons_response", None));
    }

    #[test]
    fn classifies_business_response_messages() {
        use wa::message::buttons_response_message::Response;
        let buttons_resp = {
            let mut constructed: wa::Message = Default::default();
            constructed.buttons_response_message = MessageField::some({
                let mut constructed: wa::message::ButtonsResponseMessage = Default::default();
                constructed.response = Some(Response::SelectedDisplayText("Yes, confirm".into()));
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&buttons_resp),
            ("buttons_response", Some("Yes, confirm".to_owned()))
        );

        let list_resp = {
            let mut constructed: wa::Message = Default::default();
            constructed.list_response_message = MessageField::some({
                let mut constructed: wa::message::ListResponseMessage = Default::default();
                constructed.title = Some("Basic plan".into());
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&list_resp),
            ("list_response", Some("Basic plan".to_owned()))
        );

        let tpl_reply = {
            let mut constructed: wa::Message = Default::default();
            constructed.template_button_reply_message = MessageField::some({
                let mut constructed: wa::message::TemplateButtonReplyMessage = Default::default();
                constructed.selected_display_text = Some("Track order".into());
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&tpl_reply),
            ("template_reply", Some("Track order".to_owned()))
        );

        let interactive_resp = {
            let mut constructed: wa::Message = Default::default();
            constructed.interactive_response_message = MessageField::some({
                let mut constructed: wa::message::InteractiveResponseMessage = Default::default();
                constructed.body = MessageField::some({
                    let mut constructed: wa::message::interactive_response_message::Body =
                        Default::default();
                    constructed.text = Some("flow reply".into());
                    constructed
                });
                constructed
            });
            constructed
        };
        assert_eq!(
            store_result(&interactive_resp),
            ("interactive_response", Some("flow reply".to_owned()))
        );
    }

    #[test]
    fn classifies_image_with_caption() {
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.image_message = MessageField::some({
                let mut constructed: wa::message::ImageMessage = Default::default();
                constructed.caption = Some("look".into());
                constructed
            });
            constructed
        };
        match classify(&msg) {
            MessageOp::Store { kind, text } => {
                assert_eq!(kind, "image");
                assert_eq!(text.as_deref(), Some("look"));
            }
            other => panic!("expected Store, got {other:?}"),
        }
    }

    #[test]
    fn ptt_and_audio_are_distinct() {
        let ptt = {
            let mut constructed: wa::Message = Default::default();
            constructed.audio_message = MessageField::some({
                let mut constructed: wa::message::AudioMessage = Default::default();
                constructed.ptt = Some(true);
                constructed
            });
            constructed
        };
        let audio = {
            let mut constructed: wa::Message = Default::default();
            constructed.audio_message = MessageField::some(wa::message::AudioMessage::default());
            constructed
        };
        assert_eq!(message_kind(&ptt), "ptt");
        assert_eq!(message_kind(&audio), "audio");
    }

    #[test]
    fn album_count_preserves_both_unsigned_fields() {
        let mut header = wa::message::AlbumMessage::default();
        header.expected_image_count = Some(u32::MAX);
        header.expected_video_count = Some(1);
        let mut msg = wa::Message::default();
        msg.album_message = MessageField::some(header);
        assert_eq!(
            extract_text(&msg).as_deref(),
            Some("Album (4294967296 items)")
        );
    }

    #[test]
    fn poll_album_and_product_kinds_share_wrapper_normalization() {
        let v5 = {
            let mut constructed: wa::Message = Default::default();
            constructed.poll_creation_message_v5 = MessageField::some(Default::default());
            constructed
        };
        let v6 = {
            let mut constructed: wa::Message = Default::default();
            constructed.poll_creation_message_v6 = MessageField::some(Default::default());
            constructed
        };
        for poll in [&v5, &v6] {
            assert_eq!(message_kind(poll), "poll");
            assert_eq!(MessageKind::of(poll), MessageKind::Poll);
            assert!(supported_poll_creation_message(poll).is_none());
        }

        let album = {
            let mut constructed: wa::Message = Default::default();
            constructed.album_message = MessageField::some(Default::default());
            constructed
        };
        assert_eq!(message_kind(&album), "album");
        let product = {
            let mut constructed: wa::Message = Default::default();
            constructed.product_message = MessageField::some(Default::default());
            constructed
        };
        assert_eq!(message_kind(&product), "product");

        let nested = {
            let mut constructed: wa::Message = Default::default();
            constructed.associated_child_message = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::some({
                    let mut constructed: wa::Message = Default::default();
                    constructed.group_mentioned_message = MessageField::some({
                        let mut constructed: wa::message::FutureProofMessage = Default::default();
                        constructed.message = MessageField::some(album);
                        constructed
                    });
                    constructed
                });
                constructed
            });
            constructed
        };
        assert_eq!(message_kind(&nested), "album");
    }

    #[test]
    fn classifies_reaction_add_and_remove() {
        let add = {
            let mut constructed: wa::Message = Default::default();
            constructed.reaction_message = MessageField::some({
                let mut constructed: wa::message::ReactionMessage = Default::default();
                constructed.key = key_for("MSG1");
                constructed.text = Some("👍".into());
                constructed
            });
            constructed
        };
        match classify(&add) {
            MessageOp::Reaction { target_id, emoji } => {
                assert_eq!(target_id, "MSG1");
                assert_eq!(emoji, "👍");
            }
            other => panic!("expected Reaction, got {other:?}"),
        }

        let remove = {
            let mut constructed: wa::Message = Default::default();
            constructed.reaction_message = MessageField::some({
                let mut constructed: wa::message::ReactionMessage = Default::default();
                constructed.key = key_for("MSG1");
                constructed.text = Some(String::new());
                constructed
            });
            constructed
        };
        match classify(&remove) {
            MessageOp::Reaction { emoji, .. } => assert!(emoji.is_empty()),
            other => panic!("expected Reaction, got {other:?}"),
        }
    }

    #[test]
    fn reaction_without_target_key_is_ignored() {
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.reaction_message = MessageField::some({
                let mut constructed: wa::message::ReactionMessage = Default::default();
                constructed.text = Some("👍".into());
                constructed
            });
            constructed
        };
        assert!(matches!(classify(&msg), MessageOp::Ignore));
    }

    #[test]
    fn classifies_revoke_and_edit() {
        use wa::message::protocol_message::Type as ProtocolType;
        let revoke = {
            let mut constructed: wa::Message = Default::default();
            constructed.protocol_message = MessageField::some({
                let mut constructed: wa::message::ProtocolMessage = Default::default();
                constructed.key = key_for("MSG2");
                constructed.r#type = Some(ProtocolType::REVOKE);
                constructed
            });
            constructed
        };
        assert!(matches!(
            classify(&revoke),
            MessageOp::Revoke { target_id, .. } if target_id == "MSG2"
        ));

        let edit = {
            let mut constructed: wa::Message = Default::default();
            constructed.protocol_message = MessageField::some({
                let mut constructed: wa::message::ProtocolMessage = Default::default();
                constructed.key = key_for("MSG3");
                constructed.r#type = Some(ProtocolType::MESSAGE_EDIT);
                constructed.edited_message = MessageField::from_box(Box::new({
                    let mut constructed: wa::Message = Default::default();
                    constructed.group_mentioned_message = MessageField::some({
                        let mut constructed: wa::message::FutureProofMessage = Default::default();
                        constructed.message = MessageField::some(wa::Message::text("fixed"));
                        constructed
                    });
                    constructed
                }));
                constructed
            });
            constructed
        };
        match classify(&edit) {
            MessageOp::Edit {
                target_id,
                new_text,
                new_kind,
                new_proto,
                ..
            } => {
                assert_eq!(target_id, "MSG3");
                assert_eq!(new_text.as_deref(), Some("fixed"));
                assert_eq!(new_kind, "text");
                assert!(!new_proto.is_empty());
            }
            other => panic!("expected Edit, got {other:?}"),
        }
    }

    /// A sealed scheduled envelope (the engine's AES-GCM test vector, which
    /// opens to the text "hey" under the key 0..32): content the store keeps
    /// but cannot read yet, so its own kind rather than `unknown`.
    fn scheduled_envelope() -> wa::Message {
        use wa::message::conditional_reveal_message::ConditionalRevealMessageType;
        let mut constructed: wa::Message = Default::default();
        constructed.conditional_reveal_message = MessageField::some({
            let mut reveal: wa::message::ConditionalRevealMessage = Default::default();
            reveal.conditional_reveal_message_type =
                Some(ConditionalRevealMessageType::SCHEDULED_MESSAGE);
            reveal.reveal_key_id = Some("vector-key".into());
            reveal.enc_iv = Some(vec![0x5a; 12]);
            reveal.enc_payload = Some(vec![
                0x8d, 0x33, 0x8c, 0x3b, 0xcb, 0x28, 0x6b, 0x3e, 0x8b, 0xa2, 0xda, 0x1a, 0x3e, 0x1a,
                0x8e, 0xa7, 0xf4, 0x69, 0x99, 0x6d, 0xd3,
            ]);
            reveal
        });
        constructed
    }

    #[test]
    fn classifies_conditional_reveal_envelope_as_scheduled_not_unknown() {
        let msg = scheduled_envelope();
        assert_eq!(message_kind(&msg), "scheduled_message");
        assert_eq!(MessageKind::of(&msg), MessageKind::ScheduledMessage);
        assert!(is_control_only(&msg));
        assert_eq!(store_result(&msg), ("scheduled_message", None));
    }

    #[test]
    fn classifies_message_unschedule() {
        use wa::message::protocol_message::Type as ProtocolType;
        let cancel = {
            let mut constructed: wa::Message = Default::default();
            constructed.protocol_message = MessageField::some({
                let mut constructed: wa::message::ProtocolMessage = Default::default();
                constructed.key = key_for("MSG4");
                constructed.r#type = Some(ProtocolType::MESSAGE_UNSCHEDULE);
                constructed
            });
            constructed
        };
        assert!(matches!(
            classify(&cancel),
            MessageOp::Unschedule { target_id, .. } if target_id == "MSG4"
        ));
    }

    #[test]
    fn bookkeeping_only_messages_are_ignored() {
        let skdm_only = {
            let mut constructed: wa::Message = Default::default();
            constructed.sender_key_distribution_message =
                MessageField::some(wa::message::SenderKeyDistributionMessage::default());
            constructed
        };
        assert!(matches!(classify(&skdm_only), MessageOp::Ignore));
        assert!(is_control_only(&skdm_only));

        let key_share = {
            let mut constructed: wa::Message = Default::default();
            constructed.protocol_message = MessageField::some({
                let mut constructed: wa::message::ProtocolMessage = Default::default();
                constructed.r#type =
                    Some(wa::message::protocol_message::Type::APP_STATE_SYNC_KEY_SHARE);
                constructed
            });
            constructed
        };
        assert!(matches!(classify(&key_share), MessageOp::Ignore));
    }

    #[test]
    fn unknown_content_with_context_info_is_still_stored() {
        // A future/unclassified bubble type often carries message_context_info
        // (msg secrets); that must not demote it to bookkeeping-only.
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.send_payment_message =
                MessageField::some(wa::message::SendPaymentMessage::default());
            constructed.message_context_info =
                MessageField::some(wa::MessageContextInfo::default());
            constructed
        };
        match classify(&msg) {
            MessageOp::Store { kind, .. } => assert_eq!(kind, "unknown"),
            other => panic!("expected Store, got {other:?}"),
        }

        // While a PURE bookkeeping payload still has no bubble.
        let carrier_only = {
            let mut constructed: wa::Message = Default::default();
            constructed.sender_key_distribution_message =
                MessageField::some(wa::message::SenderKeyDistributionMessage::default());
            constructed.message_context_info =
                MessageField::some(wa::MessageContextInfo::default());
            constructed
        };
        assert!(matches!(classify(&carrier_only), MessageOp::Ignore));
        assert!(is_control_only(&carrier_only));
        assert!(!is_control_only(&msg));
    }

    #[test]
    fn unclassified_but_present_content_stores_as_unknown() {
        let msg = {
            let mut constructed: wa::Message = Default::default();
            constructed.send_payment_message =
                MessageField::some(wa::message::SendPaymentMessage::default());
            constructed
        };
        match classify(&msg) {
            MessageOp::Store { kind, .. } => assert_eq!(kind, "unknown"),
            other => panic!("expected Store, got {other:?}"),
        }
    }

    /// A poll update, a pin or a keep-in-chat carries nothing to draw. The
    /// live path published one as a `[Media]` bubble with an unread badge,
    /// and the store wrote no row for it, so the bubble and the badge went
    /// away at the next hydration having sent no receipt for either.
    #[test]
    fn a_control_carrier_is_not_a_bubble_on_either_path() {
        let poll = {
            let mut constructed: wa::Message = Default::default();
            constructed.poll_update_message =
                MessageField::some(wa::message::PollUpdateMessage::default());
            constructed
        };
        assert!(is_control_only(&poll));
        assert!(matches!(classify(&poll), MessageOp::Ignore));

        // And inside a wrapper `get_base_message` does not open, which is the
        // half a caller reaching for `get_base_message` alone would miss.
        let wrapped = {
            let mut constructed: wa::Message = Default::default();
            constructed.group_mentioned_message = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::some(poll);
                constructed
            });
            constructed
        };
        assert!(is_control_only(&wrapped));

        // An ordinary message is not, which is what keeps the skip off the
        // conversation.
        assert!(!is_control_only(&wa::Message::text("oi")));
    }

    fn image_with_caption(caption: &str) -> wa::Message {
        let mut constructed: wa::Message = Default::default();
        constructed.image_message = MessageField::some({
            let mut constructed: wa::message::ImageMessage = Default::default();
            constructed.caption = Some(caption.into());
            constructed
        });
        constructed
    }

    fn fp_wrap(inner: wa::Message) -> wa::message::FutureProofMessage {
        let mut constructed: wa::message::FutureProofMessage = Default::default();
        constructed.message = MessageField::some(inner);
        constructed
    }

    /// Drift guard for `message_layers`. This table must mirror the engine's
    /// `for_each_base_wrapper!` in `wacore/src/proto_helpers.rs` (the rev
    /// pinned in this repo's `Cargo.lock`), in the engine's order. When the
    /// engine adds a wrapper, add it here and in `message_layers`; this test
    /// fails if either side is missing an entry.
    #[test]
    fn every_engine_wrapper_reaches_its_content() {
        type WrapFn = fn(&mut wa::Message, wa::Message);
        let wrappers: &[(&str, WrapFn)] = &[
            ("device_sent_message", |m, inner| {
                m.device_sent_message = MessageField::some({
                    let mut constructed: wa::message::DeviceSentMessage = Default::default();
                    constructed.message = MessageField::some(inner);
                    constructed
                });
            }),
            ("ephemeral_message", |m, inner| {
                m.ephemeral_message = MessageField::some(fp_wrap(inner))
            }),
            ("view_once_message", |m, inner| {
                m.view_once_message = MessageField::some(fp_wrap(inner))
            }),
            ("view_once_message_v2", |m, inner| {
                m.view_once_message_v2 = MessageField::some(fp_wrap(inner))
            }),
            ("view_once_message_v2_extension", |m, inner| {
                m.view_once_message_v2_extension = MessageField::some(fp_wrap(inner))
            }),
            ("document_with_caption_message", |m, inner| {
                m.document_with_caption_message = MessageField::some(fp_wrap(inner))
            }),
            ("group_mentioned_message", |m, inner| {
                m.group_mentioned_message = MessageField::some(fp_wrap(inner))
            }),
            ("bot_invoke_message", |m, inner| {
                m.bot_invoke_message = MessageField::some(fp_wrap(inner))
            }),
            ("associated_child_message", |m, inner| {
                m.associated_child_message = MessageField::some(fp_wrap(inner))
            }),
            ("poll_creation_option_image_message", |m, inner| {
                m.poll_creation_option_image_message = MessageField::some(fp_wrap(inner))
            }),
            ("event_cover_image", |m, inner| {
                m.event_cover_image = MessageField::some(fp_wrap(inner))
            }),
            ("group_status_message", |m, inner| {
                m.group_status_message = MessageField::some(fp_wrap(inner))
            }),
            ("group_status_message_v2", |m, inner| {
                m.group_status_message_v2 = MessageField::some(fp_wrap(inner))
            }),
            ("group_status_mention_message", |m, inner| {
                m.group_status_mention_message = MessageField::some(fp_wrap(inner))
            }),
            ("status_add_yours", |m, inner| {
                m.status_add_yours = MessageField::some(fp_wrap(inner))
            }),
            ("status_mention_message", |m, inner| {
                m.status_mention_message = MessageField::some(fp_wrap(inner))
            }),
            ("question_message", |m, inner| {
                m.question_message = MessageField::some(fp_wrap(inner))
            }),
            ("question_reply_message", |m, inner| {
                m.question_reply_message = MessageField::some(fp_wrap(inner))
            }),
            ("spoiler_message", |m, inner| {
                m.spoiler_message = MessageField::some(fp_wrap(inner))
            }),
            ("lottie_sticker_message", |m, inner| {
                m.lottie_sticker_message = MessageField::some(fp_wrap(inner))
            }),
            ("audio_sticker_message", |m, inner| {
                m.audio_sticker_message = MessageField::some(fp_wrap(inner))
            }),
            ("limit_sharing_message", |m, inner| {
                m.limit_sharing_message = MessageField::some(fp_wrap(inner))
            }),
            ("newsletter_admin_profile_message", |m, inner| {
                m.newsletter_admin_profile_message = MessageField::some(fp_wrap(inner))
            }),
            ("newsletter_admin_profile_message_v2", |m, inner| {
                m.newsletter_admin_profile_message_v2 = MessageField::some(fp_wrap(inner))
            }),
            ("poll_creation_message_v4", |m, inner| {
                m.poll_creation_message_v4 = MessageField::some(fp_wrap(inner))
            }),
            ("bot_forwarded_message", |m, inner| {
                m.bot_forwarded_message = MessageField::some(fp_wrap(inner))
            }),
            ("edited_message", |m, inner| {
                m.edited_message = MessageField::some(fp_wrap(inner))
            }),
        ];
        assert_eq!(wrappers.len(), 27, "engine base wrapper count changed");

        for (name, wrap) in wrappers {
            let mut msg: wa::Message = Default::default();
            wrap(&mut msg, image_with_caption("inner image"));
            let normalized = normalized_message(&msg);
            assert!(
                normalized.image_message.is_set(),
                "{name} does not reach its content"
            );
            assert!(
                std::ptr::eq(normalized, msg.get_base_message()),
                "{name} disagrees with the engine unwrap"
            );
            assert_eq!(message_kind(&msg), "image", "{name}");
            let projection = if name.starts_with("view_once_") {
                ("view_once", Some("① Photo".to_owned()))
            } else {
                ("image", Some("inner image".to_owned()))
            };
            assert_eq!(store_result(&msg), projection, "{name}");
        }

        // Wrappers nest: peeling repeats until content, in engine order.
        let mut nested: wa::Message = Default::default();
        nested.question_message = MessageField::some(fp_wrap({
            let mut inner: wa::Message = Default::default();
            inner.ephemeral_message =
                MessageField::some(fp_wrap(image_with_caption("nested image")));
            inner
        }));
        assert_eq!(
            store_result(&nested),
            ("image", Some("nested image".to_owned()))
        );

        // A lottie envelope around a sticker classifies by the sticker it
        // carries, now that the unwrap reaches it.
        let mut sticker: wa::Message = Default::default();
        sticker.lottie_sticker_message = MessageField::some(fp_wrap({
            let mut inner: wa::Message = Default::default();
            inner.sticker_message = MessageField::some(wa::message::StickerMessage::default());
            inner
        }));
        assert_eq!(message_kind(&sticker), "sticker");
    }

    /// When several wrappers are present on one message, the engine picks
    /// the first in its order: `device_sent_message`, then the classified
    /// set, then `edited_message` last. Each case below carries different
    /// content under each wrapper, so a wrong order selects different
    /// content and fails. In particular the `edited_message` cases fail if
    /// `edited_message` moves back ahead of the classified wrappers, which
    /// is where it sat before this list matched the engine.
    #[test]
    fn competing_wrappers_follow_engine_order() {
        fn assert_engine_winner(msg: &wa::Message, case: &str, winner_caption: &str) {
            assert!(
                std::ptr::eq(normalized_message(msg), msg.get_base_message()),
                "{case} disagrees with the engine unwrap"
            );
            assert_eq!(
                store_result(msg),
                ("image", Some(winner_caption.to_owned())),
                "{case}"
            );
        }

        // device_sent_message beats the classified set.
        let mut msg: wa::Message = Default::default();
        msg.device_sent_message = MessageField::some({
            let mut constructed: wa::message::DeviceSentMessage = Default::default();
            constructed.message = MessageField::some(image_with_caption("device-sent wins"));
            constructed
        });
        msg.ephemeral_message = MessageField::some(fp_wrap(image_with_caption("ephemeral loses")));
        assert_engine_winner(&msg, "device_sent over ephemeral", "device-sent wins");

        // Within the classified set, the earlier wrapper wins.
        let mut msg: wa::Message = Default::default();
        msg.ephemeral_message = MessageField::some(fp_wrap(image_with_caption("ephemeral wins")));
        msg.group_mentioned_message =
            MessageField::some(fp_wrap(image_with_caption("group-mentioned loses")));
        assert_engine_winner(&msg, "ephemeral over group_mentioned", "ephemeral wins");

        // edited_message is last, behind every classified wrapper.
        let mut msg: wa::Message = Default::default();
        msg.group_mentioned_message =
            MessageField::some(fp_wrap(image_with_caption("group-mentioned wins")));
        msg.edited_message = MessageField::some(fp_wrap(image_with_caption("edited loses")));
        assert_engine_winner(&msg, "group_mentioned over edited", "group-mentioned wins");

        let mut msg: wa::Message = Default::default();
        msg.bot_forwarded_message =
            MessageField::some(fp_wrap(image_with_caption("bot-forwarded wins")));
        msg.edited_message = MessageField::some(fp_wrap(image_with_caption("edited loses")));
        assert_engine_winner(&msg, "bot_forwarded over edited", "bot-forwarded wins");

        // A competing outer wrapper beats an edited chain: the outer
        // ephemeral is checked before edited_message is opened at all.
        let mut msg: wa::Message = Default::default();
        msg.ephemeral_message =
            MessageField::some(fp_wrap(image_with_caption("outer ephemeral wins")));
        msg.edited_message = MessageField::some(fp_wrap({
            let mut inner: wa::Message = Default::default();
            inner.ephemeral_message =
                MessageField::some(fp_wrap(image_with_caption("edited chain loses")));
            inner
        }));
        assert_engine_winner(
            &msg,
            "outer ephemeral over edited chain",
            "outer ephemeral wins",
        );
    }

    /// The mention wrappers carry a `protocolMessage`, not renderable
    /// content. Peeling them lands on the same handling a bare protocol
    /// message gets (bookkeeping, no bubble) rather than a kind of their
    /// own, so they neither store nor badge.
    #[test]
    fn mention_wrappers_around_protocol_messages_are_ignored() {
        for wrap in [
            |m: &mut wa::Message, inner: wa::Message| {
                m.status_mention_message = MessageField::some(fp_wrap(inner))
            },
            |m: &mut wa::Message, inner: wa::Message| {
                m.group_status_mention_message = MessageField::some(fp_wrap(inner))
            },
        ] {
            let mut msg: wa::Message = Default::default();
            wrap(&mut msg, {
                let mut inner: wa::Message = Default::default();
                inner.protocol_message = MessageField::some({
                    let mut constructed: wa::message::ProtocolMessage = Default::default();
                    constructed.r#type =
                        Some(wa::message::protocol_message::Type::APP_STATE_SYNC_KEY_SHARE);
                    constructed
                });
                inner
            });
            assert_eq!(message_kind(&msg), "unknown");
            assert!(matches!(classify(&msg), MessageOp::Ignore));
        }
    }

    #[test]
    fn classifies_pin_in_chat_and_keeps_it_control_only() {
        use wa::message::pin_in_chat_message::Type as PinType;

        let mut pin = wa::Message::default();
        pin.pin_in_chat_message = MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = key_for("TARGET-1");
            p.r#type = Some(PinType::PIN_FOR_ALL);
            p.sender_timestamp_ms = Some(1_700_000_000_500);
            p
        });
        pin.message_context_info = MessageField::some({
            let mut ctx = wa::MessageContextInfo::default();
            ctx.message_add_on_duration_in_secs = Some(604_800);
            ctx
        });

        assert!(is_control_only(&pin));
        match classify(&pin) {
            MessageOp::PinInChat(op) => {
                assert_eq!(op.target_msg_id, "TARGET-1");
                assert_eq!(op.pin_type, PinOpKind::Pin);
                assert_eq!(op.sender_ts_ms, Some(1_700_000_000_500));
                assert_eq!(op.duration_secs, Some(604_800));
            }
            other => panic!("expected PinInChat, got {other:?}"),
        }

        let mut unpin = wa::Message::default();
        unpin.pin_in_chat_message = MessageField::some({
            let mut p = wa::message::PinInChatMessage::default();
            p.key = key_for("TARGET-1");
            p.r#type = Some(PinType::UNPIN_FOR_ALL);
            p.sender_timestamp_ms = Some(1_700_000_001_000);
            p
        });
        assert!(is_control_only(&unpin));
        match classify(&unpin) {
            MessageOp::PinInChat(op) => {
                assert_eq!(op.target_msg_id, "TARGET-1");
                assert_eq!(op.pin_type, PinOpKind::Unpin);
                assert_eq!(op.sender_ts_ms, Some(1_700_000_001_000));
                assert_eq!(op.duration_secs, None);
            }
            other => panic!("expected PinInChat unpin, got {other:?}"),
        }
    }

    #[test]
    fn classifies_sticker_annotation_as_reaction_and_control_only() {
        let mut msg = wa::Message::default();
        msg.sticker_message = MessageField::some(wa::message::StickerMessage::default());
        msg.message_context_info = MessageField::some({
            let mut mci = wa::MessageContextInfo::default();
            mci.message_association = MessageField::some({
                let mut assoc = wa::MessageAssociation::default();
                assoc.association_type =
                    Some(wa::message_association::AssociationType::StickerAnnotation);
                assoc.parent_message_key = key_for("PARENT-STICKER");
                assoc
            });
            mci
        });
        assert!(is_control_only(&msg));
        match classify(&msg) {
            MessageOp::Reaction { target_id, emoji } => {
                assert_eq!(target_id, "PARENT-STICKER");
                assert_eq!(emoji, "[sticker]");
            }
            other => panic!("expected Reaction for StickerAnnotation, got {other:?}"),
        }

        // With a thumbnail the sticker itself is stored, in the spelling
        // front ends render, instead of a permanent text placeholder.
        let mut with_thumb = msg.clone();
        with_thumb.sticker_message = MessageField::some({
            let mut sticker = wa::message::StickerMessage::default();
            sticker.png_thumbnail = Some(vec![0x89, b'P', b'N', b'G']);
            sticker
        });
        match classify(&with_thumb) {
            MessageOp::Reaction { emoji, .. } => {
                assert_eq!(
                    emoji,
                    format!(
                        "webp:{}",
                        oxidezap_core::base64::encode(&[0x89, b'P', b'N', b'G'])
                    )
                );
            }
            other => panic!("expected Reaction for StickerAnnotation, got {other:?}"),
        }
    }

    #[test]
    fn extracts_event_message_name_and_description() {
        let mut msg = wa::Message::default();
        msg.event_message = MessageField::some({
            let mut ev = wa::message::EventMessage::default();
            ev.name = Some("Launch Party".into());
            ev.description = Some("Bring snacks".into());
            ev
        });
        assert_eq!(message_kind(&msg), "event");
        match classify(&msg) {
            MessageOp::Store { kind, text } => {
                assert_eq!(kind, "event");
                assert_eq!(text.as_deref(), Some("Launch Party\nBring snacks"));
            }
            other => panic!("expected Store for event message, got {other:?}"),
        }
    }
}
