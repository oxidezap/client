//! The store and the wire, read as what a front end draws — and back.
//!
//! One-way translations with no state between them: a stored row into a
//! bubble, the store's durable delivery state into the ticks the UI draws, a
//! quote the front end composed into the context info that threads the reply,
//! and the device store into who this device is linked as.
//! [`stored_with_unread_tail`] is here because it is the correction the first of them
//! owes every caller that hydrates a page.

use std::sync::Arc;

use oxidezap_core::{ChatMessage, MessageStatus, PollContent, UiEvent};
use whatsapp_rust::client::Client;
use whatsapp_rust::protobuf::Enumeration as _;
use whatsapp_rust::wacore_binary::jid::{Jid, JidExt};
use whatsapp_rust::waproto::whatsapp as wa;

use super::media;
use crate::quoting::quoted_from;

/// Hydrate an oldest-first page, assigning unread slots only to incoming
/// rows that contributed to the durable counter. Revoked rows
/// stay read and cannot displace a real unread message or its receipt.
pub(super) fn stored_with_unread_tail(
    rows: Vec<oxidezap_chat_store::StoredMessage>,
    unread: u32,
) -> Vec<ChatMessage> {
    let mut remaining = unread;
    let mut messages: Vec<_> = rows
        .into_iter()
        .rev()
        .map(|row| {
            let eligible = row.is_unread_candidate();
            let mut message = stored_to_chat_message(row);
            if eligible && remaining > 0 {
                message.is_read = false;
                remaining -= 1;
            }
            message
        })
        .collect();
    messages.reverse();
    messages
}

pub(super) fn view_once_of(
    proto: Option<&wa::Message>,
    placeholder: bool,
    media: Option<&oxidezap_core::MediaContent>,
) -> Option<oxidezap_core::ViewOnceContent> {
    use oxidezap_core::{ViewOnceContent, ViewOnceKind};
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
    let kind = proto
        .and_then(oxidezap_chat_store::view_once_kind)
        .or_else(|| placeholder.then_some(ViewOnceKind::Unknown))?;
    let available = if kind == ViewOnceKind::Text {
        proto.is_some_and(|m| {
            oxidezap_chat_store::normalized_message(m)
                .text_content()
                .is_some_and(|s| !s.is_empty())
        })
    } else {
        media.is_some_and(|m| {
            // A still without a download is drawable in an ordinary bubble,
            // but a JPEG thumbnail alone cannot open the original.
            let thumbnail = proto
                .map(oxidezap_chat_store::normalized_message)
                .and_then(|base| base.image_message.as_option())
                .and_then(|image| image.jpeg_thumbnail.as_deref());
            m.downloadable.is_some()
                || (!m.data_is_preview
                    && !m.data.is_empty()
                    && thumbnail != Some(m.data.as_slice()))
        })
    };
    Some(ViewOnceContent { kind, available })
}

/// Convert a durable store row into the UI message model. Media stays
/// download-on-demand (the encoded proto lives in the store if needed later).
pub(super) fn stored_to_chat_message(stored: oxidezap_chat_store::StoredMessage) -> ChatMessage {
    // The stored proto still carries the media envelope: hydrate thumbnails +
    // download info so historical media renders and stays fetchable, instead
    // of degrading to a [kind] text row until a live redelivery.
    let base_message = (!stored.revoked)
        .then_some(stored.message.as_deref())
        .flatten()
        .map(oxidezap_chat_store::normalized_message);
    let media = base_message.and_then(|message| media::media_of(message, None));
    let view_once = (!stored.revoked)
        .then(|| {
            view_once_of(
                stored.message.as_deref(),
                stored.kind == oxidezap_chat_store::MessageKind::ViewOnce,
                media.as_ref(),
            )
        })
        .flatten();
    let media = media
        .zip(base_message)
        .map(|(asset, body)| media::with_private_preview(asset, body, view_once));
    let poll = base_message.and_then(poll_of);
    let business = (!stored.revoked)
        .then_some(stored.message.as_deref())
        .flatten()
        .and_then(oxidezap_chat_store::business_content);
    let contacts = base_message.and_then(oxidezap_chat_store::shared_contacts_text);
    let parsed_contacts = base_message.map(contacts_of).unwrap_or_default();
    let event = base_message.and_then(event_of);
    // A scheduled post the server reported as failed keeps its envelope
    // proto and kind in the store, but it is not pending any more: no
    // scheduled header, no cancel — the failed status is its whole story.
    let scheduled = (!stored.revoked && stored.status != oxidezap_chat_store::MessageStatus::Error)
        .then_some(stored.message.as_deref())
        .flatten()
        .and_then(|proto| scheduled_of(proto, stored.scheduled_at_ms));
    let album = (!stored.revoked)
        .then_some(stored.message.as_deref())
        .flatten()
        .and_then(album_of);
    let sticker_pack = base_message.and_then(sticker_pack_of);
    let link_preview = base_message.and_then(link_preview_of);
    let pack = base_message.and_then(oxidezap_chat_store::sticker_pack_text);
    let content = match (&stored.text, stored.revoked) {
        (_, true) => "[Message deleted]".to_string(),
        _ if view_once.is_some() => base_message
            .and_then(|base| {
                use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
                base.text_content().or_else(|| base.get_caption())
            })
            .unwrap_or_default()
            .to_owned(),
        (_, _) if business.is_some() => business
            .as_ref()
            .map(|b| b.body.clone())
            .unwrap_or_default(),
        (_, _) if pack.is_some() => pack.unwrap_or_default(),
        (Some(text), _) => text.clone(),
        (None, _) if contacts.is_some() => contacts.unwrap_or_default(),
        (None, _) if poll.is_some() => poll
            .as_ref()
            .map(|p| p.question.clone())
            .unwrap_or_default(),
        (None, _) if media.is_some() => String::new(),
        (None, _) => oxidezap_chat_store::message_fallback(&stored.kind).to_owned(),
    };
    // Outgoing ticks come from the stored delivery status; incoming default
    // to read and load_history un-reads the chat's unread tail (per-incoming
    // read state lives on the chat cursor, not the row).
    let is_read = if stored.from_me || stored.chat_jid.is_status_broadcast() {
        matches!(
            stored.status,
            oxidezap_chat_store::MessageStatus::Read | oxidezap_chat_store::MessageStatus::Played
        )
    } else {
        true
    };
    let quoted = base_message.and_then(quoted_from);
    let system = stored
        .group_membership
        .map(|event| oxidezap_core::SystemNotice::GroupMembership(Box::new(event)))
        .or_else(|| match stored.kind {
            oxidezap_chat_store::MessageKind::System
            | oxidezap_chat_store::MessageKind::HistoryNotice => {
                Some(oxidezap_core::SystemNotice::GroupChanged(content.clone()))
            }
            oxidezap_chat_store::MessageKind::GroupMembership => Some(
                oxidezap_core::SystemNotice::GroupChanged("Group membership changed".to_owned()),
            ),
            _ => None,
        });
    let content = match &system {
        Some(oxidezap_core::SystemNotice::GroupMembership(event)) => event.summary(),
        Some(oxidezap_core::SystemNotice::GroupChanged(text)) => text.clone(),
        _ => content,
    };
    ChatMessage {
        id: stored.id,
        sender: stored.sender_jid.to_string(),
        sender_name: None,
        content,
        is_text: business.is_none() && stored.kind == oxidezap_chat_store::MessageKind::Text,
        timestamp: stored.timestamp,
        is_from_me: stored.from_me,
        is_read: is_read || system.is_some(),
        view_once,
        media,
        reactions: std::collections::HashMap::new(),
        reaction_stickers: Default::default(),
        // The store has tracked the real delivery state all along; the UI used
        // to flatten it to a bool and lose the delivered/read distinction that
        // the second tick exists to show.
        status: if stored.from_me || stored.status == oxidezap_chat_store::MessageStatus::Played {
            store_status(stored.status)
        } else {
            MessageStatus::default()
        },
        quoted,
        revoked: stored.revoked,
        edited: stored.edited_at.is_some(),
        system,
        poll,
        business,
        channel_server_id: stored.channel_server_id,
        views_count: stored.views_count,
        starred: stored.starred,
        is_forwarded: stored.message.as_deref().is_some_and(is_forwarded_of),
        pinned_until_ms: stored.pinned_until_ms,
        contacts: parsed_contacts,
        event,
        scheduled,
        album,
        sticker_pack,
        link_preview,
        forwarded_channel: stored.message.as_deref().and_then(forwarded_channel_of),
        status_background_argb: stored
            .message
            .as_deref()
            .and_then(status_background_argb_of),
        status_font: stored.message.as_deref().and_then(status_font_of),
    }
}

/// Extract solid ARGB background colour from an `ExtendedTextMessage` status update.
pub(super) fn status_background_argb_of(proto: &wa::Message) -> Option<u32> {
    oxidezap_chat_store::normalized_message(proto)
        .extended_text_message
        .as_option()
        .and_then(|ext| ext.background_argb)
}

/// Extract font style integer from an `ExtendedTextMessage` status update.
pub(super) fn status_font_of(proto: &wa::Message) -> Option<i32> {
    oxidezap_chat_store::normalized_message(proto)
        .extended_text_message
        .as_option()
        .and_then(|ext| ext.font)
        .map(|f| f.to_i32())
}

/// Extract source channel metadata from a message forwarded from a `@newsletter`.
pub(super) fn forwarded_channel_of(proto: &wa::Message) -> Option<oxidezap_core::ForwardedChannel> {
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
    let ctx = oxidezap_chat_store::normalized_message(proto).context_info()?;
    let info = ctx.forwarded_newsletter_message_info.as_option()?;
    let newsletter_jid = super::channel_forward::channel_address(info.newsletter_jid.as_deref()?)?;
    let newsletter_name = bounded_display_opt(info.newsletter_name.as_deref().map(str::trim));
    let server_message_id = info.server_message_id.and_then(|id| u64::try_from(id).ok());
    Some(oxidezap_core::ForwardedChannel {
        newsletter_jid: newsletter_jid.to_string(),
        newsletter_name,
        server_message_id,
    })
}

/// Whether the wire message carries a forwarded flag or positive forwarding score.
pub(super) fn is_forwarded_of(proto: &wa::Message) -> bool {
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
    let ctx = oxidezap_chat_store::normalized_message(proto).context_info();
    ctx.is_some_and(|c| c.is_forwarded == Some(true) || c.forwarding_score.unwrap_or(0) > 0)
}

/// Extract link preview metadata from an `ExtendedTextMessage`, requiring at
/// least a title, description, or thumbnail so plain URLs stay clean.
pub(super) fn link_preview_of(proto: &wa::Message) -> Option<oxidezap_core::LinkPreview> {
    let base = oxidezap_chat_store::normalized_message(proto);
    let ext = base.extended_text_message.as_option()?;
    let url = ext
        .matched_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())?
        .to_string();
    let title = ext
        .title
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let description = ext
        .description
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let thumbnail = ext
        .jpeg_thumbnail
        .as_ref()
        .filter(|bytes| !bytes.is_empty())
        .cloned();
    if title.is_none() && description.is_none() && thumbnail.is_none() {
        return None;
    }
    Some(oxidezap_core::LinkPreview {
        url,
        title,
        description,
        thumbnail,
    })
}

/// Extract album header counts or child-to-parent link from a message proto.
pub(super) fn album_of(proto: &wa::Message) -> Option<oxidezap_core::AlbumContent> {
    let base = oxidezap_chat_store::normalized_message(proto);
    if let Some(album) = base.album_message.as_option() {
        return Some(oxidezap_core::AlbumContent {
            expected_image_count: album.expected_image_count.unwrap_or(0),
            expected_video_count: album.expected_video_count.unwrap_or(0),
            parent_album_id: None,
        });
    }
    let assoc = oxidezap_chat_store::message_association(proto)?;
    if assoc.association_type == Some(wa::message_association::AssociationType::MEDIA_ALBUM)
        && let Some(parent_id) = assoc
            .parent_message_key
            .as_option()
            .and_then(|k| k.id.clone())
            .filter(|id| !id.is_empty())
    {
        return Some(oxidezap_core::AlbumContent {
            expected_image_count: 0,
            expected_video_count: 0,
            parent_album_id: Some(parent_id),
        });
    }
    None
}

/// Display metadata is capped where it is copied out of the proto: the
/// same 4 KiB bound `sticker_pack_text` applies, so a pack cannot carry
/// unbounded strings into every queue and frame it crosses.
fn bounded_display(value: Option<&str>) -> String {
    let value = value.unwrap_or_default();
    let mut end = value.len().min(4096);
    while !value.is_char_boundary(end) {
        end -= 1;
    }
    let mut out = value[..end].to_owned();
    if end < value.len() {
        out.push('…');
    }
    out
}

fn bounded_display_opt(value: Option<&str>) -> Option<String> {
    let bounded = bounded_display(value);
    (!bounded.is_empty()).then_some(bounded)
}

/// Extract structured sticker pack metadata from a normalized message.
pub(super) fn sticker_pack_of(base: &wa::Message) -> Option<oxidezap_core::StickerPackContent> {
    let pack = base.sticker_pack_message.as_option()?;
    let archive = media::downloadable_of(pack, "application/zip", None);
    let thumbnail = pack
        .thumbnail_direct_path
        .as_ref()
        .filter(|p| !p.is_empty())
        .and_then(|path| {
            let media_key = pack.media_key.as_deref().unwrap_or_default();
            let encrypted = pack.thumbnail_enc_sha256.as_deref().unwrap_or_default();
            let plain = pack.thumbnail_sha256.as_deref().unwrap_or_default();
            if media_key.is_empty() {
                if plain.len() != 32 {
                    return None;
                }
            } else if media_key.len() != 32 || encrypted.len() != 32 {
                return None;
            }
            Some(oxidezap_core::DownloadableMedia {
                direct_path: path.clone(),
                media_key: media_key.to_vec(),
                file_enc_sha256: encrypted.to_vec(),
                file_sha256: plain.to_vec(),
                static_url: None,
                is_thumbnail: true,
                file_length: 0,
                mime_type: "image/jpeg".into(),
                duration_secs: None,
                download_type: whatsapp_rust::download::MediaType::StickerPackThumbnail,
            })
        });
    Some(oxidezap_core::StickerPackContent {
        tray_icon_file_name: bounded_display_opt(pack.tray_icon_file_name.as_deref()),
        thumbnail,
        archive,
        stickers: pack
            .stickers
            .iter()
            .take(oxidezap_core::sticker_pack::MAX_ENTRIES)
            .filter_map(|s| {
                Some(oxidezap_core::StickerPackEntry {
                    file_name: bounded_display_opt(s.file_name.as_deref())?,
                    is_animated: s.is_animated.unwrap_or(false),
                    emojis: s
                        .emojis
                        .iter()
                        .take(8)
                        .map(|v| v.chars().take(32).collect())
                        .collect(),
                })
            })
            .collect(),
        pack_id: bounded_display(pack.sticker_pack_id.as_deref()),
        name: bounded_display(pack.name.as_deref()),
        publisher: bounded_display(pack.publisher.as_deref()),
        description: bounded_display_opt(pack.pack_description.as_deref()),
        caption: bounded_display_opt(pack.caption.as_deref()),
        sticker_count: pack.stickers.len() as u32,
    })
}

/// Extract structured vCard contacts from a normalized message.
pub(super) fn contacts_of(base: &wa::Message) -> Vec<oxidezap_core::SharedContact> {
    oxidezap_chat_store::parse_shared_contacts(base)
        .into_iter()
        .map(|c| oxidezap_core::SharedContact {
            display_name: c.display_name,
            phones: c.phones,
            emails: c.emails,
            organization: c.organization,
            vcard: c.vcard,
        })
        .collect()
}

/// Extract structured event metadata from a normalized message.
pub(super) fn event_of(base: &wa::Message) -> Option<oxidezap_core::EventContent> {
    let ev = base.event_message.as_option()?;
    Some(oxidezap_core::EventContent {
        name: bounded_display(ev.name.as_deref()),
        location_name: bounded_display_opt(ev.location.as_option().and_then(|l| l.name.as_deref())),
        rsvps: Vec::new(),
        my_rsvp: None,
        description: bounded_display_opt(ev.description.as_deref()),
        start_time: ev.start_time,
        end_time: ev.end_time,
        join_link: bounded_display_opt(ev.join_link.as_deref()),
        is_canceled: ev.is_canceled.unwrap_or(false),
        extra_guests_allowed: ev.extra_guests_allowed.unwrap_or(false),
    })
}

/// Extract metadata from a sealed scheduled message envelope.
pub(super) fn scheduled_of(
    proto: &wa::Message,
    scheduled_at_ms: Option<i64>,
) -> Option<oxidezap_core::ScheduledContent> {
    let sched = wacore::scheduled::ScheduledMessage::from_message(proto)?;
    let reveal_key_id = sched.reveal_key_id().to_owned();
    Some(oxidezap_core::ScheduledContent {
        reveal_key_id: (!reveal_key_id.is_empty()).then_some(reveal_key_id),
        scheduled_at_ms,
    })
}

/// A stored poll creation as the bubble's votable content.
///
/// Reads the same creation variants the vote resolves, so the bubble and
/// the ballot never disagree about which options exist.
pub(super) fn poll_of(message: &wa::Message) -> Option<PollContent> {
    let creation = poll_creation_of(message)?;
    Some(PollContent {
        question: creation.name.clone().unwrap_or_default(),
        // One entry per raw option, unnamed ones kept as empty
        // placeholders: filtering them out would shift every later option's
        // index, and the bubble votes by index into this list while the
        // session votes by index into the raw one. An empty slot stays
        // non-votable through `vote_poll`'s missing-name validation, and
        // the bubble draws nothing to tap for it.
        options: creation
            .options
            .iter()
            .map(|o| o.option_name.clone().unwrap_or_default())
            .collect(),
        selectable_count: creation.selectable_options_count.unwrap_or(1).max(1),
        is_quiz: creation.poll_type == Some(wa::message::PollType::QUIZ),
        my_votes: Vec::new(),
        my_voted: false,
        option_votes: Vec::new(),
    })
}

/// Keep the original author namespace and creation secret across row projection.
pub(super) struct PollHydrationMeta {
    pub(super) id: String,
    pub(super) sender_jid: whatsapp_rust::wacore_binary::jid::Jid,
    pub(super) from_me: bool,
    pub(super) secret: Option<Vec<u8>>,
}

impl PollHydrationMeta {
    fn creator(&self, client: &Client, responder: &Jid) -> Option<Jid> {
        if !self.from_me {
            return Some(self.sender_jid.to_non_ad());
        }
        // A chat can migrate after creation. The ballot still uses the original
        // namespace, even when the conversation now lives under its other key.
        super::ops::own_address(client, responder.is_lid())
    }

    pub(super) async fn tallies(
        &self,
        client: &Client,
        store: &oxidezap_chat_store::ChatStore,
        chat: &Jid,
        options: &[String],
        votes: &[oxidezap_chat_store::StoredPollVote],
    ) -> Option<Vec<Vec<String>>> {
        let creator = self.creator(client, &votes.last()?.voter_jid)?;
        let alt = self
            .from_me
            .then(|| super::ops::own_address(client, !creator.is_lid()))
            .flatten()
            .filter(|id| id != &creator);
        let refs: Vec<_> = votes
            .iter()
            .map(|v| {
                (
                    &v.voter_jid,
                    whatsapp_rust::features::PollVoteCiphertext {
                        enc_payload: &v.enc_payload,
                        enc_iv: &v.enc_iv,
                    },
                )
            })
            .collect();
        let mut empty = None;
        for address in std::iter::once(creator).chain(alt) {
            let Some(secret) = self.message_secret(store, chat, &address).await else {
                continue;
            };
            let Ok(tallies) = client
                .polls()
                .aggregate_votes(options, &refs, &secret, &self.id, &address)
                .await
            else {
                continue;
            };
            let rows: Vec<_> = tallies.into_iter().map(|r| r.voters).collect();
            if rows.iter().any(|v| !v.is_empty()) {
                return Some(rows);
            }
            empty = Some(rows);
        }
        empty
    }

    async fn message_secret(
        &self,
        store: &oxidezap_chat_store::ChatStore,
        chat: &Jid,
        creator: &Jid,
    ) -> Option<wacore::types::message_secret::MessageSecret> {
        let secret = match &self.secret {
            Some(secret) => secret.clone(),
            None => store.poll_secret(chat, creator, &self.id).await.ok()??,
        };
        secret.try_into().ok()
    }
}

pub(super) fn poll_hydration_meta_of(
    rows: &[oxidezap_chat_store::StoredMessage],
) -> Vec<PollHydrationMeta> {
    use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
    rows.iter()
        .filter_map(|row| {
            let proto = row.message.as_deref()?;
            let base = proto.get_base_message();
            if !base.event_message.is_set() {
                poll_creation_of(base)?;
            }
            let secret = base
                .message_context_info
                .as_option()
                .and_then(|info| info.message_secret.clone());
            Some(PollHydrationMeta {
                id: row.id.clone(),
                sender_jid: row.sender_jid.clone(),
                from_me: row.from_me,
                secret,
            })
        })
        .collect()
}

/// Hydrate `poll.my_voted` and (when decryptable locally) `poll.my_votes` on
/// any poll messages in `messages` using stored `poll_votes` envelopes.
pub(super) async fn hydrate_my_poll_votes(
    client: &Client,
    chat_store: &oxidezap_chat_store::ChatStore,
    chat_jid: &whatsapp_rust::wacore_binary::jid::Jid,
    poll_meta: &[PollHydrationMeta],
    messages: &mut [ChatMessage],
) {
    hydrate_event_responses(client, chat_store, chat_jid, poll_meta, messages).await;
    let poll_ids: Vec<String> = messages
        .iter()
        .filter(|m| m.poll.is_some())
        .map(|m| m.id.clone())
        .collect();
    if poll_ids.is_empty() {
        return;
    }
    let Ok(votes_by_msg) = chat_store
        .poll_votes_for_messages(chat_jid, &poll_ids)
        .await
    else {
        return;
    };
    if votes_by_msg.is_empty() {
        return;
    }

    let is_self_voter =
        |voter: &whatsapp_rust::wacore_binary::jid::Jid| is_self_address(client, voter);
    for msg in messages.iter_mut() {
        let Some(poll) = msg.poll.as_mut() else {
            continue;
        };
        let Some(votes) = votes_by_msg.get(&msg.id) else {
            continue;
        };
        poll.my_voted = votes.iter().any(|v| is_self_voter(&v.voter_jid));

        let Some(meta) = poll_meta.iter().find(|m| m.id == msg.id) else {
            continue;
        };
        if let Some(results) = meta
            .tallies(client, chat_store, chat_jid, &poll.options, votes)
            .await
        {
            apply_poll_totals(poll, results, |v| {
                v.parse::<whatsapp_rust::wacore_binary::jid::Jid>()
                    .is_ok_and(|j| is_self_voter(&j))
            });
        }
    }
}

fn apply_poll_totals(
    poll: &mut PollContent,
    votes: impl IntoIterator<Item = Vec<String>>,
    is_self: impl Fn(&str) -> bool,
) {
    poll.my_votes.clear();
    poll.option_votes = votes
        .into_iter()
        .enumerate()
        .map(|(ix, voters)| {
            if voters.iter().any(|v| is_self(v)) {
                poll.my_votes.push(ix as u32);
            }
            oxidezap_core::PollOptionVotes {
                count: voters.len() as u32,
                voters,
            }
        })
        .collect();
    poll.my_voted |= !poll.my_votes.is_empty();
}

/// Decrypt all stored ballots for a single poll and build a live [`UiEvent::PollVotesUpdated`].
pub(super) async fn aggregate_poll_update_event(
    client: &Client,
    names: &crate::names::NameBook,
    chat_store: &oxidezap_chat_store::ChatStore,
    chat_jid: &whatsapp_rust::wacore_binary::jid::Jid,
    poll_id: &str,
) -> Option<UiEvent> {
    chat_store.flush().await.ok()?;
    let stored = chat_store.message(chat_jid, poll_id).await.ok()??;
    let meta = poll_hydration_meta_of(std::slice::from_ref(&stored));
    let mut msg = stored_to_chat_message(stored);
    hydrate_my_poll_votes(
        client,
        chat_store,
        chat_jid,
        &meta,
        std::slice::from_mut(&mut msg),
    )
    .await;
    let poll = msg.poll?;
    if poll.option_votes.is_empty() {
        return None;
    }
    log::debug!("[hook:poll_vote] options={}", poll.option_votes.len());
    Some(UiEvent::PollVotesUpdated {
        chat_jid: names.chat_key(client, chat_jid).await?,
        poll_id: poll_id.to_string(),
        option_votes: poll.option_votes,
        my_votes: poll.my_votes,
        my_voted: poll.my_voted,
    })
}

fn is_self_address(client: &Client, jid: &whatsapp_rust::wacore_binary::jid::Jid) -> bool {
    [client.pn(), client.lid()]
        .into_iter()
        .flatten()
        .any(|own| own.to_non_ad() == jid.to_non_ad())
}

pub(super) async fn aggregate_event_response(
    client: &Client,
    names: &crate::names::NameBook,
    store: &oxidezap_chat_store::ChatStore,
    chat: &whatsapp_rust::wacore_binary::jid::Jid,
    id: &str,
) -> Option<UiEvent> {
    store.flush().await.ok()?;
    let stored = store.message(chat, id).await.ok()??;
    let meta = poll_hydration_meta_of(std::slice::from_ref(&stored));
    let mut msg = stored_to_chat_message(stored);
    hydrate_event_responses(client, store, chat, &meta, std::slice::from_mut(&mut msg)).await;
    let event = msg.event?;
    log::debug!("[hook:event_rsvp] responses={}", event.rsvps.len());
    Some(UiEvent::EventResponsesUpdated {
        chat_jid: names.chat_key(client, chat).await?,
        event_id: id.to_owned(),
        rsvps: event.rsvps,
        my_rsvp: event.my_rsvp,
    })
}

async fn hydrate_event_responses(
    client: &Client,
    store: &oxidezap_chat_store::ChatStore,
    chat: &whatsapp_rust::wacore_binary::jid::Jid,
    meta: &[PollHydrationMeta],
    messages: &mut [ChatMessage],
) {
    use oxidezap_core::{EventRsvpEntry, EventRsvpStatus};
    use wa::message::event_response_message::EventResponseType as Status;
    let ids: Vec<_> = messages
        .iter()
        .filter(|m| m.event.is_some())
        .map(|m| m.id.clone())
        .collect();
    if ids.is_empty() {
        return;
    }
    let Ok(mut grouped) = store.event_responses_for_messages(chat, &ids).await else {
        return;
    };
    let identities = crate::names::NameBook::new(None);
    for msg in messages {
        let Some(event) = msg.event.as_mut() else {
            continue;
        };
        let Some(rows) = grouped.remove(&msg.id) else {
            continue;
        };
        let Some(m) = meta.iter().find(|m| m.id == msg.id) else {
            continue;
        };
        let Some(creator) = rows
            .last()
            .and_then(|row| m.creator(client, &row.voter_jid))
        else {
            continue;
        };
        let Some(secret) = m.message_secret(store, chat, &creator).await else {
            continue;
        };
        let mut creators = vec![creator.to_non_ad_string()];
        if m.from_me {
            if let Some(alt) = super::ops::own_address(client, !creator.is_lid())
                .filter(|alt| alt.is_lid() != creator.is_lid())
            {
                creators.push(alt.to_non_ad_string());
            }
        } else {
            creators.extend(
                identities
                    .identity(client, &creator)
                    .await
                    .contact_jids
                    .iter()
                    .filter(|j| j.is_lid() != creator.is_lid())
                    .map(|jid| jid.to_non_ad_string()),
            );
        }
        let mut latest = std::collections::HashMap::new();
        for row in rows {
            let is_me = is_self_address(client, &row.voter_jid);
            let jid = row.voter_jid.to_non_ad_string();
            let identity = identities.identity(client, &row.voter_jid).await;
            let other = if is_me {
                super::ops::own_address(client, !row.voter_jid.is_lid())
            } else {
                identity
                    .contact_jids
                    .iter()
                    .find(|j| j.is_lid() != row.voter_jid.is_lid())
                    .cloned()
            };
            let alt = other.map(|id| id.to_non_ad_string()).filter(|v| v != &jid);
            let Some(answer) = creators.iter().find_map(|creator| {
                std::iter::once(jid.as_str())
                    .chain(alt.as_deref())
                    .find_map(|sender| {
                        wacore::event::decrypt_event_response_with_secret(
                            &row.enc_payload,
                            &row.enc_iv,
                            &secret,
                            &msg.id,
                            creator,
                            sender,
                        )
                        .ok()
                    })
            }) else {
                continue;
            };
            let status = match answer.response {
                Some(Status::Going) => EventRsvpStatus::Going,
                Some(Status::NotGoing) => EventRsvpStatus::NotGoing,
                Some(Status::Maybe) => EventRsvpStatus::Maybe,
                _ => EventRsvpStatus::Unknown,
            };
            let key = if is_me {
                String::new()
            } else {
                identity.canonical_jid.clone()
            };
            let entry = EventRsvpEntry {
                responder_jid: jid,
                status,
                extra_guests: answer.extra_guest_count.unwrap_or_default().max(0),
                timestamp_ms: answer.timestamp_ms.unwrap_or(row.sender_ts_ms),
            };
            let slot = latest.entry(key).or_insert_with(|| entry.clone());
            if slot.timestamp_ms <= entry.timestamp_ms {
                *slot = entry;
            }
        }
        event.my_rsvp = latest.get("").map(|r| r.status);
        event.rsvps = latest.into_values().collect();
        event.rsvps.sort_by(|a, b| {
            (a.timestamp_ms, &a.responder_jid).cmp(&(b.timestamp_ms, &b.responder_jid))
        });
    }
}

/// The poll creation a message carries, in any version the store files as
/// a poll.
///
/// One spelling shared by the bubble and the ballot: `poll_of` draws from
/// it and `vote_poll` votes against it, so a variant added here reaches
/// both and a variant missing here misleads neither. v3 first, then v2,
/// then v1 — all three are the same struct, and v3 is what current clients
/// send. v4 is a future-proof wrapper around the same creation, unwrapped
/// for the reason `materialize` peels it: `get_base_message` does not open
/// it, so without this a v4 poll is a creation no lookup below can see.
/// v5/v6 stay out: the classifier files them as unknown rather than polls,
/// and teaching the bubble to draw one while the vote refuses it would be
/// the disagreement this sharing exists to prevent.
pub(super) fn poll_creation_of(message: &wa::Message) -> Option<&wa::message::PollCreationMessage> {
    oxidezap_chat_store::supported_poll_creation_message(message)
}

/// Map the store's durable delivery state onto the one the UI draws.
fn store_status(status: oxidezap_chat_store::MessageStatus) -> MessageStatus {
    use oxidezap_chat_store::MessageStatus as Stored;
    match status {
        // Error is terminal for from_me rows (a nack or a local send failure),
        // so hydration restores the failure indicator rather than grey ticks.
        Stored::Error => MessageStatus::Failed,
        Stored::Pending => MessageStatus::Pending,
        Stored::ServerAck => MessageStatus::Sent,
        Stored::Delivered => MessageStatus::Delivered,
        Stored::Read => MessageStatus::Read,
        Stored::Played => MessageStatus::Played,
    }
}

/// The reply context for a quote the front end composed.
///
/// The quoted copy is rebuilt from the preview rather than kept: nothing
/// stores the original protobuf, and the preview is what the quote bar shows
/// on both sides. Its id and its author are what actually thread the reply,
/// and those are exact.
pub(super) fn quote_context(quoted: &oxidezap_core::QuotedMessage) -> wa::ContextInfo {
    use oxidezap_core::QuotedKind;
    use whatsapp_rust::protobuf::MessageField;

    let caption = (!quoted.preview.is_empty()).then(|| quoted.preview.clone());
    // The body's *kind*, not a sentence about it. Rebuilding every quote as
    // plain text sent the recipient the word "Photo" where their client would
    // have drawn a photo — and `QuotedKind` exists precisely to carry that
    // distinction across a preview that cannot.
    let original = match quoted.kind {
        Some(QuotedKind::Image) => {
            let mut constructed: wa::Message = Default::default();
            constructed.image_message = MessageField::some({
                let mut constructed: wa::message::ImageMessage = Default::default();
                constructed.caption = caption;
                constructed.jpeg_thumbnail = quoted.thumbnail.clone();
                constructed
            });
            constructed
        }
        Some(QuotedKind::Video) => {
            let mut constructed: wa::Message = Default::default();
            constructed.video_message = MessageField::some({
                let mut constructed: wa::message::VideoMessage = Default::default();
                constructed.caption = caption;
                constructed.jpeg_thumbnail = quoted.thumbnail.clone();
                constructed.seconds = quoted.duration_secs;
                constructed
            });
            constructed
        }
        Some(QuotedKind::Audio) => {
            let mut constructed: wa::Message = Default::default();
            constructed.audio_message = MessageField::some({
                let mut constructed: wa::message::AudioMessage = Default::default();
                constructed.seconds = quoted.duration_secs;
                constructed
            });
            constructed
        }
        Some(QuotedKind::Document) => {
            let mut constructed: wa::Message = Default::default();
            constructed.document_message = MessageField::some({
                let mut constructed: wa::message::DocumentMessage = Default::default();
                constructed.caption = caption;
                constructed.jpeg_thumbnail = quoted.thumbnail.clone();
                constructed
            });
            constructed
        }
        Some(QuotedKind::Sticker) => {
            let mut constructed: wa::Message = Default::default();
            constructed.sticker_message = MessageField::some({
                let mut constructed: wa::message::StickerMessage = Default::default();
                constructed.png_thumbnail = quoted.thumbnail.clone();
                constructed.is_animated = Some(quoted.is_animated);
                constructed
            });
            constructed
        }
        None => {
            let mut constructed: wa::Message = Default::default();
            constructed.conversation = Some(quoted.preview.clone());
            constructed
        }
    };
    let mut context = whatsapp_rust::wacore::proto_helpers::build_quote_context(
        quoted.message_id.clone(),
        quoted.sender.clone(),
        &original,
    );
    context.remote_jid.clone_from(&quoted.remote_jid);
    context
}

/// Who this device is linked as, off the device store.
///
/// Both fields are optional because both can genuinely be unknown: a device
/// that has paired but never synced its profile has no push name, and the
/// account row says so rather than inventing one.
pub(super) fn account_event(client: &Arc<Client>) -> UiEvent {
    let device = client.persistence_manager().get_device_snapshot();
    UiEvent::AccountUpdated {
        name: Some(device.push_name.clone()).filter(|name| !name.is_empty()),
        jid: device.pn.as_ref().map(ToString::to_string),
        lid: device.lid.as_ref().map(ToString::to_string),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use whatsapp_rust::protobuf::MessageField;

    #[test]
    fn sticker_pack_archive_and_cover_have_independent_hashes_and_paths() {
        use whatsapp_rust::download::MediaType;
        let mut pack = wa::message::StickerPackMessage::default();
        pack.media_key = Some(vec![1; 32]);
        pack.thumbnail_direct_path = Some("/tray".into());
        pack.thumbnail_enc_sha256 = Some(vec![2; 32]);
        pack.thumbnail_sha256 = Some(vec![3; 32]);
        let mut message = wa::Message::default();
        message.sticker_pack_message = MessageField::some(pack.clone());
        let partial = sticker_pack_of(&message).unwrap();
        assert!(partial.archive.is_none());
        assert!(partial.thumbnail.is_some());
        pack.direct_path = Some("/archive".into());
        pack.file_enc_sha256 = Some(vec![4; 32]);
        pack.file_sha256 = Some(vec![5; 32]);
        pack.file_length = Some(4096);
        message.sticker_pack_message = MessageField::some(pack);
        let content = sticker_pack_of(&message).unwrap();
        let archive = content.archive.unwrap();
        let thumbnail = content.thumbnail.unwrap();
        assert_eq!(archive.download_type, MediaType::StickerPack);
        assert_eq!(thumbnail.download_type, MediaType::StickerPackThumbnail);
        assert_eq!(archive.content_hash(), &[4; 32]);
        assert_eq!(thumbnail.content_hash(), &[2; 32]);
        assert_eq!(thumbnail.file_sha256, [3; 32]);
        assert_eq!(thumbnail.direct_path, "/tray");
        assert!(thumbnail.is_thumbnail);
        assert_eq!(archive.file_length, 4096);
        assert_eq!(thumbnail.file_length, 0);
        assert_eq!(archive.media_key, thumbnail.media_key);
    }

    #[test]
    fn channel_pack_live_projection_and_legacy_reload_agree_and_revocation_erases_it() {
        let mut pack = wa::message::StickerPackMessage::default();
        pack.name = Some("Example animals".into());
        pack.caption = Some("Example caption".into());
        let mut context = wa::ContextInfo::default();
        context.stanza_id = Some("ORIGINAL".into());
        context.forwarding_score = Some(1);
        pack.context_info = MessageField::some(context);
        let mut proto = wa::Message::default();
        proto.sticker_pack_message = MessageField::some(pack);
        assert!(is_forwarded_of(&proto));
        let expected = super::super::live_content_fallback(&proto, false);
        let mut row = stored_poll_creation();
        row.chat_jid = "120363000000000001@newsletter".parse().unwrap();
        row.kind = oxidezap_chat_store::MessageKind::Unknown;
        row.text = None;
        row.message = Some(Box::new(proto));
        let rendered = stored_to_chat_message(row.clone());
        assert!(rendered.is_forwarded);
        assert_eq!(rendered.content, expected);
        assert!(rendered.content.contains("Example caption"));
        assert_eq!(rendered.quoted.unwrap().message_id, "ORIGINAL");
        row.revoked = true;
        let revoked = stored_to_chat_message(row);
        assert_eq!(revoked.content, "[Message deleted]");
        assert!(revoked.quoted.is_none());
    }

    #[test]
    fn future_channel_payload_has_same_safe_fallback_live_and_after_reload() {
        let mut row = stored_poll_creation();
        row.chat_jid = "120363000000000001@newsletter".parse().unwrap();
        row.kind = oxidezap_chat_store::MessageKind::Other("future-internal-label".into());
        row.text = None;
        row.message = None;
        assert_eq!(
            stored_to_chat_message(row).content,
            oxidezap_chat_store::message_fallback(&oxidezap_chat_store::MessageKind::Unknown)
        );
    }

    pub(super) fn stored_poll_creation() -> oxidezap_chat_store::StoredMessage {
        let proto = {
            let mut constructed: wa::Message = Default::default();
            constructed.poll_creation_message_v3 = MessageField::some({
                let mut constructed: wa::message::PollCreationMessage = Default::default();
                constructed.name = Some("Onde jantamos?".into());
                constructed.options = ["Centro", "Praia"]
                    .iter()
                    .map(|name| {
                        let mut constructed: wa::message::poll_creation_message::Option =
                            Default::default();
                        constructed.option_name = Some((*name).to_owned());
                        constructed
                    })
                    .collect();
                constructed.selectable_options_count = Some(1);
                constructed
            });
            constructed
        };
        oxidezap_chat_store::StoredMessage {
            group_membership: None,
            chat_jid: "559900000001-1620000000@g.us".parse().unwrap(),
            id: "3EB0C".to_string(),
            sender_jid: "559900000001@s.whatsapp.net".parse().unwrap(),
            from_me: false,
            timestamp: oxidezap_core::time::now_utc(),
            kind: oxidezap_chat_store::MessageKind::Poll,
            text: None,
            message: Some(Box::new(proto)),
            status: oxidezap_chat_store::MessageStatus::Delivered,
            starred: false,
            edited_at: None,
            revoked: false,
            local_revoke_placeholder: false,
            received_as_shared_history: false,
            unread_backfill: false,
            seq: 1,
            channel_server_id: None,
            views_count: None,
            pinned_until_ms: None,
            scheduled_at_ms: None,
        }
    }

    #[test]
    fn shared_history_is_read_and_not_an_unknown_system_bubble() {
        let mut historical = stored_poll_creation();
        historical.received_as_shared_history = true;
        let mut live = stored_poll_creation();
        live.id = "LIVE".into();
        let messages = stored_with_unread_tail(vec![live, historical], 1);
        assert!(!messages[0].is_read);
        assert!(messages[1].is_read);
        let mut notice = stored_poll_creation();
        notice.kind = oxidezap_chat_store::MessageKind::HistoryNotice;
        notice.text = Some("Shared earlier messages with group members".into());
        notice.message = None;
        let rendered = stored_to_chat_message(notice);
        assert!(matches!(
            rendered.system,
            Some(oxidezap_core::SystemNotice::GroupChanged(_))
        ));
        assert!(!rendered.content.contains("unknown"));
    }

    #[test]
    fn tombstones_and_membership_do_not_displace_unread_messages() {
        let incoming = stored_poll_creation();
        let mut deleted = stored_poll_creation();
        deleted.id = "REVOKED".into();
        deleted.revoked = true;
        let mut notice = stored_poll_creation();
        notice.id = "GROUP".into();
        notice.kind = oxidezap_chat_store::MessageKind::GroupMembership;
        let messages = stored_with_unread_tail(vec![incoming, deleted, notice], 1);
        assert!(!messages[0].is_read);
        assert!(messages[1].is_read);
        assert!(messages[2].is_read);
    }

    #[test]
    fn local_placeholder_does_not_consume_the_hydrated_unread_tail() {
        let mut incoming = stored_poll_creation();
        incoming.id = "REAL-UNREAD".into();
        let mut placeholder = stored_poll_creation();
        placeholder.id = "LOCAL-REVOKE".into();
        placeholder.local_revoke_placeholder = true;
        placeholder.revoked = true;
        let messages = stored_with_unread_tail(vec![incoming, placeholder], 1);
        assert!(!messages[0].is_read);
        assert!(messages[1].is_read);
        assert!(!messages[1].is_from_me);
    }

    #[test]
    fn legacy_contact_rows_project_the_proto_without_a_stored_text_column() {
        let mut stored = stored_poll_creation();
        stored.kind = oxidezap_chat_store::MessageKind::Contact;
        stored.message = Some(Box::new({
            let mut constructed: wa::Message = Default::default();
            constructed.contact_message = MessageField::some({
                let mut constructed: wa::message::ContactMessage = Default::default();
                constructed.display_name = Some("Example Alpha".into());
                constructed.vcard = Some("FN:Example Alpha\nTEL:+55 99 0000-0001".into());
                constructed
            });
            constructed
        }));
        assert_eq!(
            stored_to_chat_message(stored.clone()).content,
            "Example Alpha\n+55 99 0000-0001"
        );
        stored.revoked = true;
        assert_eq!(stored_to_chat_message(stored).content, "[Message deleted]");
    }

    #[test]
    fn other_voters_count_even_without_a_local_ballot() {
        let mut poll = stored_to_chat_message(stored_poll_creation()).poll.unwrap();
        apply_poll_totals(&mut poll, [vec!["10002@lid".into()], vec![]], |_| false);
        assert_eq!(poll.option_votes[0].count, 1);
        assert!(!poll.my_voted);
        assert!(poll.my_votes.is_empty());
    }

    /// A stored poll creation hydrates as a votable poll, with the question
    /// as its content so previews and search read what the bubble draws.
    #[test]
    fn view_once_requires_the_original_or_a_download_not_just_a_still() {
        let mut body = wa::Message::default();
        let mut image = wa::message::ImageMessage::default();
        image.view_once = Some(true);
        image.jpeg_thumbnail = Some(vec![1, 2]);
        body.image_message = MessageField::some(image);
        let still = media::media_of(&body, None).unwrap();
        let original = media::media_of(&body, Some(vec![3, 4])).unwrap();
        assert!(
            !view_once_of(Some(&body), false, Some(&still))
                .unwrap()
                .available
        );
        assert!(
            view_once_of(Some(&body), false, Some(&original))
                .unwrap()
                .available
        );
    }

    #[test]
    fn view_once_audio_is_available_after_wrapping_or_with_an_inline_flag() {
        use oxidezap_core::{ViewOnceContent, ViewOnceKind};
        let mut message = wa::Message::default();
        let mut audio = wa::message::AudioMessage::default();
        audio.direct_path = Some("/v/synthetic".into());
        audio.media_key = Some(vec![1; 32]);
        audio.file_enc_sha256 = Some(vec![2; 32]);
        message.audio_message = MessageField::some(audio);
        let wrapped = super::super::outgoing::wrap_once(message, true);
        let base = oxidezap_chat_store::normalized_message(&wrapped);
        let media = media::media_of(base, None);
        for proto in [&wrapped, base] {
            assert_eq!(
                view_once_of(Some(proto), false, media.as_ref()),
                Some(ViewOnceContent {
                    kind: ViewOnceKind::Audio,
                    available: true
                })
            );
        }
    }

    #[test]
    fn view_once_reload_reveals_only_the_original_and_respects_revocation() {
        use oxidezap_core::{ViewOnceContent, ViewOnceKind};
        let mut row = stored_poll_creation();
        row.kind = oxidezap_chat_store::MessageKind::ViewOnce;
        row.message = None;
        row.text = None;
        assert_eq!(
            stored_to_chat_message(row.clone()).view_once,
            Some(ViewOnceContent {
                kind: ViewOnceKind::Unknown,
                available: false,
            })
        );
        let mut body = wa::Message::default();
        body.conversation = Some("private".into());
        let wrapped = super::super::outgoing::wrap_once(body, true);
        row.text = oxidezap_chat_store::storage_projection(&wrapped).1;
        row.message = Some(Box::new(wrapped));
        let message = stored_to_chat_message(row.clone());
        assert_eq!(message.content, "private");
        assert_eq!(message.public_content(), "① Text");
        assert_eq!(message.preview_text(), "① Text");
        assert!(message.view_once.unwrap().available);
        row.revoked = true;
        let revoked = stored_to_chat_message(row);
        assert!(revoked.view_once.is_none());
        assert!(!revoked.content.contains("private"));
    }

    #[test]
    fn a_stored_poll_creation_hydrates_as_a_votable_poll() {
        let message = stored_to_chat_message(stored_poll_creation());
        let poll = message.poll.expect("a poll creation hydrates a poll");
        assert_eq!(poll.question, "Onde jantamos?");
        assert_eq!(
            poll.options,
            vec!["Centro".to_string(), "Praia".to_string()]
        );
        assert_eq!(poll.selectable_count, 1);
        assert_eq!(message.content, "Onde jantamos?");
    }

    /// A revoked poll is a tombstone, not a ballot: no options to draw and
    /// nothing to vote on.
    #[test]
    fn a_revoked_poll_hydrates_without_poll_content() {
        let mut stored = stored_poll_creation();
        stored.revoked = true;
        let message = stored_to_chat_message(stored);
        assert!(message.poll.is_none());
        assert_eq!(message.content, "[Message deleted]");
    }

    /// An unnamed raw option keeps its slot as an empty placeholder: the
    /// bubble votes by index into this list while the session votes by
    /// index into the raw one, so filtering it out would silently move
    /// every later option onto the wrong ballot line.
    #[test]
    fn an_unnamed_option_keeps_its_index_as_a_placeholder() {
        let mut stored = stored_poll_creation();
        let proto = stored.message.as_mut().expect("proto");
        let creation = proto
            .poll_creation_message_v3
            .as_option_mut()
            .expect("v3 creation");
        creation.options[0].option_name = None;
        let message = stored_to_chat_message(stored);
        let poll = message.poll.expect("a poll creation hydrates a poll");
        assert_eq!(poll.options.len(), 2);
        assert_eq!(poll.options[0], String::new());
        assert_eq!(poll.options[1], "Praia");
    }

    fn stored_poll_v2() -> oxidezap_chat_store::StoredMessage {
        let mut stored = stored_poll_creation();
        let proto = stored.message.as_mut().expect("proto");
        let creation = proto.poll_creation_message_v3.take().expect("v3 creation");
        proto.poll_creation_message_v2 = MessageField::some(creation);
        stored.kind = oxidezap_chat_store::MessageKind::Poll;
        stored
    }

    /// v2 creations hydrate like v3 ones: same struct, same ballot, and the
    /// vote resolves the same variant.
    #[test]
    fn a_v2_creation_hydrates_as_a_votable_poll() {
        let message = stored_to_chat_message(stored_poll_v2());
        let poll = message.poll.expect("a v2 creation hydrates a poll");
        assert_eq!(poll.question, "Onde jantamos?");
        assert_eq!(poll.options.len(), 2);
    }

    /// A v4 future-proof wrapper opens onto the creation inside:
    /// `get_base_message` does not peel it, so without this the poll
    /// renders with no options despite being stored as one.
    #[test]
    fn a_v4_wrapped_creation_hydrates_as_a_votable_poll() {
        let mut stored = stored_poll_v2();
        let proto = stored.message.take().expect("proto");
        stored.message = Some(Box::new({
            let mut constructed: wa::Message = Default::default();
            constructed.poll_creation_message_v4 = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::some(*proto);
                constructed
            });
            constructed
        }));
        let message = stored_to_chat_message(stored);
        let poll = message.poll.expect("a v4 creation hydrates a poll");
        assert_eq!(poll.question, "Onde jantamos?");
        assert_eq!(poll.options.len(), 2);
    }

    #[test]
    fn historical_document_with_caption_keeps_its_title_and_download_metadata() {
        let mut stored = stored_poll_creation();
        stored.kind = oxidezap_chat_store::MessageKind::Document;
        stored.chat_jid = stored.sender_jid.clone();
        let mut proto = wa::Message::default();
        let doc = proto
            .document_with_caption_message
            .get_or_insert_default()
            .message
            .get_or_insert_default()
            .document_message
            .get_or_insert_default();
        doc.title = Some("Scan.png".into());
        doc.file_name = Some("  ".into());
        doc.mimetype = Some("image/png".into());
        doc.file_length = Some(531 * 1024);
        doc.caption = Some("Receipt".into());
        doc.direct_path = Some("/v/scan".into());
        doc.media_key = Some(vec![1; 32]);
        doc.file_enc_sha256 = Some(vec![2; 32]);
        stored.message = Some(Box::new(proto));
        let row = stored_to_chat_message(stored);
        assert!(row.view_once.is_none());
        let media = row.media.unwrap();
        assert_eq!(media.media_type, oxidezap_core::MediaType::Document);
        assert_eq!(media.file_name.as_deref(), Some("Scan.png"));
        assert_eq!(media.caption.as_deref(), Some("Receipt"));
        assert_eq!(media.downloadable.unwrap().file_length, 531 * 1024);
    }

    #[test]
    fn nested_wrappers_hydrate_media_and_quote_from_the_inner_message() {
        let image = {
            let mut constructed: wa::Message = Default::default();
            constructed.image_message = MessageField::some({
                let mut constructed: wa::message::ImageMessage = Default::default();
                constructed.jpeg_thumbnail = Some(vec![1, 2, 3]);
                constructed.context_info = MessageField::some({
                    let mut constructed: wa::ContextInfo = Default::default();
                    constructed.stanza_id = Some("quoted-message".to_string());
                    constructed
                });
                constructed
            });
            constructed
        };
        let associated = {
            let mut constructed: wa::Message = Default::default();
            constructed.associated_child_message = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::some(image);
                constructed
            });
            constructed
        };
        let mut stored = stored_poll_creation();
        stored.kind = oxidezap_chat_store::MessageKind::Image;
        stored.text = None;
        stored.message = Some(Box::new({
            let mut constructed: wa::Message = Default::default();
            constructed.group_mentioned_message = MessageField::some({
                let mut constructed: wa::message::FutureProofMessage = Default::default();
                constructed.message = MessageField::some(associated);
                constructed
            });
            constructed
        }));

        let message = stored_to_chat_message(stored);
        assert!(
            message.media.is_some(),
            "wrapped image media should hydrate"
        );
        assert_eq!(
            message.quoted.expect("wrapped reply quote").message_id,
            "quoted-message"
        );
    }
    #[test]
    fn outgoing_delivery_evidence_survives_hydration_without_promoting_server_ack() {
        use oxidezap_chat_store::MessageStatus as Stored;
        let mut row = stored_poll_creation();
        row.from_me = true;
        for (stored, ui) in [
            (Stored::ServerAck, MessageStatus::Sent),
            (Stored::Delivered, MessageStatus::Delivered),
            (Stored::Read, MessageStatus::Read),
            (Stored::Played, MessageStatus::Played),
        ] {
            row.status = stored;
            assert_eq!(stored_to_chat_message(row.clone()).delivery(), Some(ui));
        }
    }

    #[test]
    fn incoming_played_survives_hydration_without_turning_read_into_played() {
        let mut stored = stored_poll_creation();
        stored.kind = oxidezap_chat_store::MessageKind::Audio;
        for from_me in [false, true] {
            stored.from_me = from_me;
            stored.status = oxidezap_chat_store::MessageStatus::Played;
            assert_eq!(
                stored_to_chat_message(stored.clone()).status,
                MessageStatus::Played
            );
        }
        stored.from_me = false;
        stored.status = oxidezap_chat_store::MessageStatus::Read;
        assert_ne!(stored_to_chat_message(stored).status, MessageStatus::Played);
    }
}

#[cfg(test)]
mod business_tests {
    use super::*;
    use whatsapp_rust::protobuf::MessageField;
    #[test]
    fn older_template_rows_without_denormalized_text_reload_from_the_proto() {
        let mut body = wa::message::interactive_message::Body::default();
        body.text = Some("*Delivery* is ready".into());
        let mut interactive = wa::message::InteractiveMessage::default();
        interactive.body = MessageField::some(body);
        let mut template = wa::message::TemplateMessage::default();
        template.format = Some(
            wa::message::template_message::Format::InteractiveMessageTemplate(interactive.into()),
        );
        let mut proto = wa::Message::default();
        proto.template_message = MessageField::some(template);
        let mut stored = tests::stored_poll_creation();
        stored.kind = oxidezap_chat_store::MessageKind::Template;
        stored.message = Some(Box::new(proto));
        stored.text = None;
        let projected = stored_to_chat_message(stored.clone());
        assert_eq!(projected.content, "*Delivery* is ready");
        assert_eq!(
            projected.business,
            stored
                .message
                .as_deref()
                .and_then(oxidezap_chat_store::business_content)
        );
        stored.revoked = true;
        let revoked = stored_to_chat_message(stored);
        assert!(revoked.business.is_none());
        assert!(revoked.media.is_none());
        assert_eq!(revoked.content, "[Message deleted]");
    }
    #[test]
    fn history_system_stubs_never_displace_unread_content() {
        let mut row = tests::stored_poll_creation();
        row.kind = oxidezap_chat_store::MessageKind::from_db("system".into());
        row.message = None;
        row.text = Some("A member left the group".into());
        row.id = "NOTICE".into();
        let messages = stored_with_unread_tail(vec![tests::stored_poll_creation(), row], 1);
        assert!(!messages[0].is_read);
        assert!(messages[1].is_read);
        assert!(messages[1].system.is_some());
    }

    #[test]
    fn a_membership_row_with_missing_facts_has_an_honest_read_notice() {
        let mut row = tests::stored_poll_creation();
        row.kind = oxidezap_chat_store::MessageKind::GroupMembership;
        row.message = None;
        let messages = stored_with_unread_tail(vec![row], 1);
        assert_eq!(messages[0].content, "Group membership changed");
        assert!(messages[0].is_read);
        assert!(messages[0].system.is_some());
    }
}
