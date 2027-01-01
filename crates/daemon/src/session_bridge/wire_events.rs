//! Legacy frames as wire events, for scriptable front ends.
//!
//! The daemon publishes [`DaemonMessage`] frames — state updates and raw
//! session events, shaped for a GUI that replays them onto a snapshot. A
//! wire client speaks [`DaemonEvent`] instead: smaller, stable, and without
//! replay semantics. This translates one into the other; anything without
//! a wire spelling is skipped rather than approximated, and the stream
//! stays silent where it has nothing true to say.

use wacore_binary::jid::{Jid, JidExt as _};

use oxidezap_core::{Availability, ChatMessage, UiEvent};
use oxidezap_ipc::{ChatSummary, ConnectionState, DaemonEvent as LegacyEvent, DaemonMessage};
use oxidezap_wire::dto::{ChatDto, ConnectionStatusDto, MediaDto, MessageDto, PresenceState};
use oxidezap_wire::event::DaemonEvent;

use crate::state::StateHub;

/// One legacy frame as a wire event line, or nothing when the frame has no
/// wire spelling. `None` means skip, not failure: the caller writes what
/// this returns and moves on.
pub(crate) fn translate_wire_frame(frame: &str, hub: &StateHub) -> Option<String> {
    let message: DaemonMessage = serde_json::from_str(frame).ok()?;
    let event = match message {
        DaemonMessage::Update { event, .. } => translate_state_event(*event, hub)?,
        DaemonMessage::Session { event, .. } => translate_session_event(*event, hub)?,
        _ => return None,
    };
    serde_json::to_string(&event).ok()
}

/// The connection status the wire reports, from the state and the account
/// the hub holds. What [`WireRequest::GetStatus`](oxidezap_wire::request::ClientRequest::GetStatus)
/// answers with, so a poll and an event never disagree.
pub(crate) fn connection_status_of(state: &ConnectionState, hub: &StateHub) -> ConnectionStatusDto {
    let snap = hub.snapshot();
    let (phone, name, jid, lid) = match &snap.account {
        Some(acc) => (
            acc.jid
                .as_deref()
                .and_then(|j| j.split('@').next().map(str::to_string)),
            acc.name.clone(),
            acc.jid.clone(),
            acc.lid.clone(),
        ),
        None => (None, None, None, None),
    };
    let (state_str, qr_ascii, pair_code, pair_expires_at_ms) = match state {
        ConnectionState::Connected => ("connected", None, None, None),
        ConnectionState::Connecting => ("connecting", None, None, None),
        ConnectionState::Syncing => ("syncing", None, None, None),
        ConnectionState::Disconnected { .. } => ("disconnected", None, None, None),
        ConnectionState::Pairing { qr, pair_code } => {
            let qr_ascii = qr.as_ref().map(|q| q.code.clone());
            let p_code = pair_code.as_ref().map(|p| p.code.clone());
            let expires = pair_code
                .as_ref()
                .map(|p| p.expires_at_ms)
                .or_else(|| qr.as_ref().map(|q| q.expires_at_ms));
            ("pairing", qr_ascii, p_code, expires)
        }
        ConnectionState::LoggedOut { .. } => ("logged_out", None, None, None),
    };
    ConnectionStatusDto {
        state: state_str.to_string(),
        phone,
        name,
        jid,
        lid,
        qr_ascii,
        pair_code,
        pair_expires_at_ms,
    }
}

/// A chat summary as the protocol's chat.
pub(crate) fn chat_summary_to_dto(summary: ChatSummary) -> ChatDto {
    let is_muted = summary.is_muted(wacore::time::now_millis());
    let is_group = summary.jid.parse::<Jid>().is_ok_and(|jid| jid.is_group());
    ChatDto {
        jid: summary.jid,
        name: summary.name,
        unread_count: summary.unread,
        manually_unread: summary.manually_unread,
        is_group,
        is_pinned: summary.pinned_at_ms.is_some(),
        is_muted,
        is_archived: summary.archived,
        last_message_ts: summary.last_message.as_ref().map(|p| p.timestamp_ms),
        last_message_preview: summary.last_message.map(|p| p.text),
        ephemeral_expiration: summary.ephemeral_expiration,
        status_count: 0,
    }
}

pub(crate) fn chat_to_dto(chat: oxidezap_core::Chat) -> ChatDto {
    ChatDto {
        jid: chat.jid,
        name: chat.name,
        unread_count: chat.unread_count,
        manually_unread: chat.manually_unread,
        is_group: chat.is_group,
        is_pinned: chat.pinned_at.is_some(),
        is_muted: chat
            .muted_until
            .is_some_and(|until| until > oxidezap_core::time::now_utc()),
        is_archived: chat.archived,
        last_message_ts: chat.last_message_time.map(|t| t.timestamp_millis()),
        last_message_preview: chat.last_message,
        ephemeral_expiration: chat.ephemeral_expiration,
        status_count: chat.status_count,
    }
}

pub(crate) fn chat_message_to_dto(chat_jid: &str, mut msg: ChatMessage) -> MessageDto {
    if msg.view_once.is_some() {
        msg.contacts.clear();
        msg.poll = None;
        msg.event = None;
        msg.sticker_pack = None;
        msg.scheduled = None;
        msg.album = None;
    }
    let summary = match &msg.system {
        _ if msg.view_once.is_some() => Some(msg.preview_text()),
        Some(oxidezap_core::SystemNotice::GroupMembership(event)) => Some(event.summary()),
        _ => msg.business.as_ref().map(|b| b.summary()),
    };
    let (kind, media) = if msg.revoked {
        ("revoked", None)
    } else if msg.view_once.is_some() {
        ("view_once", None)
    } else if matches!(
        msg.system,
        Some(oxidezap_core::SystemNotice::GroupMembership(_))
    ) {
        ("system", None)
    } else if let Some(media) = &msg.media {
        let kind = match media.media_type {
            oxidezap_core::MediaType::Image => "image",
            oxidezap_core::MediaType::Video => "video",
            oxidezap_core::MediaType::Audio => "audio",
            oxidezap_core::MediaType::Document => "document",
            oxidezap_core::MediaType::Sticker => "sticker",
        };
        let file_sha256 = media
            .downloadable
            .as_ref()
            .map(|d| {
                d.file_enc_sha256
                    .iter()
                    .map(|b| format!("{b:02x}"))
                    .collect::<String>()
            })
            .unwrap_or_default();
        let size_bytes = media
            .downloadable
            .as_ref()
            .map(|d| d.file_length)
            .unwrap_or(0);
        let is_downloaded = media.cache_key.is_some();
        let local_path = media.cache_key.clone();
        let dto = MediaDto {
            file_sha256,
            mime_type: media.mime_type.clone(),
            filename: media.file_name.clone(),
            size_bytes,
            is_downloaded,
            local_path,
        };
        (kind, Some(dto))
    } else if msg.system.is_some() {
        ("call", None)
    } else if msg.poll.is_some() {
        ("poll", None)
    } else if !msg.contacts.is_empty() {
        ("contact", None)
    } else if msg.event.is_some() {
        ("event", None)
    } else if msg.scheduled.is_some() {
        ("scheduled_message", None)
    } else if msg
        .album
        .as_ref()
        .is_some_and(|a| a.parent_album_id.is_none())
    {
        ("album", None)
    } else if msg.sticker_pack.is_some() {
        ("sticker_pack", None)
    } else {
        ("text", None)
    };

    let kind = if msg.revoked || msg.view_once.is_some() {
        kind
    } else {
        msg.business.as_ref().map_or(kind, |b| match b.kind {
            oxidezap_core::BusinessKind::Template => "template",
            oxidezap_core::BusinessKind::Buttons => "buttons",
            oxidezap_core::BusinessKind::List => "list",
            oxidezap_core::BusinessKind::Interactive => "interactive",
            oxidezap_core::BusinessKind::Form => "form",
            oxidezap_core::BusinessKind::Carousel => "carousel",
            oxidezap_core::BusinessKind::Question => "question",
            oxidezap_core::BusinessKind::Response => "business_response",
        })
    };
    let status = match msg.status {
        oxidezap_core::MessageStatus::Pending => "pending",
        oxidezap_core::MessageStatus::Sent => "sent",
        oxidezap_core::MessageStatus::Delivered => "delivered",
        oxidezap_core::MessageStatus::Read => "read",
        oxidezap_core::MessageStatus::Played => "played",
        oxidezap_core::MessageStatus::Failed => "failed",
    };

    let mut reactions = Vec::new();
    for (emoji, senders) in msg.reactions {
        let emoji = if msg.reaction_stickers.contains_key(&emoji) {
            "[sticker]".to_owned()
        } else {
            emoji
        };
        for sender in senders {
            reactions.push(oxidezap_wire::dto::ReactionDto {
                target_author: None,
                sender_jid: sender,
                sender_name: None,
                is_contact: false,
                emoji: emoji.clone(),
                // The core reaction map carries no per-reaction time;
                // the message time is not the reaction time.
                timestamp_ms: None,
            });
        }
    }

    MessageDto {
        id: msg.id,
        chat_jid: chat_jid.to_string(),
        sender_jid: msg.sender,
        from_me: msg.is_from_me,
        timestamp_ms: msg.timestamp.timestamp_millis(),
        text: if let Some(summary) = summary {
            Some(summary)
        } else if msg.content.is_empty() {
            None
        } else {
            Some(msg.content)
        },
        kind: kind.to_string(),
        status: status.to_string(),
        is_starred: msg.starred,
        reply_to_id: msg.quoted.map(|q| q.message_id),
        media,
        reactions,
        poll: msg.poll.map(|poll| oxidezap_wire::dto::MessagePollDto {
            question: poll.question,
            options: poll.options,
            selectable_count: poll.selectable_count,
            is_quiz: poll.is_quiz,
        }),
        channel_server_id: msg.channel_server_id,
        contacts: msg
            .contacts
            .into_iter()
            .map(|c| oxidezap_wire::dto::SharedContactDto {
                display_name: c.display_name,
                phones: c.phones,
                emails: c.emails,
                organization: c.organization,
                vcard: c.vcard,
            })
            .collect(),
        event: msg.event.map(|e| oxidezap_wire::dto::MessageEventDto {
            location_name: e.location_name,
            rsvps: e.rsvps.into_iter().map(rsvp_dto).collect(),
            my_rsvp: e.my_rsvp.map(rsvp_status),
            name: e.name,
            description: e.description,
            start_time: e.start_time,
            end_time: e.end_time,
            join_link: e.join_link,
            is_canceled: e.is_canceled,
            extra_guests_allowed: e.extra_guests_allowed,
        }),
        scheduled: msg
            .scheduled
            .map(|s| oxidezap_wire::dto::MessageScheduledDto {
                reveal_key_id: s.reveal_key_id,
                scheduled_at_ms: s.scheduled_at_ms,
            }),
        album: msg.album.map(|a| {
            Box::new(oxidezap_wire::dto::MessageAlbumDto {
                expected_image_count: a.expected_image_count,
                expected_video_count: a.expected_video_count,
                parent_album_id: a.parent_album_id,
            })
        }),
        sticker_pack: msg.sticker_pack.map(|p| {
            Box::new(oxidezap_wire::dto::MessageStickerPackDto {
                pack_id: p.pack_id,
                name: p.name,
                publisher: p.publisher,
                description: p.description,
                caption: p.caption,
                sticker_count: p.sticker_count,
            })
        }),
    }
}

/// A state update as a wire event.
fn translate_state_event(event: LegacyEvent, hub: &StateHub) -> Option<DaemonEvent> {
    match event {
        LegacyEvent::ConnectionChanged(state) => Some(DaemonEvent::ConnectionChanged(
            connection_status_of(&state, hub),
        )),
        LegacyEvent::ChatUpdated(summary) => {
            Some(DaemonEvent::ChatUpdated(chat_summary_to_dto(summary)))
        }
        _ => None,
    }
}

/// A session event as a wire event.
///
/// Messages, connection, presence and revokes cross over; receipts,
/// reactions, call stages and account bookkeeping stay on the GUI's
/// frames, where a poll or a follow-up request reads them back.
fn rsvp_status(s: oxidezap_core::EventRsvpStatus) -> oxidezap_wire::dto::RsvpStatus {
    use oxidezap_core::EventRsvpStatus as A;
    use oxidezap_wire::dto::RsvpStatus as B;
    match s {
        A::Going => B::Going,
        A::NotGoing => B::NotGoing,
        A::Maybe => B::Maybe,
        A::Unknown => B::Unknown,
    }
}
fn rsvp_dto(e: oxidezap_core::EventRsvpEntry) -> oxidezap_wire::dto::RsvpDto {
    oxidezap_wire::dto::RsvpDto {
        responder_jid: e.responder_jid,
        status: rsvp_status(e.status),
        timestamp_ms: e.timestamp_ms,
        extra_guests: e.extra_guests,
    }
}

fn translate_session_event(event: UiEvent, hub: &StateHub) -> Option<DaemonEvent> {
    match event {
        UiEvent::MessageRevoked {
            author,
            chat_jid,
            message_id,
        } => Some(DaemonEvent::MessageRevoked {
            author,
            chat_jid,
            message_id,
        }),
        UiEvent::EventResponsesUpdated {
            chat_jid,
            event_id,
            rsvps,
            my_rsvp,
        } => Some(DaemonEvent::EventResponsesUpdated {
            chat_jid,
            event_id,
            rsvps: rsvps.into_iter().map(rsvp_dto).collect(),
            my_rsvp: my_rsvp.map(rsvp_status),
        }),
        UiEvent::PollVotesUpdated {
            chat_jid,
            poll_id,
            option_votes,
            my_votes,
            ..
        } => Some(DaemonEvent::PollVotesUpdated {
            chat_jid,
            poll_id,
            voters: option_votes.into_iter().map(|o| o.voters).collect(),
            my_votes,
        }),
        UiEvent::ReactionReceived {
            chat_jid,
            message_id,
            target_author,
            sender,
            emoji,
            ..
        } => Some(DaemonEvent::ReactionReceived {
            chat_jid,
            message_id,
            target_author,
            sender,
            emoji,
        }),
        UiEvent::MessageReceived {
            chat_jid, message, ..
        } => Some(DaemonEvent::MessageReceived(chat_message_to_dto(
            &chat_jid, *message,
        ))),
        UiEvent::Connected | UiEvent::PairSuccess => Some(DaemonEvent::ConnectionChanged(
            connection_status_of(&ConnectionState::Connected, hub),
        )),
        UiEvent::Disconnected(_) => Some(DaemonEvent::ConnectionChanged(connection_status_of(
            &ConnectionState::Disconnected {
                reason: String::new(),
            },
            hub,
        ))),
        UiEvent::LoggedOut(reason) => Some(DaemonEvent::ConnectionChanged(connection_status_of(
            &ConnectionState::LoggedOut { message: reason },
            hub,
        ))),
        UiEvent::QrCode { code, timeout_secs } => {
            let mut status = connection_status_of(&ConnectionState::Connecting, hub);
            status.state = "qr_code".to_string();
            status.qr_ascii = Some(code);
            status.pair_expires_at_ms =
                Some(wacore::time::now_millis() + (timeout_secs as i64) * 1_000);
            Some(DaemonEvent::ConnectionChanged(status))
        }
        UiEvent::PairCode { code, timeout_secs } => {
            let mut status = connection_status_of(&ConnectionState::Connecting, hub);
            status.state = "pair_code".to_string();
            status.pair_code = Some(code);
            status.pair_expires_at_ms =
                Some(wacore::time::now_millis() + (timeout_secs as i64) * 1_000);
            Some(DaemonEvent::ConnectionChanged(status))
        }
        UiEvent::AccountUpdated { .. } => Some(DaemonEvent::ConnectionChanged(
            connection_status_of(&ConnectionState::Connected, hub),
        )),
        UiEvent::ChatPresence {
            chat_jid,
            sender_jid,
            composing,
            ..
        } => Some(DaemonEvent::PresenceChanged {
            chat_jid,
            sender_jid,
            state: if composing.is_some() {
                PresenceState::Composing
            } else {
                PresenceState::Paused
            },
        }),
        UiEvent::PresenceUpdated { jid, availability } => {
            let state = match availability {
                Availability::Online => PresenceState::Available,
                _ => PresenceState::Unavailable,
            };
            Some(DaemonEvent::PresenceChanged {
                chat_jid: jid.clone(),
                sender_jid: jid,
                state,
            })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn view_once_wire_events_hide_media_and_text() {
        use oxidezap_core::{ViewOnceContent, ViewOnceKind, fixtures};
        let mut row = fixtures::message("once", fixtures::PEER, "private");
        row.media = Some(fixtures::image(vec![1, 2]));
        row.view_once = Some(ViewOnceContent {
            kind: ViewOnceKind::Image,
            available: true,
        });
        let dto = chat_message_to_dto(fixtures::PEER, row);
        assert_eq!(dto.kind, "view_once");
        assert_eq!(dto.text.as_deref(), Some("① Photo"));
        assert!(dto.media.is_none());
    }

    /// What `sync --follow` prints for an incoming message: the wire
    /// message event, not the GUI's frame.
    #[test]
    fn a_message_frame_becomes_a_wire_message_event() {
        use oxidezap_core::fixtures;
        use oxidezap_ipc::DaemonMessage;

        let hub = StateHub::new();
        let message = fixtures::message("m1", "559900000001@s.whatsapp.net", "oi");
        let frame = serde_json::to_string(&DaemonMessage::Session {
            event: Box::new(UiEvent::MessageReceived {
                chat_jid: "559900000001@s.whatsapp.net".into(),
                message: Box::new(message),
                sender_name: None,
                chat_name: None,
                notification_allowed: false,
                notification_title: None,
                notification_archived: None,
                chat_muted_until_ms: None,
            }),
        })
        .unwrap();
        let line = translate_wire_frame(&frame, &hub).expect("a wire event");
        let event: DaemonEvent = serde_json::from_str(&line).unwrap();
        assert!(matches!(event, DaemonEvent::MessageReceived(_)));
    }

    /// A state update about a chat crosses over with its summary.
    #[test]
    fn a_chat_update_frame_becomes_a_wire_chat_event() {
        use oxidezap_ipc::{ChatSummary, DaemonEvent as LegacyEvent, DaemonMessage};

        let hub = StateHub::new();
        let frame = serde_json::to_string(&DaemonMessage::Update {
            version: oxidezap_ipc::StateVersion::INITIAL,
            event: Box::new(LegacyEvent::ChatUpdated(ChatSummary {
                jid: "559900000001@s.whatsapp.net".into(),
                name: "Maria".into(),
                unread: 2,
                manually_unread: false,
                last_message: None,
                pinned_at_ms: None,
                muted_until_ms: None,
                group_hierarchy: None,
                archived: false,
                is_saved_contact: false,
                is_favorite: false,
                label_ids: Vec::new(),
                ephemeral_expiration: Some(604_800),
                channel_info: None,
            })),
        })
        .unwrap();
        let line = translate_wire_frame(&frame, &hub).expect("a wire event");
        let event: DaemonEvent = serde_json::from_str(&line).unwrap();
        match event {
            DaemonEvent::ChatUpdated(chat) => {
                assert_eq!(chat.name, "Maria");
                assert_eq!(chat.unread_count, 2);
                // An unrelated update must not read as disappearing
                // messages having been turned off.
                assert_eq!(chat.ephemeral_expiration, Some(604_800));
            }
            other => panic!("expected a chat update, got {other:?}"),
        }
    }

    /// Receipts and reactions have no wire spelling: the stream stays
    /// silent rather than approximating them.
    #[test]
    fn frames_without_a_wire_spelling_are_skipped() {
        use oxidezap_ipc::DaemonMessage;

        let hub = StateHub::new();
        let frame = serde_json::to_string(&DaemonMessage::Session {
            event: Box::new(UiEvent::Error("boom".into())),
        })
        .unwrap();
        assert!(translate_wire_frame(&frame, &hub).is_none());
        assert!(translate_wire_frame("not json at all", &hub).is_none());
    }

    #[test]
    fn membership_dto_keeps_ids_and_uses_the_shared_sentence() {
        use oxidezap_core::{GroupMembership, MembershipAction, NoticeParticipant, SystemNotice};
        let group = "120363000000000099@g.us";
        let event = GroupMembership {
            action: MembershipAction::Add,
            actor: None,
            participants: vec![NoticeParticipant {
                jid: "111000011112222@lid".to_owned(),
                phone_jid: Some("12025550123@s.whatsapp.net".to_owned()),
                lid: None,
                offered_name: None,
                label: None,
                is_self: false,
                canonical_jid: None,
            }],
        };
        let expected = event.summary();
        let mut message = ChatMessage::new_incoming(
            "group-synthetic-0".to_owned(),
            group.to_owned(),
            "old cached text".to_owned(),
        );
        message.system = Some(SystemNotice::GroupMembership(Box::new(event)));
        let dto = chat_message_to_dto(group, message);
        assert_eq!(dto.id, "group-synthetic-0");
        assert_eq!(dto.sender_jid, group);
        assert_eq!(dto.kind, "system");
        assert_eq!(dto.text.as_deref(), Some(expected.as_str()));
    }

    /// The wire status values stay the ones the CLI documents.
    #[test]
    fn connection_states_map_to_documented_wire_values() {
        let hub = StateHub::new();
        let connected = connection_status_of(&ConnectionState::Connected, &hub);
        assert_eq!(connected.state, "connected");
        let pairing = connection_status_of(
            &ConnectionState::Pairing {
                qr: None,
                pair_code: None,
            },
            &hub,
        );
        assert_eq!(pairing.state, "pairing");
        let out = connection_status_of(
            &ConnectionState::LoggedOut {
                message: "gone".into(),
            },
            &hub,
        );
        assert_eq!(out.state, "logged_out");
    }

    #[test]
    fn wire_dtos_preserve_archived_and_starred_flags() {
        let archived_summary = ChatSummary {
            jid: "559900000001@s.whatsapp.net".into(),
            name: "Maria".into(),
            unread: 0,
            manually_unread: false,
            last_message: None,
            pinned_at_ms: None,
            muted_until_ms: None,
            group_hierarchy: None,
            archived: true,
            is_saved_contact: true,
            is_favorite: false,
            label_ids: Vec::new(),
            ephemeral_expiration: None,
            channel_info: None,
        };
        assert!(chat_summary_to_dto(archived_summary).is_archived);

        let mut unarchived_msg = ChatMessage::new_incoming(
            "m-star".into(),
            "559900000001@s.whatsapp.net".into(),
            "starred".into(),
        );
        unarchived_msg.starred = true;
        assert!(chat_message_to_dto("559900000001@s.whatsapp.net", unarchived_msg).is_starred);
    }
}
