//! Operations a scriptable front end asks for beyond reads and sends:
//! polls, profiles, contacts, locations, status broadcasts, channels,
//! media fetch and history coverage.
//!
//! The shapes returned here are session-owned views — plain data with no
//! wire in them. The daemon maps each onto its protocol DTOs, which is
//! what keeps this crate from depending on the transport it serves.

use oxidezap_chat_store::MessageCoverage;
use whatsapp_rust::wacore::proto_helpers::MessageExt as _;
use whatsapp_rust::wacore_binary::jid::{Jid, JidExt as _};
use whatsapp_rust::waproto::whatsapp as wa;

use super::WhatsAppClient;
use super::convert::{poll_creation_of, stored_to_chat_message};
use crate::exec::Task;

/// How long a backfill waits for the phone's answer to land in the store.
///
/// The request returns as soon as it is sent; the rows arrive later, on the
/// history-sync path. Long enough for a cold phone to wake and answer, short
/// enough that an unreachable one costs a wait and not a hung command.
const HISTORY_SYNC_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Why a schedule did not come back accepted, split by the one fact a
/// caller must not guess: whether the publish may already have reached
/// WhatsApp. A refusal never left (or was conclusively rejected), so
/// asking again is safe; an unknown outcome may still deliver, and a
/// second ask would schedule a duplicate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScheduleFailure {
    Refused(String),
    Unknown(String),
}

impl ScheduleFailure {
    pub fn detail(&self) -> &str {
        match self {
            Self::Refused(detail) | Self::Unknown(detail) => detail,
        }
    }
}

struct StatusAudio {
    mime: String,
    seconds: Option<u32>,
    ptt: bool,
    waveform: Option<Vec<u8>>,
}

impl StatusAudio {
    fn voice(mime: String, seconds: u32) -> Self {
        Self {
            mime,
            seconds: Some(seconds),
            ptt: true,
            waveform: None,
        }
    }

    fn from_message(message: &wa::Message) -> Option<Self> {
        let audio = message.audio_message.as_option()?;
        Some(Self {
            mime: audio
                .mimetype
                .clone()
                .filter(|mime| !mime.is_empty())
                .unwrap_or_else(|| "audio/ogg; codecs=opus".into()),
            seconds: audio.seconds,
            ptt: audio.ptt.unwrap_or(true),
            waveform: audio.waveform.clone(),
        })
    }

    async fn upload(
        self,
        client: &super::Client,
        data: Vec<u8>,
        context: Option<wa::ContextInfo>,
    ) -> Result<wa::Message, String> {
        let uploaded = client
            .upload(
                data,
                whatsapp_rust::download::MediaType::Audio,
                whatsapp_rust::UploadOptions::default(),
            )
            .await
            .map_err(|e| e.to_string())?;
        Ok(self.message(uploaded.into(), context))
    }

    fn message(
        self,
        uploaded: super::outgoing::Uploaded,
        context: Option<wa::ContextInfo>,
    ) -> wa::Message {
        let mut audio = wa::message::AudioMessage::default();
        audio.url = Some(uploaded.url);
        audio.direct_path = Some(uploaded.direct_path);
        audio.media_key = Some(uploaded.media_key);
        audio.file_sha256 = Some(uploaded.file_sha256);
        audio.file_enc_sha256 = Some(uploaded.file_enc_sha256);
        audio.file_length = Some(uploaded.file_length);
        audio.media_key_timestamp = Some(uploaded.media_key_timestamp);
        audio.mimetype = Some(self.mime);
        audio.seconds = self.seconds;
        audio.ptt = Some(self.ptt);
        audio.waveform = self.waveform;
        if let Some(context) = context {
            audio.context_info = whatsapp_rust::protobuf::MessageField::some(context);
        }
        let mut message = wa::Message::default();
        message.audio_message = whatsapp_rust::protobuf::MessageField::some(audio);
        message
    }
}

pub(super) fn attribute_channel_status(message: &mut wa::Message) -> Result<(), String> {
    let context = if let Some(body) = message.extended_text_message.as_option_mut() {
        &mut body.context_info
    } else if let Some(body) = message.image_message.as_option_mut() {
        &mut body.context_info
    } else if let Some(body) = message.video_message.as_option_mut() {
        &mut body.context_info
    } else if let Some(body) = message.audio_message.as_option_mut() {
        &mut body.context_info
    } else {
        return Err("unsupported channel status message".into());
    };
    let mut attribution = wa::StatusAttribution::default();
    attribution.r#type = Some(wa::status_attribution::Type::NewsletterStatus);
    context
        .get_or_insert_default()
        .status_attributions
        .push(attribution);
    Ok(())
}

pub(super) async fn cache_channel_status(
    store: &oxidezap_chat_store::ChatStore,
    channel: &Jid,
    id: &str,
    message: &wa::Message,
    now: whatsapp_rust::wacore::Timestamp,
) -> Result<(), String> {
    let key = oxidezap_core::StatusPostKey {
        origin: channel.to_string(),
        sender: channel.to_string(),
        from_me: true,
        id: id.to_owned(),
    };
    store
        .record_outgoing(
            &Jid::status_broadcast(),
            key.feed_id(),
            message,
            oxidezap_core::time::from_sdk(now),
        )
        .map_err(|e| e.to_string())?;
    store.flush().await.map_err(|e| e.to_string())
}

async fn publish_channel_status(
    live: &super::Session,
    channel: Jid,
    mut message: wa::Message,
    media_type: Option<&str>,
) -> Result<(String, i64), String> {
    use whatsapp_rust::wacore_binary::builder::NodeBuilder;
    attribute_channel_status(&mut message)?;
    let request_id = live.client.generate_message_id();
    let mut plaintext = NodeBuilder::new("plaintext");
    if let Some(kind) = media_type {
        plaintext = plaintext.attr("mediatype", kind.to_owned());
    }
    let stanza = NodeBuilder::new("status")
        .attr("to", channel.clone())
        .attr(
            "type",
            if media_type.is_some() {
                "media"
            } else {
                "text"
            },
        )
        .attr("id", request_id.as_str())
        .children(vec![
            plaintext
                .bytes(whatsapp_rust::waproto::codec::message_to_vec(&message))
                .build(),
        ])
        .build();
    live.client
        .send_node(stanza)
        .await
        .map_err(|e| e.to_string())?;
    let now = whatsapp_rust::wacore::time::now_utc();
    if let Err(error) = cache_channel_status(
        &live.chat_store,
        &channel,
        request_id.as_str(),
        &message,
        now,
    )
    .await
    {
        log::warn!("published channel status could not be cached: {error}");
    }
    Ok((request_id.into_string(), now.as_millis()))
}

pub(super) async fn persist_status_view(
    store: &oxidezap_chat_store::ChatStore,
    origin: &str,
    row: &oxidezap_chat_store::StoredMessage,
) -> Result<(), String> {
    let key = if row.chat_jid.is_status_broadcast() && origin != oxidezap_core::STATUS_BROADCAST_JID
    {
        oxidezap_core::StatusPostKey {
            origin: origin.to_owned(),
            sender: row.sender_jid.to_non_ad_string(),
            from_me: row.from_me,
            id: row.id.clone(),
        }
        .feed_id()
    } else {
        row.id.clone()
    };
    store
        .mark_status_watched(&row.chat_jid, vec![key])
        .map_err(|e| e.to_string())?;
    store.flush().await.map_err(|e| e.to_string())
}

fn status_viewers(receipts: Vec<oxidezap_chat_store::ReceiptEntry>) -> u32 {
    use oxidezap_chat_store::MessageStatus::{Played, Read};
    receipts
        .into_iter()
        .filter(|r| matches!(r.status, Read | Played))
        .map(|r| r.user_jid.into_non_ad())
        .collect::<std::collections::HashSet<_>>()
        .len() as u32
}

pub(super) fn history_sync_progressed(before: MessageCoverage, after: MessageCoverage) -> bool {
    after.stored_count > before.stored_count
        || after
            .oldest_ms
            .zip(before.oldest_ms)
            .is_some_and(|(after, before)| after < before)
}

/// One poll, as its creation message describes it.
///
/// Tallies are not decrypted here: votes arrive encrypted to the creation's
/// secret and counting them is a separate pass. What listing answers is
/// what exists and what can be voted on.
#[derive(Debug, Clone)]
pub struct PollView {
    pub id: String,
    pub chat_jid: String,
    pub question: String,
    pub options: Vec<String>,
    pub selectable_count: u32,
    pub is_quiz: bool,
    /// Per-option tallies matching `options` order, or `None` when they
    /// could not be read: unavailable is not zero votes.
    pub tallies: Option<Vec<PollTallyView>>,
}

/// One option's tally. `anonymous` is `None` when the named-voter list
/// could not be read completely: the unnamed remainder is then unknown,
/// not anonymous.
#[derive(Debug, Clone)]
pub struct PollTallyView {
    pub count: u32,
    pub voters: Vec<String>,
    pub anonymous: Option<u32>,
}

/// Whether a phone number is on WhatsApp.
#[derive(Debug, Clone)]
pub struct ContactCheckView {
    pub phone: String,
    pub is_registered: bool,
    pub jid: Option<String>,
}

/// One address-book row, labels included.
#[derive(Debug, Clone)]
pub struct ContactView {
    /// Identity shared with chat search when a contact has a known alias.
    pub canonical_jid: Option<String>,
    pub jid: String,
    pub name: Option<String>,
    pub push_name: Option<String>,
    pub phone: Option<String>,
    pub is_business: bool,
    pub alias: Option<String>,
    pub tags: Vec<String>,
}

/// The digits a registration lookup asks about, or why they are not a number.
///
/// The floor is core's `MIN_PHONE_DIGITS`, the same bound the click-to-chat
/// parser accepts: a number a link can carry must not fail this lookup for
/// length alone before WhatsApp is ever asked.
fn contact_check_digits(phone: &str) -> Result<String, String> {
    let digits: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    if digits.len() < oxidezap_core::MIN_PHONE_DIGITS {
        return Err(format!("not a phone number: {phone}"));
    }
    Ok(digits)
}

/// An address-book row as the plain view the daemon maps onto its DTO.
fn contact_view_of(entry: oxidezap_chat_store::ContactEntry) -> ContactView {
    let jid = entry.jid.to_string();
    let phone = jid.split('@').next().map(str::to_string);
    let is_business = entry.business_name.is_some();
    ContactView {
        canonical_jid: None,
        jid,
        name: entry.full_name.or(entry.first_name).or(entry.business_name),
        push_name: entry.push_name,
        phone,
        is_business,
        alias: entry.alias,
        tags: entry.tags,
    }
}

/// One subscribed or discovered channel.
#[derive(Debug, Clone)]
pub struct ChannelView {
    pub jid: String,
    pub muted: Option<bool>,
    pub name: String,
    pub description: Option<String>,
    pub subscriber_count: u64,
    pub picture_url: Option<String>,
    pub role: oxidezap_core::ChannelRole,
    pub verified: bool,
    pub invite_code: Option<String>,
    pub following: bool,
    pub category: Option<String>,
    pub reaction_codes: Option<String>,
}

impl ChannelView {
    /// Convert this channel view into an [`oxidezap_core::Chat`], preserving
    /// its `channel_info`, `muted_until`, and display name.
    pub fn into_chat(self) -> oxidezap_core::Chat {
        let mut chat = oxidezap_core::Chat::with_name(self.jid.clone(), self.name);
        chat.muted_until = match self.muted {
            Some(true) => Some(oxidezap_core::time::from_sdk(
                wacore::Timestamp::from_millis(wacore::Timestamp::MAX_MILLIS)
                    .expect("MAX_MILLIS fits UTC"),
            )),
            _ => None,
        };
        chat.channel_info = Some(oxidezap_core::ChannelInfo {
            role: self.role,
            verified: self.verified,
            subscriber_count: self.subscriber_count,
            description: self.description,
            invite_code: self.invite_code,
            picture_url: self.picture_url,
            following: self.following,
            category: self.category,
        });
        chat
    }
}

impl From<ChannelView> for oxidezap_core::Chat {
    fn from(view: ChannelView) -> Self {
        view.into_chat()
    }
}

/// One AI bot entry from WhatsApp's bot directory.
#[derive(Debug, Clone)]
pub struct BotEntryView {
    pub jid: String,
    pub persona_id: String,
    pub card_title: Option<String>,
    pub is_default: bool,
}

/// Embedded music metadata attached to a status update.
#[derive(Debug, Clone)]
pub struct StatusMusicView {
    pub title: Option<String>,
    pub artist: Option<String>,
    pub artist_attribution: Option<String>,
    pub song_id: Option<String>,
}

/// One active 24h status update across personal, group, and channel statuses.
#[derive(Debug, Clone)]
pub struct StatusItemView {
    pub id: String,
    pub origin_jid: String,
    pub sender_jid: String,
    pub sender_name: Option<String>,
    pub from_me: bool,
    pub timestamp_ms: i64,
    pub kind: String,
    pub text: Option<String>,
    pub is_reshared: bool,
    pub music: Option<StatusMusicView>,
    pub mentioned_jids: Vec<String>,
    pub reaction_count: u32,
    pub viewer_count: u32,
    pub viewed: bool,
}

fn music_view_of(em: &wa::EmbeddedMusic) -> Option<StatusMusicView> {
    if em.title.is_none() && em.author.is_none() && em.song_id.is_none() {
        return None;
    }
    Some(StatusMusicView {
        title: em.title.clone(),
        artist: em.author.clone(),
        artist_attribution: em.artist_attribution.clone(),
        song_id: em.song_id.clone(),
    })
}

fn extract_status_metadata(msg: &wa::Message) -> (bool, Option<StatusMusicView>, Vec<String>) {
    let inner = msg
        .group_status_message_v2
        .as_option()
        .and_then(|w| w.message.as_option())
        .or_else(|| {
            msg.group_status_message
                .as_option()
                .and_then(|w| w.message.as_option())
        })
        .unwrap_or_else(|| msg.get_base_message());

    let ctx = inner
        .extended_text_message
        .as_option()
        .and_then(|m| m.context_info.as_option())
        .or_else(|| {
            inner
                .image_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            inner
                .video_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        })
        .or_else(|| {
            inner
                .audio_message
                .as_option()
                .and_then(|m| m.context_info.as_option())
        });

    let is_reshared = ctx
        .and_then(|c| c.status_attribution_type)
        .is_some_and(|t| {
            matches!(
                t,
                wa::context_info::StatusAttributionType::ResharedFromMention
                    | wa::context_info::StatusAttributionType::ResharedFromPost
                    | wa::context_info::StatusAttributionType::ResharedFromPostManyTimes
                    | wa::context_info::StatusAttributionType::ForwardedFromStatus
            )
        });

    let mentioned_jids = ctx.map(|c| c.mentioned_jid.clone()).unwrap_or_default();

    let music = inner
        .extended_text_message
        .as_option()
        .and_then(|m| m.music_metadata.as_option())
        .and_then(music_view_of)
        .or_else(|| {
            inner
                .music_message
                .as_option()
                .and_then(|m| m.embedded_music.as_option())
                .and_then(music_view_of)
        })
        .or_else(|| {
            inner.video_message.as_option().and_then(|v| {
                v.annotations.iter().find_map(|a| {
                    a.embedded_content
                        .as_option()
                        .and_then(|ec| match ec.content.as_ref()? {
                            wa::embedded_content::Content::EmbeddedMusic(em) => music_view_of(em),
                            _ => None,
                        })
                })
            })
        })
        .or_else(|| {
            inner.image_message.as_option().and_then(|im| {
                im.annotations.iter().find_map(|a| {
                    a.embedded_content
                        .as_option()
                        .and_then(|ec| match ec.content.as_ref()? {
                            wa::embedded_content::Content::EmbeddedMusic(em) => music_view_of(em),
                            _ => None,
                        })
                })
            })
        });

    (is_reshared, music, mentioned_jids)
}

/// One per-user receipt (delivered/read/played) on a message or status.
#[derive(Debug, Clone)]
pub struct MessageReceiptView {
    pub user_jid: String,
    pub name: Option<String>,
    pub status: String,
    pub timestamp_ms: i64,
}

/// One reaction on a message. `timestamp_ms` is `None` when the source
/// does not say when it happened; the fetch time is not that time.
#[derive(Debug, Clone)]
pub struct ReactionView {
    pub target_author: Option<String>,
    pub sender_jid: String,
    pub sender_name: Option<String>,
    pub is_contact: bool,
    pub emoji: String,
    pub timestamp_ms: Option<i64>,
}

/// Receipts and reactions for a single message or status update.
#[derive(Debug, Clone, Default)]
pub struct MessageReceiptsView {
    pub receipts: Vec<MessageReceiptView>,
    pub reactions: Vec<ReactionView>,
}

/// One WhatsApp chat list / label materialized from App State (`regular`).
#[derive(Debug, Clone)]
pub struct ChatListLabelView {
    pub id: String,
    pub name: String,
    pub list_type: String,
    pub is_custom: bool,
    pub color: Option<i32>,
    pub order_index: Option<i32>,
    pub chat_jids: Vec<String>,
}

/// Account privacy and advanced privacy settings.
#[derive(Debug, Clone, Default)]
pub struct PrivacySettingsView {
    pub last_seen: Option<String>,
    pub online: Option<String>,
    pub profile_photo: Option<String>,
    pub about: Option<String>,
    pub groups: Option<String>,
    pub read_receipts: Option<String>,
    pub call_add: Option<String>,
    pub messages: Option<String>,
    pub defense: Option<String>,
    pub disable_link_previews: Option<bool>,
}

/// Build a `SyncActionMessageRange` anchored at the latest stored message in `local_chat`.
///
/// WhatsApp mobile/desktop requires a non-empty `messageRange` (with unix-second
/// timestamps) to apply `clearChat` and `deleteChat` across linked devices.
///
/// The wire boundary is a whole second, and a keyed range covers only the
/// boundary messages it names — an unnamed sibling stored in that same
/// second survives a clear/delete (and stays unread under a mark-read)
/// by design, because that is how a message that arrived *during* the
/// action is spared. So the range names every stored message in the
/// boundary second, paging until the second is exhausted however many
/// siblings it holds. The same range serves archive and mark-unread,
/// whose anchors have the same shape.
pub(super) async fn latest_message_range(
    chat_store: &oxidezap_chat_store::ChatStore,
    local_chat: &Jid,
    app_state_chat: &Jid,
) -> wa::sync_action_value::SyncActionMessageRange {
    const PAGE: i64 = 256;
    let mut boundary_secs: Option<i64> = None;
    let mut siblings: Vec<oxidezap_chat_store::StoredMessage> = Vec::new();
    let mut cursor: Option<oxidezap_chat_store::MessageCursor> = None;
    let mut complete = true;
    loop {
        let rows = match chat_store.messages(local_chat, cursor, PAGE).await {
            Ok(rows) => rows,
            Err(_) => {
                complete = false;
                break;
            }
        };
        let Some(oldest) = rows.last() else { break };
        let boundary = *boundary_secs.get_or_insert_with(|| {
            rows.iter()
                .map(|m| m.timestamp.timestamp())
                .max()
                .unwrap_or_default()
        });
        let oldest_secs = oldest.timestamp.timestamp();
        let next_cursor = oxidezap_chat_store::MessageCursor::from(oldest);
        let exhausted = (rows.len() as i64) < PAGE;
        siblings.extend(
            rows.into_iter()
                .filter(|m| m.timestamp.timestamp() == boundary),
        );
        if exhausted || oldest_secs < boundary {
            break;
        }
        cursor = Some(next_cursor);
    }
    let Some(ts_secs) = boundary_secs else {
        let now_secs = whatsapp_rust::wacore::time::now_millis() / 1000;
        let mut range = wa::sync_action_value::SyncActionMessageRange::default();
        range.last_message_timestamp = Some(now_secs);
        return range;
    };
    let mut range = wa::sync_action_value::SyncActionMessageRange::default();
    range.last_message_timestamp = Some(ts_secs);
    // A partial key list is worse than none: keyed, it spares every
    // sibling it failed to name; unkeyed, the whole boundary second is
    // covered. So a page that could not be read, or a sibling no wire
    // key can name, drops the list instead of truncating it.
    if !complete {
        return range;
    }
    let participant_keyed = super::participant_keyed_chat(app_state_chat);
    let mut seen: std::collections::HashSet<(String, bool, Option<String>)> =
        std::collections::HashSet::new();
    for stored in siblings {
        let participant = if participant_keyed && !stored.from_me {
            Some(stored.sender_jid.clone())
        } else {
            None
        };
        if !seen.insert((
            stored.id.clone(),
            stored.from_me,
            participant.as_ref().map(ToString::to_string),
        )) {
            continue;
        }
        let Ok(msg_id) = whatsapp_rust::MessageId::new(stored.id) else {
            range.messages.clear();
            return range;
        };
        let Ok(target) = whatsapp_rust::MessageRef::new(
            app_state_chat,
            msg_id,
            participant.as_ref(),
            stored.from_me,
        ) else {
            range.messages.clear();
            return range;
        };
        let mut msg = wa::sync_action_value::SyncActionMessage::default();
        msg.key = whatsapp_rust::protobuf::MessageField::some(target.to_raw_key());
        msg.timestamp = Some(ts_secs);
        range.messages.push(msg);
    }
    range
}

fn label_list_type_name(label: &whatsapp_rust::wacore::types::labels::ChatLabel) -> String {
    use wa::sync_action_value::label_edit_action::ListType;
    match label.list_type_enum() {
        Some(ListType::UNREAD) => "unread".into(),
        Some(ListType::GROUPS) => "groups".into(),
        Some(ListType::FAVORITES) => "favorites".into(),
        Some(ListType::PREDEFINED) => "predefined".into(),
        Some(ListType::CUSTOM) => "custom".into(),
        Some(ListType::COMMUNITY) => "communities".into(),
        Some(ListType::NONE) => {
            if label.is_custom() {
                "custom".into()
            } else {
                "none".into()
            }
        }
        Some(other) => format!("{other:?}").to_lowercase(),
        None => {
            if label.is_custom() {
                "custom".into()
            } else {
                "other".into()
            }
        }
    }
}

fn parse_bool_setting(value: &str) -> Result<bool, String> {
    match value.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "on" | "yes" => Ok(true),
        "false" | "0" | "off" | "no" => Ok(false),
        other => Err(format!("expected true/false, got {other:?}")),
    }
}

/// How much history the store holds.
#[derive(Debug, Clone, Copy)]
pub struct HistoryCoverage {
    pub stored_count: u64,
    pub oldest_ms: Option<i64>,
    pub newest_ms: Option<i64>,
}

/// One backfilled media file, with the hash the daemon keys its cache by.
#[derive(Debug, Clone)]
pub struct BackfillFile {
    pub message_id: String,
    pub chat_jid: String,
    pub content_hash: Vec<u8>,
    pub bytes: Vec<u8>,
}

/// What a media backfill attempted and fetched.
#[derive(Debug, Clone)]
pub struct BackfillReport {
    pub requested: u64,
    pub files: Vec<BackfillFile>,
}

async fn status_exclusion_audience<Fut: std::future::Future<Output = Result<Jid, String>>>(
    book: Vec<Jid>,
    excluded: Vec<Jid>,
    lookup_lid: impl Fn(Jid) -> Fut,
) -> Result<Vec<Jid>, String> {
    use futures_util::{StreamExt as _, TryStreamExt as _};
    use std::collections::{HashMap, HashSet};

    if excluded.is_empty() {
        return Ok(book);
    }

    // The sender resolves PN addresses again. Use the same LID for checking
    // exclusions and delivering, even if the mapping changes during upload.
    let phones: HashSet<_> = book
        .iter()
        .chain(&excluded)
        .filter(|jid| jid.is_pn())
        .map(Jid::to_non_ad)
        .collect();
    let lids: HashMap<_, _> = futures_util::stream::iter(phones)
        .map(|phone| {
            let lookup = lookup_lid(phone.clone());
            async move {
                let lid = lookup.await?;
                Ok::<_, String>((phone, lid))
            }
        })
        .buffer_unordered(16)
        .try_collect()
        .await?;
    let canonical = |jid: Jid| {
        let jid = jid.to_non_ad();
        lids.get(&jid).cloned().unwrap_or(jid)
    };
    let excluded: HashSet<_> = excluded.into_iter().map(canonical).collect();
    Ok(book
        .into_iter()
        .map(canonical)
        .filter(|jid| !excluded.contains(jid))
        .collect())
}

/// Who a status goes to, and under which setting.
///
/// Anybody named explicitly is an allow list, which is what "share only with
/// these" means. Nobody named is what WhatsApp does by default: the account's
/// own status privacy setting, which a phone keeps in app state — *My
/// contacts* unless somebody changed it, with or without exceptions, or a
/// fixed list. A client that posted to nobody unless told otherwise was a
/// different product from the one on the phone.
async fn status_audience(
    client: &std::sync::Arc<whatsapp_rust::Client>,
    store: &oxidezap_chat_store::ChatStore,
    explicit: Vec<Jid>,
) -> Result<(Vec<Jid>, whatsapp_rust::features::StatusPrivacySetting), String> {
    use whatsapp_rust::features::StatusPrivacySetting;

    if !explicit.is_empty() {
        return Ok((explicit, StatusPrivacySetting::AllowList));
    }
    let setting = client.status().audience();
    // `mode` is the current one; `modes` is the newer repeated form a newer
    // phone may have written instead.
    let mode = setting
        .as_ref()
        .and_then(|action| action.mode.as_ref().or_else(|| action.modes.first()))
        .map(|mode| mode.to_i32());
    let listed = || {
        setting
            .iter()
            .flat_map(|action| &action.user_jid)
            .map(|address| {
                address
                    .parse::<Jid>()
                    .ok()
                    .filter(|jid| jid.is_pn() || jid.is_lid())
                    .ok_or_else(|| "status privacy contains an unsupported recipient".to_string())
            })
            .collect::<Result<Vec<_>, _>>()
    };

    // The address book: people saved under a name, not everybody who ever
    // messaged. Excludes the account itself.
    let own = super::history::own_jids(client);
    let book = || async {
        store
            .contacts(None, 100_000)
            .await
            .map(|entries| {
                entries
                    .into_iter()
                    .filter(|entry| entry.full_name.is_some() || entry.first_name.is_some())
                    .map(|entry| entry.jid)
                    .filter(|jid| jid.is_pn() || jid.is_lid())
                    .filter(|jid| !own.contains(&jid.to_non_ad_string()))
                    .collect::<Vec<Jid>>()
            })
            .map_err(|e| format!("loading contacts failed: {e}"))
    };

    let (audience, privacy) = match mode {
        // The phone's own default.
        Some(2) => (book().await?, StatusPrivacySetting::Contacts),
        None => return Err("status privacy is not known yet; choose recipients explicitly or try again after syncing".into()),
        Some(1) => {
            let listed = listed()?;
            let book = book().await?;
            let audience = status_exclusion_audience(book, listed, |phone| async move {
                client
                    .get_lid_pn_entry(&phone)
                    .await
                    .map_err(|_| "could not verify a status recipient's identity")?
                    .map(|entry| Jid::lid(entry.lid.as_ref()))
                    .ok_or_else(|| "could not verify a status recipient's linked identity".into())
            }).await?;
            (audience, StatusPrivacySetting::DenyList)
        }
        Some(0) => (listed()?, StatusPrivacySetting::AllowList),
        // Close friends and custom lists are kept under names this client does
        // not read. Refused rather than guessed at as an allow list, which
        // would post to nobody or to the wrong people.
        Some(_) => {
            return Err(
                "your status privacy uses a close-friends or custom list this app cannot read yet; choose people explicitly to share"
                    .to_string(),
            );
        }
    };
    if setting != client.status().audience() {
        return Err("status privacy changed while preparing the audience; try again".into());
    }
    if audience.is_empty() {
        return Err(
            "there is nobody to share this status with: your status privacy setting selects no contacts"
                .to_string(),
        );
    }
    Ok((audience, privacy))
}

/// Stored rows as gallery items. Every field the row carries that a
/// gallery surface acts on crosses here — the star flag included, or
/// an item older than the loaded timeline reads unstarred after a
/// restart and its menu stars it again instead of unstarring.
fn shared_media_items(
    messages: Vec<oxidezap_core::ChatMessage>,
    kinds: Vec<String>,
    seqs: Vec<i64>,
    canonical: &str,
) -> Vec<oxidezap_core::SharedMediaItem> {
    let chat_jids = vec![canonical.to_string(); messages.len()];
    shared_media_items_with_jids(messages, kinds, seqs, chat_jids)
}

fn shared_media_items_with_jids(
    messages: Vec<oxidezap_core::ChatMessage>,
    kinds: Vec<String>,
    seqs: Vec<i64>,
    chat_jids: Vec<String>,
) -> Vec<oxidezap_core::SharedMediaItem> {
    messages
        .into_iter()
        .zip(kinds)
        .zip(seqs)
        .zip(chat_jids)
        .filter(|(((msg, _), _), _)| msg.view_once.is_none())
        .map(|(((msg, kind), seq), chat_jid)| {
            let links = oxidezap_core::find_message_links(&msg.content)
                .into_iter()
                .map(|span| span.target)
                .collect();
            let sender_jid = (!msg.sender.is_empty()).then_some(msg.sender);
            oxidezap_core::SharedMediaItem {
                is_from_me: msg.is_from_me,
                message_id: msg.id,
                seq: Some(seq),
                chat_jid,
                sender_jid,
                sender_name: msg.sender_name,
                timestamp_ms: msg.timestamp.timestamp_millis(),
                kind,
                text: msg.content,
                links,
                link_preview: msg.link_preview,
                media: msg.media,
                starred: msg.starred,
            }
        })
        .collect()
}

impl WhatsAppClient {
    /// Interrupt the library's current reconnect wait. Pause/resume wakes the
    /// running supervisor; it does not construct another bot or open a store.
    pub fn retry_connection(&self) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let client = &live.client;
            if !client.auto_reconnect_enabled() {
                return Err("the WhatsApp session has ended".to_string());
            }
            // A click that arrived just after recovery must not drop a healthy
            // connection, or the calls running over it.
            if client.is_socket_connected() {
                return Ok(());
            }
            client.pause().await;
            client.resume();
            Ok(())
        })
    }

    /// Create a poll or quiz in a chat, group, or owned channel (`@newsletter`).
    /// Returns the server-assigned message id and timestamp.
    pub fn create_poll(
        &self,
        to: String,
        question: String,
        options: Vec<String>,
        selectable_count: u32,
        correct_index: Option<usize>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            if question.is_empty() {
                return Err("poll question must not be empty".to_string());
            }
            if options.len() < 2 {
                return Err("a poll needs at least two options".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let sent = if chat.is_newsletter() {
                if let Some(correct_idx) = correct_index {
                    let correct_name = options
                        .get(correct_idx)
                        .ok_or_else(|| format!("correct_index {correct_idx} out of range"))?;
                    let mut correct_opt = wa::message::poll_creation_message::Option::default();
                    correct_opt.option_name = Some(correct_name.clone());
                    let hash = whatsapp_rust::wacore::poll::compute_option_hash(correct_name);
                    let hash_hex: String =
                        hash.as_bytes().iter().map(|b| format!("{b:02x}")).collect();
                    correct_opt.option_hash = Some(hash_hex);

                    let poll_options = options
                        .iter()
                        .map(|o| {
                            let mut opt = wa::message::poll_creation_message::Option::default();
                            opt.option_name = Some(o.clone());
                            opt
                        })
                        .collect();
                    let mut creation = wa::message::PollCreationMessage::default();
                    creation.name = Some(question);
                    creation.options = poll_options;
                    creation.selectable_options_count = Some(1);
                    creation.poll_content_type = Some(wa::message::PollContentType::TEXT);
                    creation.poll_type = Some(wa::message::PollType::QUIZ);
                    creation.correct_answer =
                        whatsapp_rust::protobuf::MessageField::some(correct_opt);
                    let mut msg = wa::Message::default();
                    msg.poll_creation_message_v3 =
                        whatsapp_rust::protobuf::MessageField::some(creation);
                    live.client
                        .send_message(chat.clone(), msg)
                        .await
                        .map_err(|e| e.to_string())?
                } else {
                    live.client
                        .newsletter()
                        .send_poll(&chat, &question, &options, selectable_count.max(1))
                        .await
                        .map_err(|e| e.to_string())?
                }
            } else if let Some(correct_idx) = correct_index {
                let created = live
                    .client
                    .polls()
                    .create_quiz(&chat, &question, &options, correct_idx)
                    .await
                    .map_err(|e| e.to_string())?;
                created.send_result().clone()
            } else {
                let created = live
                    .client
                    .polls()
                    .create(&chat, &question, &options, selectable_count.max(1))
                    .await
                    .map_err(|e| e.to_string())?;
                created.send_result().clone()
            };
            let msg_id = sent.message_id.to_string();
            live.remember_sent(&chat, &msg_id, &sent.message).await;
            Ok((msg_id, whatsapp_rust::wacore::time::now_millis()))
        })
    }

    /// Post a native WhatsApp Channel Question (`QuestionMessage`) to an owned channel.
    pub fn send_channel_question(
        &self,
        channel_jid: String,
        question: String,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "invalid channel JID".to_string())?;
            if !channel.is_newsletter() {
                return Err("channel question requires a @newsletter JID".to_string());
            }
            let question = question.trim();
            if question.is_empty() {
                return Err("question text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut ctx = wa::ContextInfo::default();
            ctx.is_question = Some(true);
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(question.to_owned());
            ext.preview_type = Some(wa::message::extended_text_message::PreviewType::None);
            ext.context_info = whatsapp_rust::protobuf::MessageField::some(ctx);
            let mut inner = wa::Message::default();
            inner.extended_text_message = whatsapp_rust::protobuf::MessageField::some(ext);
            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = whatsapp_rust::protobuf::MessageField::some(inner);
            let mut msg = wa::Message::default();
            msg.question_message = whatsapp_rust::protobuf::MessageField::some(wrapper);

            let res = live
                .client
                .send_message(channel.clone(), msg)
                .await
                .map_err(|e| e.to_string())?;
            live.remember_sent(&channel, res.message_id.as_str(), &res.message)
                .await;
            Ok((
                res.message_id.to_string(),
                whatsapp_rust::wacore::time::now_millis(),
            ))
        })
    }

    /// Send a WebP sticker reaction from a daemon-local file.
    pub fn send_sticker_reaction(
        &self,
        chat_jid: String,
        message_id: String,
        file_path: String,
    ) -> Task<Result<(String, i64), String>> {
        self.send_sticker_reaction_with(chat_jid, message_id, move || {
            super::sends::read_sticker_file(&file_path)
        })
    }

    pub fn send_sticker_reaction_bytes(
        &self,
        chat_jid: String,
        message_id: String,
        raw_bytes: Vec<u8>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            Self::send_sticker_reaction_inner(session, chat_jid, message_id, raw_bytes).await
        })
    }

    pub fn send_sticker_reaction_with(
        &self,
        chat_jid: String,
        message_id: String,
        read: impl FnOnce() -> Result<Vec<u8>, String> + Send + 'static,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let raw_bytes = crate::exec::unblock(read)
                .await
                .map_err(|e| e.to_string())??;
            Self::send_sticker_reaction_inner(session, chat_jid, message_id, raw_bytes).await
        })
    }

    async fn send_sticker_reaction_inner(
        session: super::SessionSlot,
        chat_jid: String,
        message_id: String,
        raw_bytes: Vec<u8>,
    ) -> Result<(String, i64), String> {
        let chat: Jid = chat_jid
            .parse()
            .map_err(|_| "invalid chat JID".to_string())?;
        let Some(live) = session.lock().await.clone() else {
            return Err("no session yet".to_string());
        };
        let stored = live
            .chat_store
            .message(&chat, &message_id)
            .await
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "target message not found in local store".to_string())?;
        if raw_bytes.is_empty() {
            return Err("webp file is empty".to_string());
        }
        if raw_bytes.len() > 1024 * 1024 {
            return Err("sticker reaction WebP exceeds 1 MiB".to_string());
        }
        let mut sticker = super::sends::sticker_metadata(&raw_bytes)?;
        let file_len = raw_bytes.len() as u64;
        let webp_reaction = format!("webp:{}", oxidezap_core::base64::encode(&raw_bytes));
        let uploaded = live
            .client
            .upload(
                raw_bytes,
                whatsapp_rust::download::MediaType::Sticker,
                whatsapp_rust::upload::UploadOptions::default(),
            )
            .await
            .map_err(|e| e.to_string())?;

        let mut parent_key = wa::MessageKey::default();
        parent_key.remote_jid = Some(chat.to_non_ad_string());
        parent_key.from_me = Some(stored.from_me);
        parent_key.id = Some(message_id);
        if chat.is_group() && !stored.from_me {
            parent_key.participant = Some(stored.sender_jid.to_non_ad_string());
        }

        let mut assoc = wa::MessageAssociation::default();
        assoc.association_type = Some(wa::message_association::AssociationType::StickerAnnotation);
        assoc.parent_message_key = whatsapp_rust::protobuf::MessageField::some(parent_key.clone());

        let mut mci = wa::MessageContextInfo::default();
        mci.message_association = whatsapp_rust::protobuf::MessageField::some(assoc);

        sticker.url = Some(uploaded.url);
        sticker.direct_path = Some(uploaded.direct_path);
        sticker.media_key = Some(uploaded.media_key.as_bytes().to_vec());
        sticker.file_enc_sha256 = Some(uploaded.file_enc_sha256.as_bytes().to_vec());
        sticker.file_sha256 = Some(uploaded.file_sha256.as_bytes().to_vec());
        sticker.file_length = Some(file_len);

        let mut msg = wa::Message::default();
        msg.message_context_info = whatsapp_rust::protobuf::MessageField::some(mci);
        msg.sticker_message = whatsapp_rust::protobuf::MessageField::some(sticker);

        let res = live
            .client
            .send_message(chat.clone(), msg)
            .await
            .map_err(|e| e.to_string())?;
        let now = oxidezap_core::time::now_utc();
        live.emit_outgoing_reaction(&chat, &parent_key, &webp_reaction)
            .await;
        Ok((res.message_id.to_string(), now.timestamp_millis()))
    }

    /// Send a grouped media album (2+ photos/videos) linked to a parent `AlbumMessage`.
    pub fn send_album(
        &self,
        to: String,
        file_paths: Vec<String>,
        caption: Option<String>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            if file_paths.len() < 2 {
                return Err("an album requires at least 2 media files".to_string());
            }
            let chat = super::groups::parse_participant(&to)?;
            let mut items = Vec::with_capacity(file_paths.len());
            let mut expected_image_count = 0u32;
            let mut expected_video_count = 0u32;
            for raw in &file_paths {
                let path = std::path::PathBuf::from(raw);
                let ext = path
                    .extension()
                    .and_then(|e| e.to_str())
                    .unwrap_or("")
                    .to_ascii_lowercase();
                let (kind, mime_type) = match ext.as_str() {
                    "jpg" | "jpeg" => {
                        expected_image_count += 1;
                        (
                            oxidezap_core::OutgoingMedia::Image,
                            "image/jpeg".to_string(),
                        )
                    }
                    "png" => {
                        expected_image_count += 1;
                        (oxidezap_core::OutgoingMedia::Image, "image/png".to_string())
                    }
                    "webp" => {
                        expected_image_count += 1;
                        (
                            oxidezap_core::OutgoingMedia::Image,
                            "image/webp".to_string(),
                        )
                    }
                    "mp4" | "m4v" | "mov" => {
                        expected_video_count += 1;
                        (oxidezap_core::OutgoingMedia::Video, "video/mp4".to_string())
                    }
                    other => {
                        return Err(format!(
                            "unsupported album media extension .{other}; use jpg, png, webp, or mp4"
                        ));
                    }
                };
                let file_name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("album_item")
                    .to_string();
                items.push((path, kind, mime_type, file_name));
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };

            // Every item is read, prepared and uploaded before the parent
            // is sent: a missing or unreadable file must fail the command
            // with nothing visible to recipients, not leave an empty or
            // partial album behind.
            let mut caption_slot = caption;
            let mut children = Vec::with_capacity(items.len());
            for (path, kind, mime_type, file_name) in items {
                let data = crate::exec::unblock(move || std::fs::read(&path))
                    .await
                    .map_err(|e| format!("failed to read album item: {e}"))?
                    .map_err(|e| format!("failed to read album item: {e}"))?;
                if data.is_empty() {
                    return Err("album media file is empty".to_string());
                }
                let file = super::OutgoingFile {
                    view_once: false,
                    data,
                    kind,
                    mime_type,
                    file_name,
                    caption: caption_slot.take(),
                };
                let (shape, mut file) =
                    crate::exec::unblock(move || super::outgoing::prepare_for_send(file))
                        .await
                        .map_err(|e| format!("could not prepare album item: {e}"))??;
                let raw_bytes = std::mem::take(&mut file.data);
                let (media_type, upload_opts) = file.upload_options();
                let uploaded = live
                    .client
                    .upload(raw_bytes, media_type, upload_opts)
                    .await
                    .map(super::outgoing::Uploaded::from)
                    .map_err(|e| e.to_string())?;
                children.push(super::outgoing::message(&file, shape, uploaded, None));
            }

            let mut album_proto = wa::Message::default();
            album_proto.album_message = whatsapp_rust::protobuf::MessageField::some({
                let mut a = wa::message::AlbumMessage::default();
                a.expected_image_count = Some(expected_image_count);
                a.expected_video_count = Some(expected_video_count);
                a
            });
            let parent_id = live.client.generate_message_id();
            let now = oxidezap_core::time::now_utc();
            super::record_outgoing(
                &live.chat_store,
                &chat,
                parent_id.as_str(),
                &album_proto,
                &live.resolve_chat_names,
            )?;
            let parent_opts =
                whatsapp_rust::SendOptions::default().with_message_id(parent_id.clone());
            live.client
                .send(whatsapp_rust::SendRequest::new(&chat, album_proto).with_options(parent_opts))
                .await
                .map_err(|e| {
                    super::mark_send_failed(&live.chat_store, &chat, parent_id.as_str());
                    e.to_string()
                })?;

            live.emit_outgoing_live_message(&chat, parent_id.as_str())
                .await;
            let mut parent_key = wa::MessageKey::default();
            parent_key.remote_jid = Some(chat.to_string());
            parent_key.from_me = Some(true);
            parent_key.id = Some(parent_id.as_str().to_string());

            let total = children.len();
            for (index, child) in children.into_iter().enumerate() {
                // WA Web's album envelope: the media inside
                // `associated_child_message`, the association on the
                // wrapper. Attaching it to the media itself is what
                // receivers that expect the envelope fail to group.
                let child_msg = whatsapp_rust::wacore::proto_helpers::wrap_as_album_child(
                    child,
                    parent_key.clone(),
                );
                let child_id = live.client.generate_message_id();
                // A failure from here is a partial album that already
                // exists; the error names it so a retry is a decision,
                // not a duplicate.
                let partial = |reason: String| {
                    format!(
                        "album {} partially sent ({index} of {total} items): {reason}",
                        parent_id.as_str()
                    )
                };
                super::record_outgoing(
                    &live.chat_store,
                    &chat,
                    child_id.as_str(),
                    &child_msg,
                    &live.resolve_chat_names,
                )
                .map_err(partial)?;
                let child_opts =
                    whatsapp_rust::SendOptions::default().with_message_id(child_id.clone());
                live.client
                    .send(
                        whatsapp_rust::SendRequest::new(&chat, child_msg).with_options(child_opts),
                    )
                    .await
                    .map_err(|e| {
                        super::mark_send_failed(&live.chat_store, &chat, child_id.as_str());
                        partial(e.to_string())
                    })?;
                live.emit_outgoing_live_message(&chat, child_id.as_str())
                    .await;
            }
            let _ = live.chat_store.flush().await;
            Ok((parent_id.into_string(), now.timestamp_millis()))
        })
    }

    /// Bundle WebP files into a ZIP and send a `StickerPackMessage`.
    pub fn send_sticker_pack(
        &self,
        to: String,
        name: String,
        publisher: String,
        files: Vec<String>,
        description: Option<String>,
        caption: Option<String>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            use whatsapp_rust::download::MediaType;
            use whatsapp_rust::wacore::sticker_pack::{
                MediaUploadInfo, StickerInput, StickerPackMetadata, build_sticker_pack_message,
                create_sticker_pack_zip,
            };

            if files.is_empty() {
                return Err("a sticker pack requires at least one WebP file".to_string());
            }
            let chat = super::groups::parse_participant(&to)?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut raw_stickers = Vec::with_capacity(files.len());
            for path in files {
                let shown = path.clone();
                let bytes = crate::exec::unblock(move || std::fs::read(&path))
                    .await
                    .map_err(|e| format!("failed to read sticker file: {e}"))?
                    .map_err(|e| format!("failed to read sticker file: {e}"))?;
                // The ZIP builder archives whatever it is given under a
                // `.webp` name; format and dimensions are checked here,
                // where the file can still be named in the error.
                validate_sticker_webp(&bytes).map_err(|reason| format!("{shown}: {reason}"))?;
                raw_stickers.push(bytes);
            }
            let pack_id = format!("pack-{}", live.client.generate_message_id().as_str());
            let inputs: Vec<StickerInput<'_>> = raw_stickers
                .iter()
                .map(|b| StickerInput::new(b.as_slice()))
                .collect();
            let cover = raw_stickers[0].as_slice();
            let zip_result = create_sticker_pack_zip(&pack_id, &inputs, cover)
                .map_err(|e| format!("failed to build sticker pack zip: {e}"))?;

            // Encode a small JPEG thumbnail from the cover WebP. The cover
            // was validated above, so a failure here is a failure, not a
            // placeholder thumbnail shipped in its place.
            let cover = raw_stickers.swap_remove(0);
            drop(raw_stickers);
            let thumb_bytes = crate::exec::unblock(move || sticker_cover_thumbnail(&cover))
                .await
                .map_err(|e| format!("failed to build sticker pack thumbnail: {e}"))??;

            let zip_upload = live
                .client
                .upload(
                    zip_result.zip_bytes.clone(),
                    MediaType::StickerPack,
                    whatsapp_rust::UploadOptions::default(),
                )
                .await
                .map_err(|e| format!("failed to upload sticker pack zip: {e}"))?;
            let thumb_upload = live
                .client
                .upload(
                    thumb_bytes,
                    MediaType::StickerPackThumbnail,
                    whatsapp_rust::UploadOptions::default().with_media_key(zip_upload.media_key),
                )
                .await
                .map_err(|e| format!("failed to upload sticker pack thumbnail: {e}"))?;

            let zip_info = MediaUploadInfo::new(
                zip_upload.direct_path,
                zip_upload.media_key,
                zip_upload.file_sha256,
                zip_upload.file_enc_sha256,
                zip_upload.file_length,
                zip_upload.media_key_timestamp,
            );
            let thumb_info = MediaUploadInfo::new(
                thumb_upload.direct_path,
                thumb_upload.media_key,
                thumb_upload.file_sha256,
                thumb_upload.file_enc_sha256,
                thumb_upload.file_length,
                thumb_upload.media_key_timestamp,
            );
            let mut meta = StickerPackMetadata::new(pack_id, name, publisher);
            if let Some(d) = description {
                meta = meta.with_description(d);
            }
            if let Some(c) = caption {
                meta = meta.with_caption(c);
            }
            let msg = build_sticker_pack_message(&zip_result, &zip_info, &thumb_info, meta)
                .map_err(|e| format!("failed to build sticker pack message: {e}"))?;

            let msg_id = live.client.generate_message_id();
            super::record_outgoing(
                &live.chat_store,
                &chat,
                msg_id.as_str(),
                &msg,
                &live.resolve_chat_names,
            )?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
            match live
                .client
                .send(whatsapp_rust::SendRequest::new(&chat, msg).with_options(options))
                .await
            {
                Ok(_) => {
                    live.emit_outgoing_live_message(&chat, msg_id.as_str())
                        .await;
                    Ok((
                        msg_id.into_string(),
                        whatsapp_rust::wacore::time::now_millis(),
                    ))
                }
                Err(e) => {
                    super::mark_send_failed(&live.chat_store, &chat, msg_id.as_str());
                    Err(e.to_string())
                }
            }
        })
    }

    /// Delete (revoke) one of your own status updates across recipients.
    pub fn delete_status(&self, status_id: String) -> Task<Result<(), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let (recipients, privacy) =
                status_audience(&live.client, &live.chat_store, Vec::new()).await?;
            let msg_id = whatsapp_rust::MessageId::new(status_id.clone())
                .map_err(|e| format!("invalid status id: {e}"))?;
            live.client
                .status()
                .revoke(
                    msg_id,
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Mark a status update as viewed and send a read receipt to its author.
    pub fn view_status(&self, origin_jid: String, status_id: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let since_ms = whatsapp_rust::wacore::time::now_millis().saturating_sub(86_400_000 * 7);
            let rows = live
                .chat_store
                .active_statuses(since_ms, Some(origin_jid.clone()))
                .await
                .map_err(|e| e.to_string())?;
            let (origin, stored) = rows
                .into_iter()
                .find(|(_, s)| s.id == status_id)
                .ok_or_else(|| format!("status {status_id} not found in {origin_jid}"))?;
            if !stored.from_me {
                let chat: Jid = origin
                    .parse()
                    .map_err(|_| "invalid origin JID".to_string())?;
                live.client
                    .mark_as_read(
                        &chat,
                        Some(&stored.sender_jid),
                        &[oxidezap_core::StatusPostKey::broadcast_wire_id(&status_id)],
                    )
                    .await
                    .map_err(|e| e.to_string())?;
                persist_status_view(&live.chat_store, &origin, &stored).await?;
            }
            Ok(())
        })
    }

    /// Vote on a poll by option index.
    ///
    /// The names, the secret and the creator behind those indexes come from
    /// the stored creation message: a vote encrypts the option hashes to
    /// the creation's secret, and none of the three is guessable. The
    /// secret is read off the stored proto first, falling back to the
    /// library's own secret index for rows compacted before votes existed
    /// — those had the envelope stripped and history never overwrites them,
    /// so without the fallback they stay unvotable forever.
    pub fn vote_poll(
        &self,
        chat_jid: String,
        poll_id: String,
        selected_option_indices: Vec<u32>,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        let ui_tx = self.ui_sender.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            if selected_option_indices.is_empty() {
                return Err("no options selected".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &poll_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "poll message not found".to_string())?;
            let proto = stored
                .message
                .as_deref()
                .ok_or_else(|| "that message has no poll content".to_string())?;
            let base = proto.get_base_message();
            let creation =
                poll_creation_of(base).ok_or_else(|| "that message is not a poll".to_string())?;
            let mut names = Vec::with_capacity(selected_option_indices.len());
            for index in &selected_option_indices {
                let option = creation
                    .options
                    .get(*index as usize)
                    .and_then(|o| o.option_name.clone())
                    .ok_or_else(|| format!("poll has no option {index}"))?;
                names.push(option);
            }
            if chat.is_newsletter() {
                let server_id = stored
                    .channel_server_id
                    .ok_or_else(|| "channel poll has no server_id".to_string())?;
                let option_hashes: Vec<_> = names
                    .iter()
                    .map(|name| whatsapp_rust::wacore::poll::compute_option_hash(name))
                    .collect();
                let stanza = live
                    .client
                    .newsletter()
                    .send_poll_vote_raw(&chat, server_id, &option_hashes)
                    .await
                    .map_err(|e| e.to_string())?;
                if let Err(error) = live.chat_store.record_operation(&chat, stanza.as_str()) {
                    log::warn!(
                        "channel poll vote was sent but its acknowledgement could not be tracked: {error}"
                    );
                }
                return Ok(());
            }
            let creator = creation_creator(&live, &chat, &stored)
                .await
                .ok_or_else(|| "account JID unavailable for poll vote".to_string())?;
            let secret = base
                .message_context_info
                .as_option()
                .and_then(|info| info.message_secret.clone());
            let secret = match secret {
                Some(secret) => secret,
                None => live
                    .chat_store
                    .poll_secret(&chat, &creator, &poll_id)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?
                    .ok_or_else(|| "the poll's secret was not stored".to_string())?,
            };
            let secret = wacore::types::message_secret::MessageSecret::try_from(secret)
                .map_err(|error| error.to_string())?;
            let result = live
                .client
                .polls()
                .vote_raw(&chat, &poll_id, &creator, &secret, &names)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(poll_update) = result.message.poll_update_message.as_option()
                && let Some(vote) = poll_update.vote.as_option()
                && let (Some(enc_payload), Some(enc_iv)) =
                    (vote.enc_payload.clone(), vote.enc_iv.clone())
                && !enc_payload.is_empty()
                && !enc_iv.is_empty()
                && let Some(voter) = if creator.is_lid() {
                    live.client.lid().or_else(|| live.client.pn())
                } else {
                    live.client.pn()
                }
            {
                let vote_ts = poll_update
                    .sender_timestamp_ms
                    .unwrap_or_else(whatsapp_rust::wacore::time::now_millis);
                let _ = live.chat_store.record_poll_vote(
                    chat.clone(),
                    poll_id.clone(),
                    voter.to_non_ad(),
                    enc_payload,
                    enc_iv,
                    vote_ts,
                );
                let _ = live.chat_store.flush().await;
                if let Some(event) = super::convert::aggregate_poll_update_event(
                    &live.client, &live.names,
                    &live.chat_store,
                    &chat,
                    &poll_id,
                )
                .await
                {
                    let _ = ui_tx.send(event);
                }
            }
            if let Err(error) = live
                .chat_store
                .record_operation(&chat, result.message_id.as_str())
            {
                log::warn!(
                    "poll vote was sent but its acknowledgement could not be tracked: {error}"
                );
            }
            Ok(())
        })
    }

    /// Polls as their creation messages describe them, newest first.
    pub fn list_polls(
        &self,
        chat_jid: Option<String>,
        limit: i64,
    ) -> Task<Result<Vec<PollView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = chat_jid
                .map(|j| {
                    j.parse::<Jid>()
                        .map_err(|_| "not a chat address".to_string())
                })
                .transpose()?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let limit = limit.clamp(1, 100) as usize;
            let mut polls = Vec::with_capacity(limit);
            let mut before = None;
            while polls.len() < limit {
                let rows = live
                    .chat_store
                    .poll_messages_page(chat.as_ref(), before, limit as i64)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?;
                if rows.is_empty() {
                    break;
                }
                let page_is_short = rows.len() < limit;
                before = rows.last().map(oxidezap_chat_store::MessageCursor::from);
                for row in rows {
                    if polls.len() >= limit {
                        break;
                    }
                    if let Some(mut view) = poll_view_of(&row) {
                        hydrate_poll_tallies(&live, &row, &mut view).await;
                        polls.push(view);
                    }
                }
                if page_is_short {
                    break;
                }
            }
            Ok(polls)
        })
    }

    /// One poll by its message id.
    pub fn get_poll(
        &self,
        chat_jid: String,
        poll_id: String,
    ) -> Task<Result<Option<PollView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &poll_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let Some(row) = stored else {
                return Ok(None);
            };
            let Some(mut view) = poll_view_of(&row) else {
                return Ok(None);
            };
            hydrate_poll_tallies(&live, &row, &mut view).await;
            Ok(Some(view))
        })
    }

    /// Send a location pin.
    pub fn send_location(
        &self,
        to: String,
        latitude: f64,
        longitude: f64,
        name: Option<String>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            if !latitude.is_finite() || !longitude.is_finite() {
                return Err("invalid coordinates".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let message = {
                let mut constructed: wa::Message = Default::default();
                constructed.location_message = whatsapp_rust::protobuf::MessageField::some({
                    let mut constructed: wa::message::LocationMessage = Default::default();
                    constructed.degrees_latitude = Some(latitude);
                    constructed.degrees_longitude = Some(longitude);
                    constructed.name = name;
                    constructed
                });
                constructed
            };
            let client = &live.client;
            let msg_id = client.generate_message_id();
            super::record_outgoing(
                &live.chat_store,
                &chat,
                msg_id.as_str(),
                &message,
                &live.resolve_chat_names,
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

    /// Send a vCard 3.0 shared contact message.
    pub fn send_contact(
        &self,
        to: String,
        name: String,
        phone: String,
        org: Option<String>,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            let display_name = name.trim().to_string();
            let phone_clean = phone.trim().to_string();
            if display_name.is_empty() || phone_clean.is_empty() {
                return Err("contact name and phone must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let vcard = build_vcard(&display_name, &phone_clean, org.as_deref());

            let mut message = wa::Message::default();
            message.contact_message = whatsapp_rust::protobuf::MessageField::some({
                let mut c = wa::message::ContactMessage::default();
                c.display_name = Some(display_name);
                c.vcard = Some(vcard);
                c
            });
            let client = &live.client;
            let msg_id = client.generate_message_id();
            super::record_outgoing(
                &live.chat_store,
                &chat,
                msg_id.as_str(),
                &message,
                &live.resolve_chat_names,
            )?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
            match client
                .send(whatsapp_rust::SendRequest::new(&chat, message).with_options(options))
                .await
            {
                Ok(_) => {
                    live.emit_outgoing_live_message(&chat, msg_id.as_str())
                        .await;
                    Ok((
                        msg_id.into_string(),
                        whatsapp_rust::wacore::time::now_millis(),
                    ))
                }
                Err(e) => {
                    super::mark_send_failed(&live.chat_store, &chat, msg_id.as_str());
                    Err(e.to_string())
                }
            }
        })
    }

    /// Create and send an E2E event message, persisting its secret in `chat_store`.
    #[allow(clippy::too_many_arguments)]
    pub fn send_event(
        &self,
        to: String,
        name: String,
        description: Option<String>,
        start_time: Option<i64>,
        end_time: Option<i64>,
        join_link: Option<String>,
        extra_guests_allowed: bool,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to.parse().map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let params = whatsapp_rust::features::EventCreationParams::builder()
                .name(name)
                .maybe_description(description)
                .maybe_start_time(start_time)
                .maybe_end_time(end_time)
                .maybe_join_link(join_link)
                .extra_guests_allowed(extra_guests_allowed)
                .build();
            let created = live
                .client
                .events()
                .create(&chat, params)
                .await
                .map_err(|e| e.to_string())?;
            let (send_result, _creator, _secret) = created.into_parts();
            let msg_id = send_result.message_id.to_string();
            let now = oxidezap_core::time::now_utc();
            if let Err(err) =
                live.chat_store
                    .record_outgoing(&chat, &msg_id, &send_result.message, now)
            {
                log::warn!("sent event could not be cached: {err}");
            }
            live.emit_outgoing_live_message(&chat, msg_id.as_str())
                .await;
            Ok((msg_id, now.timestamp_millis()))
        })
    }

    /// RSVP to an existing stored event message.
    pub fn respond_event(
        &self,
        chat_jid: String,
        event_id: String,
        response: String,
        extra_guests: Option<i32>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::EventResponseType;
        let ui_tx = self.ui_sender.clone();
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let resp_type = match response.trim().to_ascii_lowercase().as_str() {
                "going" | "yes" => EventResponseType::Going,
                "not-going" | "not_going" | "no" => EventResponseType::NotGoing,
                "maybe" => EventResponseType::Maybe,
                other => {
                    return Err(format!(
                        "invalid RSVP '{other}' (expected: going, not-going, maybe)"
                    ));
                }
            };
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &event_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "event message not found".to_string())?;
            let proto = stored
                .message
                .as_deref()
                .ok_or_else(|| "stored event has no payload".to_string())?;
            let base = proto.get_base_message();
            let event = base
                .event_message
                .as_option()
                .ok_or("message is not an event")?;
            if stored.revoked || event.is_canceled == Some(true) {
                return Err("the event was cancelled or removed".into());
            }
            if extra_guests.is_some_and(|count| {
                count < 0 || (count > 0 && event.extra_guests_allowed != Some(true))
            }) {
                return Err("invalid extra guest count for this event".into());
            }
            let creator = creation_creator(&live, &chat, &stored)
                .await
                .ok_or_else(|| "cannot resolve event creator JID".to_string())?;
            let secret = match base
                .message_context_info
                .as_option()
                .and_then(|info| info.message_secret.clone())
            {
                Some(secret) => secret,
                None => live
                    .chat_store
                    .poll_secret(&stored.chat_jid, &creator, &stored.id)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?
                    .ok_or_else(|| "event message secret not found".to_string())?,
            };
            let secret = wacore::types::message_secret::MessageSecret::try_from(secret)
                .map_err(|error| error.to_string())?;
            let res = live
                .client
                .events()
                .respond_raw(&chat, &event_id, &creator, &secret, resp_type, extra_guests)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(answer) = res.message.enc_event_response_message.as_option()
                && let (Some(payload), Some(iv)) = (&answer.enc_payload, &answer.enc_iv)
                && let Some(own) = live
                    .client
                    .lid()
                    .filter(|_| creator.is_lid())
                    .or_else(|| live.client.pn())
            {
                if let Err(err) = live.chat_store.record_event_response(
                    chat.clone(),
                    event_id.clone(),
                    own.to_non_ad(),
                    payload.clone(),
                    iv.clone(),
                    wacore::time::now_millis(),
                ) {
                    log::warn!("[hook:event_rsvp] sent but could not persist: {err}");
                } else if let Some(update) = super::convert::aggregate_event_response(
                    &live.client,
                    &live.names,
                    &live.chat_store,
                    &chat,
                    &event_id,
                )
                .await
                {
                    let _ = ui_tx.send(update);
                }
            }

            Ok((
                res.message_id.to_string(),
                whatsapp_rust::wacore::time::now_millis(),
            ))
        })
    }

    /// Schedule a text message for later delivery (`send_at` in Unix seconds).
    pub fn schedule_message(
        &self,
        to: String,
        text: String,
        send_at: u64,
    ) -> Task<Result<(String, String, u64, String), ScheduleFailure>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = to
                .parse()
                .map_err(|_| ScheduleFailure::Refused("not a chat address".to_string()))?;
            let body = text.trim();
            if body.is_empty() {
                return Err(ScheduleFailure::Refused(
                    "scheduled message text must not be empty".to_string(),
                ));
            }
            let Some(live) = session.lock().await.clone() else {
                return Err(ScheduleFailure::Refused("no session yet".to_string()));
            };
            let mut msg = wa::Message::default();
            msg.conversation = Some(body.to_string());
            let mut prepared = live
                .client
                .scheduled()
                .prepare(&chat, msg, send_at)
                .map_err(|e| ScheduleFailure::Refused(e.to_string()))?;
            let reveal_key_id = prepared.reveal_key_id().to_string();
            let envelope = prepared.envelope().clone();
            let msg_id = prepared
                .message_ref()
                .map_err(|e| ScheduleFailure::Refused(e.to_string()))?
                .id()
                .to_string();
            // Persist the envelope (its proto carries the reveal key id)
            // under the reserved stanza id before publishing: a crash or
            // a lost ack after the publish must still leave the row the
            // reveal opens and the cancel names. If it cannot be made
            // durable, do not publish an unrecoverable schedule.
            let now = oxidezap_core::time::now_utc();
            let scheduled_at_ms = i64::try_from(send_at)
                .ok()
                .and_then(|secs| secs.checked_mul(1000))
                .ok_or_else(|| {
                    ScheduleFailure::Refused("scheduled time is out of range".to_string())
                })?;
            live.chat_store
                .record_scheduled_outgoing(&chat, &msg_id, &envelope, body, scheduled_at_ms, now)
                .map_err(|e| {
                    ScheduleFailure::Refused(format!(
                        "scheduled envelope could not be persisted: {e}"
                    ))
                })?;
            live.chat_store.flush().await.map_err(|e| {
                ScheduleFailure::Refused(format!("scheduled envelope could not be persisted: {e}"))
            })?;
            let res = match prepared.publish().await {
                Ok(res) => res,
                Err(err) => {
                    // A pre-write refusal never reached WhatsApp, so the
                    // pending row retires; a transport error may still
                    // have delivered, so its row stays for the reveal.
                    use whatsapp_rust::features::ScheduledError;
                    let may_have_delivered = matches!(err, ScheduledError::Send(_));
                    if !may_have_delivered {
                        let _ = live.chat_store.record_unschedule(
                            &chat,
                            &msg_id,
                            oxidezap_core::time::now_utc(),
                        );
                        let _ = live.chat_store.flush().await;
                    }
                    if may_have_delivered {
                        // The retained row is possibly live: publish it
                        // so the open conversation can show and cancel
                        // it, exactly as an accepted schedule would.
                        live.emit_outgoing_live_message(&chat, &msg_id).await;
                        return Err(ScheduleFailure::Unknown(format!(
                            "{err}; it may still take effect"
                        )));
                    }
                    return Err(ScheduleFailure::Refused(err.to_string()));
                }
            };
            let ack = format!("{:?}", res.acknowledgement);
            if matches!(
                res.acknowledgement,
                whatsapp_rust::features::ScheduledAcknowledgement::Rejected { .. }
            ) {
                // Conclusive rejection: retire the envelope instead of
                // leaving a pending/failed schedule that will never
                // reveal. The daemon still reports the ack as a refusal.
                if let Err(err) = live.chat_store.record_unschedule(
                    &chat,
                    &msg_id,
                    oxidezap_core::time::now_utc(),
                ) {
                    log::warn!("rejected schedule could not be retired locally: {err}");
                }
                let _ = live.chat_store.flush().await;
            } else {
                live.emit_outgoing_live_message(&chat, &msg_id).await;
            }
            Ok((msg_id, reveal_key_id, send_at, ack))
        })
    }

    /// Cancel a previously scheduled message before its reveal.
    pub fn unschedule_message(
        &self,
        chat_jid: String,
        message_id: String,
        reveal_key_id: String,
    ) -> Task<Result<(String, String), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let id = whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?;
            let target =
                whatsapp_rust::MessageRef::new(&chat, id, None, true).map_err(|e| e.to_string())?;
            let res = live
                .client
                .scheduled()
                .unschedule(&target, &reveal_key_id)
                .await
                .map_err(|e| e.to_string())?;
            // Only an accepted cancel retires the local envelope: a
            // rejected or indeterminate one may still reveal, and the
            // daemon reports that ack instead of a success.
            if matches!(
                res.acknowledgement,
                whatsapp_rust::features::ScheduledAcknowledgement::Accepted
            ) {
                if let Err(err) = live.chat_store.record_unschedule(
                    &chat,
                    &message_id,
                    oxidezap_core::time::now_utc(),
                ) {
                    log::warn!("accepted unschedule could not be recorded locally: {err}");
                }
                let _ = live.chat_store.flush().await;
            }
            Ok((
                res.send.message_id.to_string(),
                format!("{:?}", res.acknowledgement),
            ))
        })
    }

    /// Publish a text status broadcast.
    pub fn send_status(
        &self,
        text: String,
        recipients: Vec<String>,
        background_argb: Option<u32>,
        font: Option<i32>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let text = text.trim();
            if text.is_empty() {
                return Err("status text must not be empty".to_string());
            }
            let explicit = recipients
                .iter()
                .map(|jid| jid.parse::<Jid>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "invalid status recipient".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let (recipients, privacy) =
                status_audience(&live.client, &live.chat_store, explicit).await?;
            let jid = Jid::status_broadcast();
            let mut message = wa::Message::default();
            let mut body = wa::message::ExtendedTextMessage::default();
            body.text = Some(text.to_owned());
            body.background_argb = Some(background_argb.unwrap_or(0xFF1E_6E4F));
            let font_type = match font {
                Some(1) => wa::message::extended_text_message::FontType::SystemText,
                Some(2) => wa::message::extended_text_message::FontType::FbScript,
                Some(3) => wa::message::extended_text_message::FontType::MorningbreezeRegular,
                Some(4) => wa::message::extended_text_message::FontType::CalistogaRegular,
                Some(5) => wa::message::extended_text_message::FontType::Exo2Extrabold,
                _ => wa::message::extended_text_message::FontType::System,
            };
            body.font = Some(font_type);
            message.extended_text_message = whatsapp_rust::protobuf::MessageField::some(body);
            let result = live
                .client
                .status()
                .send_raw(
                    message.clone(),
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;

            // The post is already on WhatsApp. A local write failure must
            // never prompt the user to send it a second time.
            let now = oxidezap_core::time::now_utc();
            if let Err(error) =
                live.chat_store
                    .record_outgoing(&jid, result.message_id.as_str(), &message, now)
            {
                log::warn!("published status could not be cached: {error}");
            }
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Publish a text Group Status update (`GroupStatusMessageV2` with
    /// `ContextInfo.is_group_status = true`) to a WhatsApp group.
    pub fn send_group_status(
        &self,
        group_jid: String,
        text: String,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let group: Jid = group_jid
                .parse()
                .map_err(|_| "invalid group JID".to_string())?;
            if !group.is_group() {
                return Err("group status requires a @g.us group JID".to_string());
            }
            let text = text.trim();
            if text.is_empty() {
                return Err("status text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(text.to_owned());
            ext.background_argb = Some(0xFF1F_7A5C);
            ext.text_argb = Some(0xFFFF_FFFF);
            ext.font = Some(wa::message::extended_text_message::FontType::System);
            let mut ctx = wa::ContextInfo::default();
            ctx.is_group_status = Some(true);
            ext.context_info = whatsapp_rust::protobuf::MessageField::some(ctx);

            let mut inner = wa::Message::default();
            inner.extended_text_message = whatsapp_rust::protobuf::MessageField::some(ext);

            let mut wrapper = wa::message::FutureProofMessage::default();
            wrapper.message = whatsapp_rust::protobuf::MessageField::some(inner);

            let mut message = wa::Message::default();
            message.group_status_message_v2 = whatsapp_rust::protobuf::MessageField::some(wrapper);

            let result = live
                .client
                .send_message(group.clone(), message.clone())
                .await
                .map_err(|e| e.to_string())?;
            let now = oxidezap_core::time::now_utc();
            live.remember_sent(&group, result.message_id.as_str(), &message)
                .await;
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Publish a Channel Status (`<status to="...@newsletter">` with
    /// `StatusAttribution::NEWSLETTER_STATUS`) to an owned WhatsApp Channel.
    pub fn send_channel_status(
        &self,
        channel_jid: String,
        text: String,
    ) -> Task<Result<(String, i64), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "invalid channel JID".to_string())?;
            if !channel.is_newsletter() {
                return Err("channel status requires a @newsletter JID".to_string());
            }
            let text = text.trim();
            if text.is_empty() {
                return Err("status text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut ext = wa::message::ExtendedTextMessage::default();
            ext.text = Some(text.to_owned());
            ext.background_argb = Some(0xFF1F_7A5C);
            ext.text_argb = Some(0xFFFF_FFFF);
            ext.font = Some(wa::message::extended_text_message::FontType::System);
            let mut message = wa::Message::default();
            message.extended_text_message = whatsapp_rust::protobuf::MessageField::some(ext);
            publish_channel_status(&live, channel, message, None).await
        })
    }

    /// Per-user receipts (delivered/read/played) and reactions for a message or status.
    pub fn message_receipts(
        &self,
        chat_jid: String,
        message_id: String,
    ) -> Task<Result<MessageReceiptsView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "invalid chat JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            if chat.is_newsletter() {
                return channel_reaction_breakdown(&live, &chat, &message_id).await;
            }
            let receipts = live
                .chat_store
                .receipts(&chat, &message_id)
                .await
                .map_err(|e| e.to_string())?;
            let mut receipt_views = Vec::with_capacity(receipts.len());
            for r in receipts {
                let status = format!("{:?}", r.status).to_lowercase();
                let name = live
                    .chat_store
                    .contact(&r.user_jid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|c| {
                        c.full_name
                            .or(c.first_name)
                            .or(c.push_name)
                            .or(c.business_name)
                    });
                receipt_views.push(MessageReceiptView {
                    user_jid: r.user_jid.to_string(),
                    name,
                    status,
                    timestamp_ms: r.timestamp.timestamp_millis(),
                });
            }
            let reactions_list = live
                .chat_store
                .reactions(&chat, &message_id)
                .await
                .map_err(|e| e.to_string())?;
            let mut reactions = Vec::with_capacity(reactions_list.len());
            for r in reactions_list {
                let contact = live.chat_store.contact(&r.sender_jid).await.ok().flatten();
                let is_contact = contact.as_ref().is_some_and(|c| {
                    c.full_name.is_some() || c.first_name.is_some() || c.business_name.is_some()
                });
                let sender_name = contact.and_then(|c| {
                    c.full_name
                        .or(c.first_name)
                        .or(c.push_name)
                        .or(c.business_name)
                });
                reactions.push(ReactionView {
                    target_author: r.target_author,
                    sender_jid: r.sender_jid.to_string(),
                    sender_name,
                    is_contact,
                    emoji: r.emoji,
                    timestamp_ms: Some(r.timestamp.timestamp_millis()),
                });
            }
            Ok(MessageReceiptsView {
                receipts: receipt_views,
                reactions,
            })
        })
    }

    /// List active 24h status updates (personal, group, and channel statuses),
    /// including reshare flags, embedded music metadata, mentions, reactions, and viewer counts.
    pub fn list_statuses(
        &self,
        origin_jid: Option<String>,
        reshared_only: bool,
    ) -> Task<Result<Vec<StatusItemView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let since_ms = whatsapp_rust::wacore::time::now_millis().saturating_sub(86_400_000);
            let rows = live
                .chat_store
                .active_statuses(since_ms, origin_jid)
                .await
                .map_err(|e| e.to_string())?;
            let mut items = Vec::with_capacity(rows.len());
            for (origin, stored) in rows {
                let (is_reshared, music, mentioned_jids) = stored
                    .message
                    .as_deref()
                    .map(extract_status_metadata)
                    .unwrap_or((false, None, Vec::new()));
                if reshared_only && !is_reshared {
                    continue;
                }
                let sender_name = if stored.from_me {
                    Some("You".to_string())
                } else {
                    live.chat_store
                        .contact(&stored.sender_jid)
                        .await
                        .ok()
                        .flatten()
                        .and_then(|c| {
                            c.full_name
                                .or(c.first_name)
                                .or(c.push_name)
                                .or(c.business_name)
                        })
                };
                let origin_parsed = origin.parse::<Jid>().ok();
                let reaction_count = match &origin_parsed {
                    Some(j) => live
                        .chat_store
                        .reactions(j, &stored.id)
                        .await
                        .map(|v| v.len() as u32)
                        .unwrap_or(0),
                    None => 0,
                };
                let viewer_count = match &origin_parsed {
                    Some(j) => live
                        .chat_store
                        .receipts(j, &stored.id)
                        .await
                        .map(status_viewers)
                        .unwrap_or(0),
                    None => 0,
                };
                items.push(StatusItemView {
                    id: stored.id,
                    origin_jid: origin,
                    sender_jid: stored.sender_jid.to_string(),
                    sender_name,
                    from_me: stored.from_me,
                    timestamp_ms: stored.timestamp.timestamp_millis(),
                    kind: stored.kind.as_str().to_string(),
                    text: stored.text,
                    is_reshared,
                    music,
                    mentioned_jids,
                    reaction_count,
                    viewer_count,
                    viewed: stored.from_me
                        || matches!(
                            stored.status,
                            oxidezap_chat_store::MessageStatus::Read
                                | oxidezap_chat_store::MessageStatus::Played
                        ),
                });
            }
            Ok(items)
        })
    }

    /// Publish a text status broadcast that mentions one or more groups (`@g.us`)
    /// or contacts, sending the corresponding `GroupStatusMentionMessage` /
    /// `StatusMentionMessage` notifications.
    pub fn send_status_with_mentions(
        &self,
        text: String,
        mentions: Vec<String>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let text = text.trim();
            if text.is_empty() {
                return Err("status text must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let (mut recipients, privacy) =
                status_audience(&live.client, &live.chat_store, Vec::new()).await?;

            let mut parsed_mentions = Vec::new();
            for raw in &mentions {
                let jid: Jid = raw
                    .parse()
                    .map_err(|_| format!("invalid mention JID: {raw}"))?;
                if jid.is_group()
                    && let Ok(meta) = live.client.groups().fetch_metadata(&jid).await
                {
                    for p in meta.participants {
                        let pj = p.jid.to_non_ad();
                        if !recipients.contains(&pj) {
                            recipients.push(pj);
                        }
                    }
                } else if (jid.is_pn() || jid.is_lid()) && !recipients.contains(&jid) {
                    recipients.push(jid.clone());
                }
                parsed_mentions.push(jid);
            }

            let mut ctx = wa::ContextInfo::default();
            ctx.mentioned_jid = mentions.clone();
            let mut body = wa::message::ExtendedTextMessage::default();
            body.text = Some(text.to_owned());
            body.background_argb = Some(0xFF1E_6E4F);
            body.text_argb = Some(0xFFFF_FFFF);
            body.font = Some(wa::message::extended_text_message::FontType::System);
            body.context_info = whatsapp_rust::protobuf::MessageField::some(ctx);
            let mut message = wa::Message::default();
            message.extended_text_message = whatsapp_rust::protobuf::MessageField::some(body);

            let result = live
                .client
                .status()
                .send_raw(
                    message.clone(),
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;

            let status_id = result.message_id.to_string();
            let now = oxidezap_core::time::now_utc();
            let jid = Jid::status_broadcast();
            if let Err(error) = live
                .chat_store
                .record_outgoing(&jid, &status_id, &message, now)
            {
                log::warn!("published status could not be cached: {error}");
            }

            // Notify each mentioned group / contact via GroupStatusMentionMessage / StatusMentionMessage.
            let own_participant = live
                .client
                .lid()
                .or_else(|| live.client.pn())
                .map(|j| j.to_non_ad_string());
            for target in parsed_mentions {
                let mut key = wa::MessageKey::default();
                key.remote_jid = Some("status@broadcast".to_string());
                key.from_me = Some(true);
                key.id = Some(status_id.clone());
                key.participant = own_participant.clone();

                let mut proto_msg = wa::message::ProtocolMessage::default();
                proto_msg.key = whatsapp_rust::protobuf::MessageField::some(key);
                proto_msg.r#type = Some(wa::message::protocol_message::Type::StatusMentionMessage);

                let mut inner = wa::Message::default();
                inner.protocol_message = whatsapp_rust::protobuf::MessageField::some(proto_msg);

                let mut wrapper = wa::message::FutureProofMessage::default();
                wrapper.message = whatsapp_rust::protobuf::MessageField::some(inner);

                let mut mention_msg = wa::Message::default();
                if target.is_group() {
                    mention_msg.group_status_mention_message =
                        whatsapp_rust::protobuf::MessageField::some(wrapper);
                } else {
                    mention_msg.status_mention_message =
                        whatsapp_rust::protobuf::MessageField::some(wrapper);
                }
                if let Err(e) = live.client.send_message(target.clone(), mention_msg).await {
                    log::warn!("failed to send status mention notification to {target}: {e}");
                }
            }

            Ok((status_id, now.timestamp_millis()))
        })
    }

    /// Publish a photo or video status from a local file path to personal
    /// `status@broadcast`, a group (`@g.us`), or an owned channel (`@newsletter`).
    pub fn send_media_status_from_path(
        &self,
        file_path: String,
        caption: Option<String>,
        target_jid: Option<String>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        // Where the status goes, decided once before anything is read or
        // uploaded: an unrecognized target is an error, never a silent
        // post to the personal status.
        enum StatusTarget {
            Personal,
            Group(Jid),
            Channel(Jid),
        }
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target = match target_jid.as_deref().map(str::trim).filter(|t| !t.is_empty()) {
                None => StatusTarget::Personal,
                Some(raw) => {
                    let jid: Jid = raw.parse().map_err(|_| "invalid status target".to_string())?;
                    if jid.is_group() {
                        StatusTarget::Group(jid)
                    } else if jid.is_newsletter() {
                        StatusTarget::Channel(jid)
                    } else {
                        return Err("status target must be a group or channel".to_string());
                    }
                }
            };
            let path = std::path::PathBuf::from(&file_path);
            let ext = path
                .extension()
                .and_then(|e| e.to_str())
                .unwrap_or("")
                .to_ascii_lowercase();
            let audio_mime = match ext.as_str() {
                "ogg" | "opus" => Some("audio/ogg; codecs=opus"),
                "m4a" => Some("audio/mp4"),
                "mp3" => Some("audio/mpeg"),
                _ => None,
            };
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let data = crate::exec::unblock(move || std::fs::read(&path))
                .await
                .map_err(|e| format!("failed to read status media: {e}"))?
                .map_err(|e| format!("failed to read status media: {e}"))?;
            if data.is_empty() {
                return Err("status media file is empty".to_string());
            }

            // One message built the same way for every kind; only the
            // destination below differs, so audio cannot fall out of the
            // group/channel routing the way a separate branch did.
            let (message, mediatype) = if let Some(mime) = audio_mime {
                let message=StatusAudio::voice(mime.into(),0).upload(&live.client,data,None).await?;
                (message, "audio")
            } else {
                let (kind, mime_type) = match ext.as_str() {
                    "jpg" | "jpeg" => (
                        oxidezap_core::OutgoingMedia::Image,
                        "image/jpeg".to_string(),
                    ),
                    "png" => (oxidezap_core::OutgoingMedia::Image, "image/png".to_string()),
                    "webp" => (
                        oxidezap_core::OutgoingMedia::Image,
                        "image/webp".to_string(),
                    ),
                    "mp4" | "m4v" | "mov" => {
                        (oxidezap_core::OutgoingMedia::Video, "video/mp4".to_string())
                    }
                    other => {
                        return Err(format!(
                            "unsupported status media extension .{other}; use jpg, png, webp, mp4, ogg, opus, m4a, or mp3"
                        ));
                    }
                };
                let file_name = std::path::Path::new(&file_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("status")
                    .to_string();
                let file = super::OutgoingFile {
view_once:false,                    data,
                    kind,
                    mime_type,
                    file_name,
                    caption,
                };
                let (shape, mut file) =
                    match crate::exec::unblock(move || super::outgoing::prepare_for_send(file))
                        .await
                    {
                        Ok(Ok(prepared)) => prepared,
                        Ok(Err(reason)) => return Err(reason),
                        Err(e) => return Err(format!("could not prepare media: {e}")),
                    };
                let raw_bytes = std::mem::take(&mut file.data);
                let (media_type, options) = file.upload_options();
                let uploaded = live
                    .client
                    .upload(raw_bytes, media_type, options)
                    .await
                    .map(super::outgoing::Uploaded::from)
                    .map_err(|e| e.to_string())?;
                let mediatype = if matches!(kind, oxidezap_core::OutgoingMedia::Video) {
                    "video"
                } else {
                    "image"
                };
                (
                    super::outgoing::message(&file, shape, uploaded, None),
                    mediatype,
                )
            };
            let now = oxidezap_core::time::now_utc();

            match target {
                StatusTarget::Group(group) => {
                    let mut message = message;
                    if message.image_message.is_set() {
                        message
                            .image_message
                            .get_or_insert_default()
                            .context_info
                            .get_or_insert_default()
                            .is_group_status = Some(true);
                    } else if message.video_message.is_set() {
                        message
                            .video_message
                            .get_or_insert_default()
                            .context_info
                            .get_or_insert_default()
                            .is_group_status = Some(true);
                    } else if message.audio_message.is_set() {
                        message
                            .audio_message
                            .get_or_insert_default()
                            .context_info
                            .get_or_insert_default()
                            .is_group_status = Some(true);
                    }
                    let mut wrapper = wa::message::FutureProofMessage::default();
                    wrapper.message = whatsapp_rust::protobuf::MessageField::some(message);
                    let mut wrapped = wa::Message::default();
                    wrapped.group_status_message_v2 =
                        whatsapp_rust::protobuf::MessageField::some(wrapper);
                    let result = live
                        .client
                        .send_message(group.clone(), wrapped.clone())
                        .await
                        .map_err(|e| e.to_string())?;
                    live.remember_sent(&group, result.message_id.as_str(), &wrapped).await;
                    Ok((result.message_id.to_string(), now.timestamp_millis()))
                }
                StatusTarget::Channel(channel) => publish_channel_status(&live,channel,message,Some(mediatype)).await,
                StatusTarget::Personal => {
                    let (recipients, privacy) =
                        status_audience(&live.client, &live.chat_store, Vec::new()).await?;
                    let result = live
                        .client
                        .status()
                        .send_raw(
                            message.clone(),
                            &recipients,
                            StatusSendOptions::default().with_privacy(privacy),
                        )
                        .await
                        .map_err(|e| e.to_string())?;
                    let jid = Jid::status_broadcast();
                    let _ = live.chat_store.record_outgoing(
                        &jid,
                        result.message_id.as_str(),
                        &message,
                        now,
                    );
                    let _ = live.chat_store.flush().await;
                    Ok((result.message_id.to_string(), now.timestamp_millis()))
                }
            }
        })
    }

    /// Reshare an existing status (channel status, group status, or personal status)
    /// onto your own WhatsApp Status (`status@broadcast`) with `RESHARED_FROM_POST`.
    pub fn reshare_status(
        &self,
        origin_jid: String,
        status_id: String,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let since_ms = whatsapp_rust::wacore::time::now_millis().saturating_sub(86_400_000 * 7);
            let rows = live
                .chat_store
                .active_statuses(since_ms, Some(origin_jid.clone()))
                .await
                .map_err(|e| e.to_string())?;
            let (_, stored) = rows
                .into_iter()
                .find(|(_, s)| s.id == status_id && !s.is_view_once())
                .ok_or_else(|| format!("status {status_id} not found in {origin_jid}"))?;

            let (recipients, privacy) =
                status_audience(&live.client, &live.chat_store, Vec::new()).await?;
            let now = oxidezap_core::time::now_utc();
            let status_jid = Jid::status_broadcast();

            let mut reshare_ctx = wa::ContextInfo::default();
            reshare_ctx.status_attribution_type =
                Some(wa::context_info::StatusAttributionType::ResharedFromPost);
            if origin_jid.ends_with("@newsletter") {
                let mut nl = wa::context_info::ForwardedNewsletterMessageInfo::default();
                nl.newsletter_jid = Some(origin_jid.clone());
                reshare_ctx.forwarded_newsletter_message_info =
                    whatsapp_rust::protobuf::MessageField::some(nl);
            }

            let base = stored
                .message
                .as_deref()
                .map(oxidezap_chat_store::normalized_message);
            let media = base.and_then(|message| super::media::media_of(message, None));
            let message = if let Some((kind, downloadable)) =
                media.and_then(|m| m.downloadable.map(|download| (m.media_type, download)))
            {
                let bytes = live
                    .client
                    .download(
                        &downloadable,
                        whatsapp_rust::download::DownloadLimits::default(),
                    )
                    .await
                    .map_err(|e| format!("failed to download status media for reshare: {e}"))?;
                if let Some(audio) = base.and_then(StatusAudio::from_message) {
                    audio.upload(&live.client, bytes, Some(reshare_ctx)).await?
                } else {
                    let outgoing_kind = match kind {
                        oxidezap_core::MediaType::Video => oxidezap_core::OutgoingMedia::Video,
                        oxidezap_core::MediaType::Image => oxidezap_core::OutgoingMedia::Image,
                        _ => return Err("unsupported status media".into()),
                    };
                    let mime_type = downloadable.mime_type;
                    let file = super::OutgoingFile {
                        view_once: false,
                        data: bytes,
                        kind: outgoing_kind,
                        mime_type: if mime_type.is_empty() {
                            "image/jpeg".to_string()
                        } else {
                            mime_type
                        },
                        file_name: "reshare".to_string(),
                        caption: stored.text.clone(),
                    };
                    let (shape, mut file) =
                        match crate::exec::unblock(move || super::outgoing::prepare_for_send(file))
                            .await
                        {
                            Ok(Ok(p)) => p,
                            Ok(Err(r)) => return Err(r),
                            Err(e) => return Err(format!("could not prepare reshare media: {e}")),
                        };
                    let raw = std::mem::take(&mut file.data);
                    let (media_type, options) = file.upload_options();
                    let uploaded = live
                        .client
                        .upload(raw, media_type, options)
                        .await
                        .map(super::outgoing::Uploaded::from)
                        .map_err(|e| e.to_string())?;
                    let mut msg = super::outgoing::message(&file, shape, uploaded, None);
                    if msg.image_message.is_set() {
                        msg.image_message.get_or_insert_default().context_info =
                            whatsapp_rust::protobuf::MessageField::some(reshare_ctx);
                    } else if msg.video_message.is_set() {
                        msg.video_message.get_or_insert_default().context_info =
                            whatsapp_rust::protobuf::MessageField::some(reshare_ctx);
                    }
                    msg
                }
            } else {
                let text = stored
                    .text
                    .filter(|t| !t.trim().is_empty())
                    .ok_or_else(|| "status has neither text nor downloadable media".to_string())?;
                let mut body = wa::message::ExtendedTextMessage::default();
                body.text = Some(text);
                body.background_argb = Some(0xFF1F_7A5C);
                body.text_argb = Some(0xFFFF_FFFF);
                body.font = Some(wa::message::extended_text_message::FontType::System);
                body.context_info = whatsapp_rust::protobuf::MessageField::some(reshare_ctx);
                let mut msg = wa::Message::default();
                msg.extended_text_message = whatsapp_rust::protobuf::MessageField::some(body);
                msg
            };

            let result = live
                .client
                .status()
                .send_raw(
                    message.clone(),
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;
            let _ = live.chat_store.record_outgoing(
                &status_jid,
                result.message_id.as_str(),
                &message,
                now,
            );
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Publish a photo or video status broadcast.
    ///
    /// The same prepare, upload and message-building the chat sends use, so a
    /// status carries the thumbnail and dimensions a chat message would; only
    /// the destination differs. Documents, audio and stickers are not a status.
    ///
    /// `take` fetches the staged bytes; it runs off the caller's thread, so a
    /// large video never blocks the loop that dispatched the post.
    pub fn send_status_media(
        &self,
        take: impl FnOnce() -> Option<Vec<u8>> + Send + 'static,
        kind: oxidezap_core::OutgoingMedia,
        mime_type: String,
        file_name: String,
        caption: Option<String>,
        recipients: Vec<String>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            if !matches!(
                kind,
                oxidezap_core::OutgoingMedia::Image | oxidezap_core::OutgoingMedia::Video
            ) {
                return Err("a status can be text, a photo or a video".to_string());
            }
            let explicit = recipients
                .iter()
                .map(|jid| jid.parse::<Jid>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "invalid status recipient".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // Reject an unusable account audience before the upload. Resolve it
            // again afterwards because privacy and LID mappings can change meanwhile.
            if explicit.is_empty() {
                status_audience(&live.client, &live.chat_store, Vec::new()).await?;
            }
            let data = match crate::exec::unblock(take).await {
                Ok(Some(data)) if !data.is_empty() => data,
                Ok(_) => return Err("nothing staged for that status; stage it first".to_string()),
                Err(e) => return Err(format!("the staged file could not be read: {e}")),
            };
            let file = super::OutgoingFile {
                view_once: false,
                data,
                kind,
                mime_type,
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
            let (media_type, options) = file.upload_options();
            let uploaded = match live.client.upload(data, media_type, options).await {
                Ok(response) => super::outgoing::Uploaded::from(response),
                Err(e) => return Err(e.to_string()),
            };
            let (recipients, privacy) =
                status_audience(&live.client, &live.chat_store, explicit).await?;
            let message = super::outgoing::message(&file, shape, uploaded, None);
            let result = live
                .client
                .status()
                .send_raw(
                    message.clone(),
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;
            // Already on WhatsApp: a failed local write must not invite a
            // second post.
            let jid = Jid::status_broadcast();
            let now = oxidezap_core::time::now_utc();
            if let Err(error) =
                live.chat_store
                    .record_outgoing(&jid, result.message_id.as_str(), &message, now)
            {
                log::warn!("published status could not be cached: {error}");
            }
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Publish an audio (Opus/voice note) status broadcast.
    pub fn send_status_audio(
        &self,
        data: Vec<u8>,
        mime_type: String,
        duration_secs: u32,
        recipients: Vec<String>,
    ) -> Task<Result<(String, i64), String>> {
        use whatsapp_rust::features::StatusSendOptions;

        let session = self.session.clone();
        self.exec.spawn(async move {
            if data.is_empty() {
                return Err("audio status file is empty".to_string());
            }
            let explicit = recipients
                .iter()
                .map(|jid| jid.parse::<Jid>())
                .collect::<Result<Vec<_>, _>>()
                .map_err(|_| "invalid status recipient".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            if explicit.is_empty() {
                status_audience(&live.client, &live.chat_store, Vec::new()).await?;
            }
            let message = StatusAudio::voice(mime_type, duration_secs)
                .upload(&live.client, data, None)
                .await?;
            let (recipients, privacy) =
                status_audience(&live.client, &live.chat_store, explicit).await?;
            let result = live
                .client
                .status()
                .send_raw(
                    message.clone(),
                    &recipients,
                    StatusSendOptions::default().with_privacy(privacy),
                )
                .await
                .map_err(|e| e.to_string())?;
            let jid = Jid::status_broadcast();
            let now = oxidezap_core::time::now_utc();
            if let Err(error) =
                live.chat_store
                    .record_outgoing(&jid, result.message_id.as_str(), &message, now)
            {
                log::warn!("published audio status could not be cached: {error}");
            }
            let _ = live.chat_store.flush().await;
            Ok((result.message_id.to_string(), now.timestamp_millis()))
        })
    }

    /// Set the "recado" (about) text.
    pub fn set_profile_about(&self, about: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .profile()
                .set_status_text(&about)
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Set the push display name.
    pub fn set_profile_name(&self, name: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            if name.is_empty() {
                return Err("profile name must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .profile()
                .set_push_name(&name)
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }

    /// Set the profile picture from a daemon-local image file.
    pub fn set_profile_picture_from_path(&self, file_path: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let path = std::path::PathBuf::from(&file_path);
            let data = crate::exec::unblock(move || std::fs::read(&path))
                .await
                .map_err(|e| format!("the update could not start: {e}"))?
                .map_err(|e| format!("could not read {file_path}: {e}"))?;
            if data.is_empty() {
                return Err(format!("{file_path} is empty"));
            }
            let data = crate::media::jpeg_picture_bytes(data)?;
            live.client
                .profile()
                .set_profile_picture(data.into())
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }

    /// Remove the profile picture.
    pub fn remove_profile_picture(&self) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .profile()
                .remove_profile_picture()
                .await
                .map(|_| ())
                .map_err(|e| e.to_string())
        })
    }

    /// Check live whether a phone number is registered on WhatsApp.
    pub fn check_contact(&self, phone: String) -> Task<Result<ContactCheckView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let digits = contact_check_digits(&phone)?;
            let jid = Jid::pn(&digits);
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let answers = live
                .client
                .contacts()
                .is_on_whatsapp(std::slice::from_ref(&jid))
                .await
                .map_err(|e| e.to_string())?;
            let first = answers.into_iter().next();
            Ok(ContactCheckView {
                phone: digits,
                is_registered: first.as_ref().is_some_and(|r| r.is_registered),
                jid: first.map(|r| r.jid.to_string()),
            })
        })
    }

    /// Set (or clear, with `None`) a contact's device-local alias,
    /// returning the updated row.
    pub fn set_contact_alias(
        &self,
        jid: String,
        alias: Option<String>,
    ) -> Task<Result<Option<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target: Jid = jid.parse().map_err(|_| "not a user address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .set_contact_alias(&target, alias)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            live.chat_store
                .contact(&target)
                .await
                .map(|entry| entry.map(contact_view_of))
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Add a device-local tag to a contact, returning the updated row.
    pub fn tag_contact(
        &self,
        jid: String,
        tag: String,
    ) -> Task<Result<Option<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target: Jid = jid.parse().map_err(|_| "not a user address".to_string())?;
            if tag.is_empty() {
                return Err("tag must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .tag_contact(&target, tag)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            live.chat_store
                .contact(&target)
                .await
                .map(|entry| entry.map(contact_view_of))
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Remove a device-local tag from a contact, returning the updated row.
    pub fn untag_contact(
        &self,
        jid: String,
        tag: String,
    ) -> Task<Result<Option<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target: Jid = jid.parse().map_err(|_| "not a user address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .untag_contact(&target, &tag)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            live.chat_store
                .contact(&target)
                .await
                .map(|entry| entry.map(contact_view_of))
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Contacts matching a query, labels included.
    pub fn list_contact_views(
        &self,
        query: Option<String>,
        limit: i64,
    ) -> Task<Result<Vec<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let lookup = query.as_deref().map(|q| q.trim().to_lowercase());
            let entries = live
                .chat_store
                .contacts(query, limit.clamp(1, 200))
                .await
                .map_err(|e| format!("loading contacts failed: {e}"))?;
            let mut contacts = Vec::with_capacity(entries.len());
            for entry in entries {
                // A broad directory search can return hundreds of partial matches.
                // Only an exact name can be used as the destination of a send.
                let canonical = if !entry.jid.is_lid()
                    && let Some(name) = &lookup
                    && [
                        entry.alias.as_deref(),
                        entry.full_name.as_deref(),
                        entry.first_name.as_deref(),
                        entry.push_name.as_deref(),
                        entry.business_name.as_deref(),
                    ]
                    .into_iter()
                    .flatten()
                    .any(|label| label.trim().to_lowercase() == *name)
                {
                    live.names.chat_key(&live.client, &entry.jid).await
                } else {
                    None
                };
                let mut contact = contact_view_of(entry);
                contact.canonical_jid = canonical.filter(|jid| jid != &contact.jid);
                contacts.push(contact);
            }
            Ok(contacts)
        })
    }

    /// Refresh contacts from the network, then read back the refreshed rows:
    /// the one asked about, or the first page of the book.
    pub fn refresh_contacts_and_read(
        &self,
        jid: Option<String>,
    ) -> Task<Result<Vec<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            Self::refresh_into(&session, jid.clone()).await?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            match jid {
                Some(j) => {
                    let target: Jid = j.parse().map_err(|_| "not a user address".to_string())?;
                    let entry = live
                        .chat_store
                        .contact(&target)
                        .await
                        .map_err(|e| format!("database query failed: {e}"))?;
                    Ok(entry.into_iter().map(contact_view_of).collect())
                }
                None => {
                    let entries = live
                        .chat_store
                        .contacts(None, 200)
                        .await
                        .map_err(|e| format!("loading contacts failed: {e}"))?;
                    Ok(entries.into_iter().map(contact_view_of).collect())
                }
            }
        })
    }

    /// The network half of a contact refresh, shared by the counter and the
    /// read-back.
    async fn refresh_into(
        session: &super::SessionSlot,
        jid: Option<String>,
    ) -> Result<usize, String> {
        let targets: Vec<Jid> = match jid {
            Some(j) => vec![j.parse().map_err(|_| "not a user address".to_string())?],
            None => {
                let Some(live) = session.lock().await.clone() else {
                    return Err("no session yet".to_string());
                };
                live.chat_store
                    .contacts(None, 10_000)
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?
                    .into_iter()
                    .map(|c| c.jid)
                    .collect()
            }
        };
        let Some(live) = session.lock().await.clone() else {
            return Err("no session yet".to_string());
        };
        let mut refreshed = 0;
        for chunk in targets.chunks(50) {
            let info = live
                .client
                .contacts()
                .get_user_info(chunk)
                .await
                .map_err(|e| e.to_string())?;
            refreshed += info.len();
        }
        Ok(refreshed)
    }

    /// One contact row by JID.
    pub fn get_contact(&self, jid: String) -> Task<Result<Option<ContactView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let target: Jid = jid.parse().map_err(|_| "not a user address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .contact(&target)
                .await
                .map(|entry| entry.map(contact_view_of))
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Refresh what the network knows about contacts: user info for every
    /// stored contact, in bounded batches, or just one when asked.
    ///
    /// Returns how many contacts answered. The library persists the LID
    /// mappings behind it, so the address book converges as a side effect.
    pub fn refresh_contacts(&self, jid: Option<String>) -> Task<Result<usize, String>> {
        let session = self.session.clone();
        self.exec
            .spawn(async move { Self::refresh_into(&session, jid).await })
    }

    /// Subscribed (followed and owned/admin) channels.
    pub fn list_channels(&self) -> Task<Result<Vec<ChannelView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            super::channels::sync_subscribed_channels(&live.client, &live.chat_store).await
        })
    }

    /// One channel by JID.
    pub fn get_channel(&self, channel_jid: String) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mute_snapshot = live
                .chat_store
                .channel_mute_snapshot()
                .await
                .map_err(|e| e.to_string())?;
            let follow_snapshot = live
                .chat_store
                .channel_follow_snapshot()
                .await
                .map_err(|e| e.to_string())?;
            let meta = live
                .client
                .newsletter()
                .get_metadata(&channel)
                .await
                .map_err(|e| e.to_string())?;
            if let Some(muted) = meta.muted {
                live.chat_store
                    .apply_channel_mute_metadata(vec![(meta.jid.to_string(), muted)], mute_snapshot)
                    .map_err(|e| e.to_string())?;
            }
            let following = meta.role.is_some();
            let mut view = super::channels::channel_view_of(meta, following);
            view.reaction_codes = fetch_channel_reaction_codes(&live.client, &channel).await;
            if following {
                live.chat_store
                    .apply_channel_metadata(
                        vec![super::channels::store_tuple(&view)],
                        follow_snapshot,
                    )
                    .map_err(|e| e.to_string())?;
            }
            live.chat_store.flush().await.map_err(|e| e.to_string())?;
            Ok(view)
        })
    }

    /// Discover recommended/directory channels via MEX GraphQL queries.
    pub fn discover_channels(
        &self,
        query: Option<String>,
        view: Option<String>,
        country_code: Option<String>,
        limit: Option<u32>,
    ) -> Task<Result<Vec<ChannelView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            super::channels::discover_channels(&live.client, query, view, country_code, limit).await
        })
    }

    /// Resolve a channel by invite code or full `whatsapp.com/channel/...` URL.
    pub fn get_channel_by_invite(&self, invite_code: String) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let code = super::channels::extract_invite_code(&invite_code);
            let meta = live
                .client
                .newsletter()
                .get_metadata_by_invite(&code)
                .await
                .map_err(|e| e.to_string())?;
            let following = meta.role.is_some();
            Ok(super::channels::channel_view_of(meta, following))
        })
    }

    /// Follow a channel.
    pub fn join_channel(&self, channel_jid: String) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mute_snapshot = live
                .chat_store
                .channel_mute_snapshot()
                .await
                .map_err(|e| e.to_string())?;
            let mut meta = live
                .client
                .newsletter()
                .join(&channel)
                .await
                .map_err(|e| e.to_string())?;
            if (meta.subscriber_count == 0
                || meta.picture_url.is_none()
                || meta.description.is_none())
                && let Ok(enriched) = live.client.newsletter().get_metadata(&channel).await
            {
                if enriched.subscriber_count > meta.subscriber_count {
                    meta.subscriber_count = enriched.subscriber_count;
                }
                if meta.name.trim().is_empty() && !enriched.name.trim().is_empty() {
                    meta.name = enriched.name;
                }
                if meta.description.is_none() {
                    meta.description = enriched.description;
                }
                if meta.invite_code.is_none() {
                    meta.invite_code = enriched.invite_code;
                }
                if meta.picture_url.is_none() {
                    meta.picture_url = enriched.picture_url.filter(|u| !u.is_empty()).map(|u| {
                        if u.starts_with('/') {
                            format!("https://pps.whatsapp.net{u}")
                        } else {
                            u
                        }
                    });
                }
                if super::channels::is_verified(&enriched.verification) {
                    meta.verification = enriched.verification;
                }
            }
            if let Some(muted) = meta.muted {
                live.chat_store
                    .apply_channel_mute_metadata(vec![(meta.jid.to_string(), muted)], mute_snapshot)
                    .map_err(|e| e.to_string())?;
            }
            let view = super::channels::channel_view_of(meta, true);
            live.chat_store
                .upsert_channel_metadata(vec![super::channels::store_tuple(&view)])
                .map_err(|e| e.to_string())?;
            live.chat_store.flush().await.map_err(|e| e.to_string())?;
            Ok(view)
        })
    }

    /// Unfollow a channel.
    pub fn leave_channel(&self, channel_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .newsletter()
                .leave(&channel)
                .await
                .map_err(|e| e.to_string())?;
            let _ = live.chat_store.set_channel_following(channel_jid, false);
            let _ = live.chat_store.flush().await;
            Ok(())
        })
    }

    /// Update an owned channel's name, description, and/or allowed reaction codes.
    pub fn update_channel(
        &self,
        channel_jid: String,
        name: Option<String>,
        description: Option<String>,
        reaction_codes: Option<String>,
    ) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let normalized_reactions = match reaction_codes.as_deref() {
                None => None,
                Some(raw) => match raw.trim().to_ascii_uppercase().as_str() {
                    "ALL" => Some("ALL".to_string()),
                    "BASIC" => Some("BASIC".to_string()),
                    "NONE" => Some("NONE".to_string()),
                    other => {
                        return Err(format!(
                            "invalid reaction mode '{other}' (expected: all, basic, none)"
                        ));
                    }
                },
            };
            if name.is_none() && description.is_none() && normalized_reactions.is_none() {
                return Err("provide --name, --description, and/or --reactions".to_string());
            }
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // The edit response is metadata, not a follow decision: a
            // follow/unfollow landing while it is in flight wins.
            let follow_snapshot = live
                .chat_store
                .channel_follow_snapshot()
                .await
                .map_err(|e| e.to_string())?;
            let mut updated_reaction_codes = None;
            let meta = if let Some(ref mode) = normalized_reactions {
                use whatsapp_rust::features::MexRequest;
                use whatsapp_rust::wacore::iq::mex::MexDoc;
                let mut updates = serde_json::Map::new();
                if let Some(ref n) = name {
                    updates.insert("name".into(), serde_json::Value::String(n.clone()));
                }
                if let Some(ref d) = description {
                    updates.insert("description".into(), serde_json::Value::String(d.clone()));
                }
                updates.insert(
                    "settings".into(),
                    serde_json::json!({ "reaction_codes": { "value": mode } }),
                );
                let doc = MexDoc {
                    name: whatsapp_rust::wacore::iq::mex_operations::update_newsletter::NAME,
                    id: whatsapp_rust::wacore::iq::mex_operations::update_newsletter::DOC_ID,
                };
                let req = MexRequest::new_raw(
                    doc,
                    &[],
                    serde_json::json!({
                        "newsletter_id": channel.to_string(),
                        "updates": serde_json::Value::Object(updates),
                    }),
                );
                let resp = live
                    .client
                    .mex()
                    .execute(req)
                    .await
                    .map_err(|e| e.to_string())?;
                // A rejected edit is not a successful one with the
                // requested mode echoed back.
                let data = super::channels::mex_data(resp, "channel update")?;
                if data
                    .pointer("/xwa2_newsletter_update")
                    .is_none_or(|v| v.is_null())
                {
                    return Err("channel update returned no confirmation".to_string());
                }
                updated_reaction_codes = data
                    .pointer(
                        "/xwa2_newsletter_update/thread_metadata/settings/reaction_codes/value",
                    )
                    .and_then(|v| v.as_str())
                    .map(str::to_owned)
                    .or_else(|| Some(mode.clone()));
                // The update reply omits role and subscriber count; the
                // metadata read is the view, and if it fails the edit
                // still succeeded, so fall back to what is stored rather
                // than reporting the edit as failed.
                match live.client.newsletter().get_metadata(&channel).await {
                    Ok(meta) => meta,
                    Err(_) => {
                        let stored = live.chat_store.chat(&channel).await.ok().flatten();
                        let mut view =
                            stored_channel_view(&channel, stored.as_ref()).ok_or_else(|| {
                                "channel updated, but its metadata could not be re-read".to_string()
                            })?;
                        if let Some(n) = &name {
                            view.name = n.clone();
                        }
                        if description.is_some() {
                            view.description = description.clone();
                        }
                        view.reaction_codes = updated_reaction_codes;
                        live.chat_store
                            .apply_channel_metadata(
                                vec![super::channels::store_tuple(&view)],
                                follow_snapshot.clone(),
                            )
                            .map_err(|e| e.to_string())?;
                        live.chat_store.flush().await.map_err(|e| e.to_string())?;
                        return Ok(view);
                    }
                }
            } else {
                let updated = live
                    .client
                    .newsletter()
                    .update(&channel, name.as_deref(), description.as_deref())
                    .await
                    .map_err(|e| e.to_string())?;
                // Same omission on this path: re-read, and on failure
                // keep the update reply but restore the role/count it
                // does not carry from the stored row.
                match live.client.newsletter().get_metadata(&channel).await {
                    Ok(meta) => meta,
                    Err(_) => {
                        let stored = live.chat_store.chat(&channel).await.ok().flatten();
                        let mut view = super::channels::channel_view_of(updated, true);
                        preserve_stored_channel_fields(&mut view, stored.as_ref());
                        view.reaction_codes =
                            fetch_channel_reaction_codes(&live.client, &channel).await;
                        live.chat_store
                            .apply_channel_metadata(
                                vec![super::channels::store_tuple(&view)],
                                follow_snapshot.clone(),
                            )
                            .map_err(|e| e.to_string())?;
                        live.chat_store.flush().await.map_err(|e| e.to_string())?;
                        return Ok(view);
                    }
                }
            };
            let mut view = super::channels::channel_view_of(meta, true);
            view.reaction_codes = match updated_reaction_codes {
                Some(rc) => Some(rc),
                None => fetch_channel_reaction_codes(&live.client, &channel).await,
            };
            live.chat_store
                .apply_channel_metadata(
                    vec![super::channels::store_tuple(&view)],
                    follow_snapshot.clone(),
                )
                .map_err(|e| e.to_string())?;
            live.chat_store.flush().await.map_err(|e| e.to_string())?;
            Ok(view)
        })
    }

    /// Create a new channel owned by this account, optionally uploading a picture.
    pub fn create_channel(
        &self,
        name: String,
        description: Option<String>,
        picture: Option<Vec<u8>>,
    ) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut meta = live
                .client
                .newsletter()
                .create(&name, description.as_deref())
                .await
                .map_err(|e| e.to_string())?;
            if let Some(bytes) = picture.filter(|b| !b.is_empty()) {
                match crate::media::jpeg_picture_bytes(bytes) {
                    Ok(jpeg) => {
                        match live.client.newsletter().set_picture(&meta.jid, &jpeg).await {
                            Ok(mut updated) => {
                                // The picture reply can omit what creation knew.
                                if updated.role.is_none() {
                                    updated.role = meta.role.clone();
                                }
                                if updated.subscriber_count == 0 {
                                    updated.subscriber_count = meta.subscriber_count;
                                }
                                meta = updated;
                            }
                            Err(err) => {
                                log::warn!(
                                    "failed to set picture on newly created channel {}: {err}",
                                    meta.jid
                                );
                            }
                        }
                    }
                    Err(err) => {
                        log::warn!(
                            "picture for newly created channel {} was not set: {err}",
                            meta.jid
                        );
                    }
                }
            }
            let view = super::channels::channel_view_of(meta, true);
            live.chat_store
                .upsert_channel_metadata(vec![super::channels::store_tuple(&view)])
                .map_err(|e| e.to_string())?;
            live.chat_store.flush().await.map_err(|e| e.to_string())?;
            Ok(view)
        })
    }

    /// Delete a channel owned by this account.
    pub fn delete_channel(&self, channel_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.client
                .newsletter()
                .delete(&channel)
                .await
                .map_err(|e| e.to_string())?;
            let _ = live.chat_store.set_channel_following(channel_jid, false);
            let _ = live.chat_store.flush().await;
            Ok(())
        })
    }

    /// Create a newsletter admin invite via MEX and send a `NewsletterAdminInviteMessage`.
    pub fn invite_channel_admin(
        &self,
        channel_jid: String,
        user_jid: String,
        caption: Option<String>,
    ) -> Task<Result<(String, Option<i64>), String>> {
        use whatsapp_rust::features::MexRequest;
        use whatsapp_rust::wacore::iq::mex::MexDoc;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let user: Jid = user_jid
                .parse()
                .map_err(|_| "not a valid user JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let doc = MexDoc {
                name: whatsapp_rust::wacore::iq::mex_operations::create_newsletter_admin_invite::NAME,
                id: whatsapp_rust::wacore::iq::mex_operations::create_newsletter_admin_invite::DOC_ID,
            };
            let req = MexRequest::new_raw(
                doc,
                &[],
                serde_json::json!({
                    "newsletter_id": channel.to_string(),
                    "user_id": user.to_string(),
                }),
            );
            let resp = live
                .client
                .mex()
                .execute(req)
                .await
                .map_err(|e| e.to_string())?;
            // A missing result is an unconfirmed invite, not one with no
            // expiration: sending the DM would invite to nothing.
            let data = super::channels::mex_data(resp, "channel admin invite")?;
            let created = data
                .pointer("/xwa2_newsletter_admin_invite_create")
                .filter(|v| !v.is_null())
                .ok_or_else(|| "channel admin invite was not confirmed".to_string())?;
            let invite_expiration = created
                .pointer("/invite_expiration_time")
                .and_then(|v| v.as_i64());
            let newsletter_name = live
                .client
                .newsletter()
                .get_metadata(&channel)
                .await
                .map(|m| m.name)
                .unwrap_or_else(|_| channel_jid.clone());

            let mut invite = wa::message::NewsletterAdminInviteMessage::default();
            invite.newsletter_jid = Some(channel.to_string());
            invite.newsletter_name = Some(newsletter_name);
            invite.caption = caption;
            invite.invite_expiration = invite_expiration;
            let mut msg = wa::Message::default();
            msg.newsletter_admin_invite_message =
                whatsapp_rust::protobuf::MessageField::some(invite);

            // From here the invite exists on the server whatever happens
            // to the DM; a failure must say so, or the pending invite is
            // invisible to the caller who has to revoke or resend it.
            let pending = |reason: String| {
                format!(
                    "admin invite for {user} on {channel} is pending on the server, but its message was not delivered: {reason}"
                )
            };
            let msg_id = live.client.generate_message_id();
            super::record_outgoing(
                &live.chat_store,
                &user,
                msg_id.as_str(),
                &msg,
                &live.resolve_chat_names,
            )
            .map_err(pending)?;
            let options = whatsapp_rust::SendOptions::default().with_message_id(msg_id.clone());
            match live
                .client
                .send(whatsapp_rust::SendRequest::new(&user, msg).with_options(options))
                .await
            {
                Ok(_) => {
                    live.emit_outgoing_live_message(&user,msg_id.as_str()).await;
                    Ok((msg_id.into_string(), invite_expiration))
                }
                Err(e) => {
                    super::mark_send_failed(&live.chat_store, &user, msg_id.as_str());
                    Err(pending(e.to_string()))
                }
            }
        })
    }

    /// Revoke a pending newsletter admin invite via MEX.
    pub fn revoke_channel_admin_invite(
        &self,
        channel_jid: String,
        user_jid: String,
    ) -> Task<Result<(), String>> {
        use whatsapp_rust::features::MexRequest;
        use whatsapp_rust::wacore::iq::mex::MexDoc;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let user: Jid = user_jid
                .parse()
                .map_err(|_| "not a valid user JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let doc = MexDoc {
                name: whatsapp_rust::wacore::iq::mex_operations::revoke_newsletter_admin_invite::NAME,
                id: whatsapp_rust::wacore::iq::mex_operations::revoke_newsletter_admin_invite::DOC_ID,
            };
            let req = MexRequest::new_raw(
                doc,
                &[],
                serde_json::json!({
                    "newsletter_id": channel.to_string(),
                    "user_id": user.to_string(),
                }),
            );
            let resp = live
                .client
                .mex()
                .execute(req)
                .await
                .map_err(|e| e.to_string())?;
            let data = super::channels::mex_data(resp, "channel admin invite revocation")?;
            if data
                .pointer("/xwa2_newsletter_admin_invite_revoke")
                .is_none_or(|v| v.is_null())
            {
                return Err("channel admin invite revocation was not confirmed".to_string());
            }
            Ok(())
        })
    }

    /// Fetch a channel's admin info, current owner/admin followers, and pending invites.
    #[allow(clippy::type_complexity)]
    pub fn get_channel_admin_info(
        &self,
        channel_jid: String,
    ) -> Task<Result<(Option<u32>, Option<bool>, Vec<String>, Vec<String>), String>> {
        use whatsapp_rust::features::{MexRequest, NewsletterRole};
        use whatsapp_rust::wacore::iq::mex::MexDoc;

        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // A failed lookup is an error, not an empty roster.
            let info = live
                .client
                .newsletter()
                .get_admin_info(&channel)
                .await
                .map_err(|e| e.to_string())?;
            // One bounded page, no cursor: ask for a page that can hold
            // the admins, and check completeness against the count below
            // rather than presenting a filtered page as the roster.
            let followers = live
                .client
                .newsletter()
                .get_followers(&channel, 1000)
                .await
                .map_err(|e| e.to_string())?;
            let admins: Vec<String> = followers
                .into_iter()
                .filter(|f| {
                    matches!(
                        f.role,
                        Some(NewsletterRole::Owner) | Some(NewsletterRole::Admin)
                    )
                })
                .map(|f| {
                    let role = match f.role {
                        Some(NewsletterRole::Owner) => "owner",
                        _ => "admin",
                    };
                    let label = f
                        .display_name
                        .or(f.username)
                        .or_else(|| f.phone_jid.map(|j| j.to_string()))
                        .unwrap_or_else(|| f.jid.to_string());
                    format!("{label} ({}, {role})", f.jid)
                })
                .collect();
            let doc = MexDoc {
                name: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_pending_invites::NAME,
                id: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_pending_invites::DOC_ID,
            };
            let req = MexRequest::new_raw(
                doc,
                &[],
                serde_json::json!({ "newsletter_id": channel.to_string() }),
            );
            if let Some(expected) = info.admin_count
                && (admins.len() as u32) < expected
            {
                return Err(format!(
                    "admin list is incomplete: found {} of {expected} admins in the follower page",
                    admins.len()
                ));
            }
            let resp = live
                .client
                .mex()
                .execute(req)
                .await
                .map_err(|e| e.to_string())?;
            let data = super::channels::mex_data(resp, "pending channel admin invites")?;
            let arr = data
                .pointer("/xwa2_newsletter_admin/pending_admin_invites")
                .and_then(|v| v.as_array())
                .ok_or_else(|| "pending channel admin invites returned no list".to_string())?;
            let mut pending_invites = Vec::new();
            for item in arr {
                if let Some(id) = item
                    .pointer("/user/id")
                    .or_else(|| item.get("id"))
                    .and_then(|v| v.as_str())
                {
                    pending_invites.push(id.to_string());
                }
            }
            Ok((
                info.admin_count,
                info.admin_profiles_enabled,
                admins,
                pending_invites,
            ))
        })
    }

    /// Mute or unmute updates (`MUTE_ADMIN_ACTIVITY`) for a channel.
    /// Clear all messages in a chat while keeping the chat row in the list.
    pub fn clear_chat(&self, chat_jid: String, delete_starred: bool) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "invalid chat JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = super::mutations::app_state_chat_jid(&live.client, &chat).await;
            let range = latest_message_range(&live.chat_store, &chat, &target).await;
            let options = whatsapp_rust::ClearChatOptions::default()
                .with_starred_messages(if delete_starred {
                    whatsapp_rust::StarredMessages::Delete
                } else {
                    whatsapp_rust::StarredMessages::Keep
                })
                .with_media(whatsapp_rust::MediaDeletion::Delete);
            live.client
                .chat_actions()
                .clear_chat_with_options(&target, options, Some(range))
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Delete a chat from WhatsApp App State across linked devices.
    pub fn delete_chat(&self, chat_jid: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "invalid chat JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = super::mutations::app_state_chat_jid(&live.client, &chat).await;
            let range = latest_message_range(&live.chat_store, &chat, &target).await;
            live.client
                .chat_actions()
                .delete_chat(&target, true, Some(range))
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Set a chat's disappearing messages timer (seconds; 0 disables).
    pub fn set_chat_disappearing(
        &self,
        chat_jid: String,
        duration_seconds: u32,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "invalid chat JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            if chat.is_group() {
                live.client
                    .groups()
                    .set_ephemeral(&chat, duration_seconds)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                live.client
                    .set_chat_disappearing_timer(chat, duration_seconds)
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    /// Read the account's synced status privacy audience (`status_privacy` app state).
    pub fn get_status_privacy(&self) -> Task<Result<oxidezap_wire::dto::StatusPrivacyDto, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let Some(action) = live.client.status().audience() else {
                return Ok(oxidezap_wire::dto::StatusPrivacyDto {
                    mode: "unknown".to_string(),
                    user_jids: Vec::new(),
                    custom_lists: Vec::new(),
                });
            };
            let mode = match action
                .mode
                .as_ref()
                .or_else(|| action.modes.first())
                .map(|m| m.to_i32())
            {
                Some(0) => "allowlist",
                Some(1) => "blacklist",
                Some(2) => "contacts",
                Some(3) => "close_friends",
                _ => "unknown",
            };
            let custom_lists = action
                .custom_lists
                .iter()
                .map(|list| oxidezap_wire::dto::StatusPrivacyCustomListDto {
                    list_id: list.list_id.clone(),
                    name: list.name.clone(),
                    emoji: list.emoji.clone(),
                    user_jids: list.user_jid.clone(),
                    is_selected: list.is_selected.unwrap_or(false),
                })
                .collect();
            Ok(oxidezap_wire::dto::StatusPrivacyDto {
                mode: mode.to_string(),
                user_jids: action.user_jid.clone(),
                custom_lists,
            })
        })
    }

    /// Update the account's status privacy audience via App State (`status_privacy`).
    pub fn set_status_privacy(
        &self,
        mode: String,
        user_jids: Vec<String>,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let mut action = live
                .client
                .status()
                .audience()
                .map(|a| (*a).clone())
                .unwrap_or_default();
            use wa::sync_action_value::status_privacy_action::StatusDistributionMode;
            for raw in &user_jids {
                let parsed: Jid = raw
                    .parse()
                    .map_err(|_| format!("invalid status privacy JID: {raw}"))?;
                if !parsed.is_pn() && !parsed.is_lid() {
                    return Err(format!("unsupported status privacy JID: {raw}"));
                }
            }
            let mode_str = mode.to_ascii_lowercase();
            match mode_str.as_str() {
                "contacts" | "my_contacts" => {
                    action.mode = Some(whatsapp_rust::waproto::protobuf::EnumValue::Known(
                        StatusDistributionMode::CONTACTS,
                    ));
                    action.user_jid.clear();
                    for list in &mut action.custom_lists {
                        list.is_selected = Some(false);
                    }
                }
                "blacklist" | "except" | "my_contacts_except" => {
                    action.mode = Some(whatsapp_rust::waproto::protobuf::EnumValue::Known(
                        StatusDistributionMode::DENY_LIST,
                    ));
                    action.user_jid = user_jids;
                    for list in &mut action.custom_lists {
                        list.is_selected = Some(false);
                    }
                }
                "allowlist" | "only" | "only_share_with" => {
                    action.mode = Some(whatsapp_rust::waproto::protobuf::EnumValue::Known(
                        StatusDistributionMode::ALLOW_LIST,
                    ));
                    action.user_jid = user_jids;
                    for list in &mut action.custom_lists {
                        list.is_selected = Some(false);
                    }
                }
                "close_friends" => {
                    action.mode = Some(whatsapp_rust::waproto::protobuf::EnumValue::Known(
                        StatusDistributionMode::CLOSE_FRIENDS,
                    ));
                    if let Some(cf) = action
                        .custom_lists
                        .iter_mut()
                        .find(|l| l.list_id.as_deref() == Some("close_friends"))
                    {
                        cf.user_jid = user_jids;
                        cf.is_selected = Some(true);
                    } else {
                        let mut cf =
                            wa::sync_action_value::status_privacy_action::CustomList::default();
                        cf.list_id = Some("close_friends".to_string());
                        cf.name = Some("Close friends".to_string());
                        cf.emoji = Some("💜".to_string());
                        cf.user_jid = user_jids;
                        cf.is_selected = Some(true);
                        action.custom_lists.push(cf);
                    }
                }
                other => {
                    return Err(format!(
                        "unsupported status privacy mode '{other}' (expected contacts, blacklist, allowlist, or close_friends)"
                    ));
                }
            }
            let mut sync_value = wa::SyncActionValue::default();
            sync_value.status_privacy = whatsapp_rust::waproto::protobuf::MessageField::some(action);
            live.client
                .send_app_state_action(
                    &whatsapp_rust::wacore::appstate::schemas::STATUS_PRIVACY,
                    &[],
                    &sync_value,
                )
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Fetch WhatsApp's AI bot directory (including Meta AI).
    pub fn list_bots(&self) -> Task<Result<Vec<BotEntryView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let list = live.client.bots().list().await.map_err(|e| e.to_string())?;
            let default_jid = list.default_bot.as_ref().map(|d| d.jid.clone());
            Ok(list
                .flatten()
                .into_iter()
                .map(|b| {
                    let is_default = default_jid.as_ref() == Some(&b.jid);
                    BotEntryView {
                        jid: b.jid.to_string(),
                        persona_id: b.persona_id,
                        card_title: b.card_title,
                        is_default,
                    }
                })
                .collect())
        })
    }

    /// List all WhatsApp App State chat lists (predefined + favorites + custom).
    pub fn list_chat_lists(&self) -> Task<Result<Vec<ChatListLabelView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let guard = live.client.labels().guard().map_err(|e| e.to_string())?;
            let mut view = guard.view_all().await.map_err(|e| e.to_string())?;
            if !view.is_synced() {
                let _ = guard.rebuild_if_uninitialized().await;
                view = guard.view_all().await.map_err(|e| e.to_string())?;
            }
            let mut by_label: std::collections::HashMap<String, Vec<String>> =
                std::collections::HashMap::new();
            for m in view.memberships {
                by_label
                    .entry(m.label_id)
                    .or_default()
                    .push(m.chat_jid.to_string());
            }
            let mut lists: Vec<ChatListLabelView> = view
                .labels
                .into_iter()
                .map(|label| {
                    let chat_jids = by_label.remove(&label.id).unwrap_or_default();
                    let list_type = label_list_type_name(&label);
                    let is_custom = label.is_custom();
                    ChatListLabelView {
                        id: label.id,
                        name: label.name,
                        list_type,
                        is_custom,
                        color: label.color,
                        order_index: label.order_index,
                        chat_jids,
                    }
                })
                .collect();
            lists.sort_by(|a, b| {
                a.order_index
                    .unwrap_or(i32::MAX)
                    .cmp(&b.order_index.unwrap_or(i32::MAX))
                    .then_with(|| a.id.cmp(&b.id))
            });
            Ok(lists)
        })
    }

    /// Create a new custom chat list in WhatsApp App State.
    pub fn create_chat_list(
        &self,
        name: String,
        color: Option<i32>,
    ) -> Task<Result<ChatListLabelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let name = name.trim().to_string();
            if name.is_empty() {
                return Err("list name must not be empty".to_string());
            }
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let guard = live.client.labels().guard().map_err(|e| e.to_string())?;
            let view = guard.view_all().await.map_err(|e| e.to_string())?;
            let max_id = view
                .labels
                .iter()
                .filter_map(|l| l.id.parse::<u64>().ok())
                .max()
                .unwrap_or(0);
            let new_id = (max_id + 1).to_string();
            let mut label = whatsapp_rust::wacore::types::labels::ChatLabel::custom(&new_id, &name);
            label.color = color.or(Some(1));
            label.order_index = Some(view.labels.len() as i32);
            guard.write_label(&label).await.map_err(|e| e.to_string())?;
            Ok(ChatListLabelView {
                id: new_id,
                name,
                list_type: "custom".into(),
                is_custom: true,
                color: label.color,
                order_index: label.order_index,
                chat_jids: Vec::new(),
            })
        })
    }

    /// Delete a custom chat list from WhatsApp App State.
    pub fn delete_chat_list(&self, label_id: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let guard = live.client.labels().guard().map_err(|e| e.to_string())?;
            guard
                .delete_label(&label_id)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    /// Add or remove a chat from a WhatsApp App State list (including Favorites).
    pub fn set_chat_list_member(
        &self,
        label_id: String,
        chat_jid: String,
        member: bool,
    ) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "invalid chat JID".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let target = super::mutations::app_state_chat_jid(&live.client, &chat).await;
            let guard = live.client.labels().guard().map_err(|e| e.to_string())?;
            let view = guard.view_all().await.map_err(|e| e.to_string())?;

            let favorites_label_id = view
                .labels
                .iter()
                .find(|l| {
                    l.list_type_enum()
                        == Some(wa::sync_action_value::label_edit_action::ListType::FAVORITES)
                })
                .map(|l| l.id.clone());

            let resolved_id = if label_id.eq_ignore_ascii_case("favorites")
                || label_id.eq_ignore_ascii_case("favourites")
            {
                favorites_label_id
                    .clone()
                    .ok_or_else(|| "Favorites list not found in App State".to_string())?
            } else {
                label_id
            };

            if member {
                guard
                    .add_chat_label(&resolved_id, &target)
                    .await
                    .map_err(|e| e.to_string())?;
            } else {
                guard
                    .remove_chat_label(&resolved_id, &target)
                    .await
                    .map_err(|e| e.to_string())?;
            }

            // When mutating Favorites, also sync the account-wide `favorites`
            // action in `regular_high` so WhatsApp mobile/desktop stays aligned.
            if favorites_label_id.as_deref() == Some(resolved_id.as_str()) {
                let target_str = target.to_string();
                let mut fav_jids: Vec<String> = view
                    .memberships
                    .iter()
                    .filter(|m| m.label_id == resolved_id)
                    .map(|m| m.chat_jid.to_string())
                    .filter(|j| j != &target_str)
                    .collect();
                if member {
                    fav_jids.push(target_str);
                }
                let mut value = wa::SyncActionValue::default();
                let mut fav_action = wa::sync_action_value::FavoritesAction::default();
                fav_action.favorites = fav_jids
                    .into_iter()
                    .map(|id| {
                        let mut fav = wa::sync_action_value::favorites_action::Favorite::default();
                        fav.id = Some(id);
                        fav
                    })
                    .collect();
                value.favorites_action = whatsapp_rust::protobuf::MessageField::some(fav_action);
                value.timestamp = Some(whatsapp_rust::wacore::time::now_millis());
                live.client
                    .send_app_state_action(
                        &whatsapp_rust::wacore::appstate::schemas::FAVORITES,
                        &[],
                        &value,
                    )
                    .await
                    .map_err(|e| e.to_string())?;
            }
            Ok(())
        })
    }

    /// Fetch account privacy settings (WhatsApp privacy IQ + App State advanced privacy).
    pub fn get_privacy_settings(&self) -> Task<Result<PrivacySettingsView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            use whatsapp_rust::wacore::iq::privacy::PrivacyCategory;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let resp = live
                .client
                .fetch_privacy_settings()
                .await
                .map_err(|e| e.to_string())?;
            let get = |cat: PrivacyCategory| resp.get_value(&cat).map(|v| v.as_str().to_string());
            Ok(PrivacySettingsView {
                last_seen: get(PrivacyCategory::Last),
                online: get(PrivacyCategory::Online),
                profile_photo: get(PrivacyCategory::Profile),
                about: get(PrivacyCategory::Status),
                groups: get(PrivacyCategory::GroupAdd),
                read_receipts: get(PrivacyCategory::ReadReceipts),
                call_add: get(PrivacyCategory::CallAdd),
                messages: get(PrivacyCategory::Messages),
                defense: get(PrivacyCategory::DefenseMode),
                disable_link_previews: live.client.app_state_settings().link_previews_disabled(),
            })
        })
    }

    /// Update a standard or advanced privacy setting.
    pub fn set_privacy_setting(&self, category: String, value: String) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            use whatsapp_rust::wacore::iq::privacy::{PrivacyCategory, PrivacyValue};
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let cat_norm = category.trim().to_ascii_lowercase();
            match cat_norm.as_str() {
                "disable_link_previews" | "disable-link-previews" => {
                    let disabled = parse_bool_setting(&value)?;
                    return live
                        .client
                        .app_state_settings()
                        .set_link_previews_disabled(disabled)
                        .await
                        .map_err(|e| e.to_string());
                }
                "keep_chats_archived" | "keep-chats-archived" => {
                    let keep = parse_bool_setting(&value)?;
                    return live
                        .client
                        .app_state_settings()
                        .set_keep_chats_archived(keep)
                        .await
                        .map_err(|e| e.to_string());
                }
                "default_disappearing" | "default-disappearing" => {
                    let secs: u32 = value
                        .trim()
                        .parse()
                        .map_err(|_| format!("invalid duration seconds: {value}"))?;
                    return live
                        .client
                        .set_default_disappearing_mode(secs)
                        .await
                        .map_err(|e| e.to_string());
                }
                _ => {}
            }
            let cat = match cat_norm.as_str() {
                "last" | "last_seen" => PrivacyCategory::Last,
                "online" => PrivacyCategory::Online,
                "profile" | "profile_photo" => PrivacyCategory::Profile,
                "status" | "about" => PrivacyCategory::Status,
                "groupadd" | "groups" => PrivacyCategory::GroupAdd,
                "readreceipts" | "read_receipts" => PrivacyCategory::ReadReceipts,
                "calladd" | "call_add" => PrivacyCategory::CallAdd,
                "messages" => PrivacyCategory::Messages,
                "defense" | "defense_mode" => PrivacyCategory::DefenseMode,
                other => PrivacyCategory::Other(other.to_string()),
            };
            let val = PrivacyValue::from(value.trim());
            if !cat.is_valid_value(&val) {
                return Err(format!(
                    "invalid value {:?} for privacy category {:?}",
                    val.as_str(),
                    cat.as_str()
                ));
            }
            live.client
                .set_privacy_setting(cat, val)
                .await
                .map_err(|e| e.to_string())?;
            Ok(())
        })
    }

    pub fn set_channel_mute(&self, channel_jid: String, muted: bool) -> Task<Result<(), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let channel: Jid = channel_jid
                .parse()
                .map_err(|_| "not a channel address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            // `set_admin_mute` toggles `MUTE_ADMIN_ACTIVITY` — the channel's own
            // updates — which is what WA Web stores as the chat's mute state.
            live.client
                .newsletter()
                .set_admin_mute(&channel, muted)
                .await
                .map_err(|e| e.to_string())?;
            let _ = live
                .chat_store
                .apply_channel_mutes(vec![(channel_jid, muted)]);
            let _ = live.chat_store.flush().await;
            Ok(())
        })
    }

    /// Fetch and persist a page of messages from a channel.
    pub fn fetch_channel_messages(
        &self,
        channel_jid: String,
        count: u32,
        before_server_id: Option<u64>,
    ) -> Task<Result<Vec<oxidezap_core::ChatMessage>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            super::channels::fetch_and_store_channel_messages(
                &live.client,
                &live.chat_store,
                &channel_jid,
                count,
                before_server_id,
            )
            .await
        })
    }

    /// Download one message's media bytes.
    pub fn download_media_by_id(
        &self,
        chat_jid: String,
        message_id: String,
    ) -> Task<Result<Vec<u8>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            if stored.is_view_once() {
                return Err("Open view-once media in the chat".into());
            }
            let downloadable = stored_to_chat_message(stored)
                .media
                .and_then(|media| media.downloadable)
                .ok_or_else(|| "that message carries no downloadable media".to_string())?;
            live.client
                .download(
                    &downloadable,
                    whatsapp_rust::download::DownloadLimits::default(),
                )
                .await
                .map_err(|e| e.to_string())
        })
    }

    /// Ask the phone to re-upload expired media, returning the fresh path.
    pub fn retry_media(
        &self,
        chat_jid: String,
        message_id: String,
    ) -> Task<Result<String, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let stored = live
                .chat_store
                .message(&chat, &message_id)
                .await
                .map_err(|e| format!("database query failed: {e}"))?
                .ok_or_else(|| "message not found".to_string())?;
            let from_me = stored.from_me;
            let sender = stored.sender_jid.clone();
            if stored.is_view_once() {
                return Err("Open view-once media in the chat".into());
            }
            let downloadable = stored_to_chat_message(stored)
                .media
                .and_then(|media| media.downloadable)
                .ok_or_else(|| "that message carries no downloadable media".to_string())?;
            let (chat, message_id) = if chat.is_status_broadcast() {
                let key = oxidezap_core::StatusPostKey::wire_key(
                    &message_id,
                    &sender.to_string(),
                    from_me,
                );
                (
                    key.origin
                        .parse()
                        .map_err(|_| "invalid status origin".to_owned())?,
                    key.id,
                )
            } else {
                (chat, message_id)
            };
            let participant = (!from_me && super::participant_keyed_chat(&chat)).then_some(sender);
            let target = whatsapp_rust::MessageRef::new(
                &chat,
                whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                participant.as_ref(),
                from_me,
            )
            .map_err(|e| e.to_string())?;
            let media_key = whatsapp_rust::wacore::download::MediaKey::try_from(
                downloadable.media_key.as_slice(),
            )
            .map_err(|_| "media key must contain 32 bytes".to_string())?;
            let request = whatsapp_rust::features::MediaReuploadRequest {
                target,
                media_key: &media_key,
            };
            live.client
                .media_reupload()
                .request(&request)
                .await
                .map(|answer| format!("{answer:?}"))
                .map_err(|e| e.to_string())
        })
    }

    /// Starred messages, newest first, hydrated like search hits.
    ///
    /// Each message rides with its chat: starred spans conversations, and
    /// the row is where the reader jumps to. One page, continuing before
    /// `before` — the cursor the previous page handed back — so a store
    /// holding more starred messages than a page is not a list that
    /// silently ends at the page size.
    pub fn list_starred(
        &self,
        limit: i64,
        before: Option<String>,
    ) -> Task<Result<super::paging::Page<(String, oxidezap_core::ChatMessage)>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            Self::starred_page(
                &live.chat_store,
                &live.client,
                &live.names,
                None,
                before,
                limit,
            )
            .await
        })
    }

    /// How much history the store holds, per chat or account-wide.
    pub fn history_coverage(
        &self,
        chat_jid: Option<String>,
    ) -> Task<Result<HistoryCoverage, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = chat_jid
                .map(|j| {
                    j.parse::<Jid>()
                        .map_err(|_| "not a chat address".to_string())
                })
                .transpose()?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let coverage = live
                .chat_store
                .message_coverage(chat.as_ref())
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            Ok(HistoryCoverage {
                stored_count: coverage.stored_count,
                oldest_ms: coverage.oldest_ms,
                newest_ms: coverage.newest_ms,
            })
        })
    }

    /// Backfill history: warm the chat page and report the coverage.
    ///
    /// Asks the primary phone first, through PDO, for whatever came before the
    /// oldest message the store can use as an anchor, excluding locally minted
    /// membership notices — the library's `fetch_message_history`,
    /// which is the on-demand sync WA Web itself uses. What arrives lands on
    /// the normal history-sync path, so the local re-read that follows drains
    /// it. A phone that refuses the request is not fatal: the local backfill is
    /// still worth having, and what it warms is what already exists here.
    pub fn history_backfill(
        &self,
        chat_jid: String,
        count: i64,
    ) -> Task<Result<HistoryCoverage, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let oldest = live
                .chat_store
                .oldest_message(&chat)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let anchor = match oldest {
                Some(oldest) => Some((
                    oldest.id,
                    oldest.from_me,
                    oldest.timestamp.timestamp_millis(),
                )),
                None => match live.chat_store.newest_msg_secret_anchor(&chat).await {
                    Ok(Some((msg_id, sender, ts_ms))) => {
                        let own_pn = live.client.pn().map(|j| j.to_non_ad_string());
                        let own_lid = live.client.lid().map(|j| j.to_non_ad_string());
                        let from_me = own_pn.as_deref() == Some(sender.as_str())
                            || own_lid.as_deref() == Some(sender.as_str());
                        log::info!(
                            "history_backfill using msg_secrets fallback anchor for {}: msg_id={msg_id} from_me={from_me} ts_ms={ts_ms}",
                            chat
                        );
                        Some((msg_id, from_me, ts_ms))
                    }
                    Ok(None) => None,
                    Err(e) => {
                        log::warn!("could not read msg_secrets fallback anchor: {e}");
                        None
                    }
                },
            };
            if let Some((anchor_id, from_me, anchor_ts_ms)) = anchor {
                // Read before the request, not after it. The baseline is what
                // the store held *before* the ask, and a reply fast enough to
                // land before a post-request read would already be inside the
                // count, so the wait would never see it grow and would spend
                // the whole budget on an answer it had.
                // Coverage includes membership notices; compare it with the
                // same population, not with the filtered request anchor.
                let before = live
                    .chat_store
                    .message_coverage(Some(&chat))
                    .await
                    .map_err(|e| format!("database query failed: {e}"))?;
                if let Err(e) = live
                    .client
                    .fetch_message_history(
                        &chat,
                        &anchor_id,
                        from_me,
                        anchor_ts_ms,
                        count.clamp(1, 500) as i32,
                    )
                    .await
                {
                    // Nothing was asked, so nothing is coming: waiting for a
                    // history sync would spend the whole budget on an answer
                    // that will never arrive. The local backfill below still
                    // runs.
                    log::warn!("the phone was not asked for older history: {e}");
                } else {
                    // The phone answers asynchronously: the messages arrive as
                    // a history-sync notification the store materializes, not
                    // as the return of the request above. Reading coverage
                    // straight away would report what was here before the ask.
                    // Bounded, so a phone that never answers costs a wait and
                    // not a hang.
                    //
                    // Two ways the wait ends early, because either alone can
                    // miss an answer. An older row means the sync extended the
                    // stored time span. A higher count means rows arrived without
                    // moving it, which is what an out-of-order or
                    // same-timestamp batch does, and waiting the whole budget
                    // for a second signal that already arrived would spend
                    // fifteen seconds on a reply the store had taken.
                    let deadline = wacore::time::Instant::now() + HISTORY_SYNC_WAIT;
                    loop {
                        match live.chat_store.message_coverage(Some(&chat)).await {
                            Ok(coverage) => {
                                if history_sync_progressed(before, coverage) {
                                    break;
                                }
                            }
                            Err(e) => {
                                log::warn!("could not read the chat while waiting on history: {e}");
                                break;
                            }
                        }
                        if wacore::time::Instant::now() >= deadline {
                            break;
                        }
                        crate::exec::sleep(std::time::Duration::from_millis(200)).await;
                    }
                }
            }
            let warmed = Self::message_page(
                &live.chat_store,
                &live.client,
                &live.names,
                chat.to_string(),
                None,
                count.clamp(1, 500),
            )
            .await
            .map_err(|e| e.to_string())?;
            drop(warmed);
            let coverage = live
                .chat_store
                .message_coverage(Some(&chat))
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            Ok(HistoryCoverage {
                stored_count: coverage.stored_count,
                oldest_ms: coverage.oldest_ms,
                newest_ms: coverage.newest_ms,
            })
        })
    }

    /// Drop the stored payload of revoked messages, keeping tombstones.
    pub fn purge_messages(&self, chat_jid: Option<String>) -> Task<Result<u64, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = chat_jid
                .map(|j| {
                    j.parse::<Jid>()
                        .map_err(|_| "not a chat address".to_string())
                })
                .transpose()?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .purge_revoked_payload(chat.as_ref())
                .await
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Delete empty chat rows. Returns how many were removed.
    pub fn cleanup_chats(&self) -> Task<Result<u64, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .cleanup_empty_chats()
                .await
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// Bulk-fetch media for the backfill candidates: every message carrying
    /// media, with its bytes and the hash the daemon keys its cache by.
    ///
    /// Failures are per-message, not fatal: a backfill repairs what it can
    /// and reports the rest by omission, which is what the daemon counts
    /// against the candidates. The fetch is bounded by the limit, like
    /// every other listing here.
    pub fn backfill_media(
        &self,
        chat_jid: Option<String>,
        limit: i64,
    ) -> Task<Result<BackfillReport, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = chat_jid
                .map(|j| {
                    j.parse::<Jid>()
                        .map_err(|_| "not a chat address".to_string())
                })
                .transpose()?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let rows = live
                .chat_store
                .pending_media_messages(chat.as_ref(), limit.clamp(1, 200))
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let mut report = BackfillReport {
                requested: 0,
                files: Vec::new(),
            };
            for stored in rows.into_iter().filter(|row| !row.is_view_once()) {
                let chat_jid = stored.chat_jid.to_string();
                let message_id = stored.id.clone();
                let Some(downloadable) = stored_to_chat_message(stored)
                    .media
                    .and_then(|media| media.downloadable)
                else {
                    continue;
                };
                report.requested += 1;
                match live
                    .client
                    .download(
                        &downloadable,
                        whatsapp_rust::download::DownloadLimits::default(),
                    )
                    .await
                {
                    Ok(bytes) => report.files.push(BackfillFile {
                        message_id,
                        chat_jid,
                        content_hash: downloadable.content_hash().to_vec(),
                        bytes,
                    }),
                    Err(e) => {
                        log::warn!("a backfill download failed: {e}");
                    }
                }
            }
            Ok(report)
        })
    }

    /// Messages carrying media, naming a media backfill's candidates.
    ///
    /// Each message rides with its chat, like starred: the backfill
    /// downloads by (chat, id).
    pub fn pending_media(
        &self,
        chat_jid: Option<String>,
        limit: i64,
    ) -> Task<Result<Vec<(String, oxidezap_core::ChatMessage)>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat = chat_jid
                .map(|j| {
                    j.parse::<Jid>()
                        .map_err(|_| "not a chat address".to_string())
                })
                .transpose()?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let rows = live
                .chat_store
                .pending_media_messages(chat.as_ref(), limit.clamp(1, 200))
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let chats: Vec<String> = rows.iter().map(|s| s.chat_jid.to_string()).collect();
            let messages: Vec<oxidezap_core::ChatMessage> =
                rows.into_iter().map(stored_to_chat_message).collect();
            Ok(chats
                .into_iter()
                .zip(messages)
                .filter(|(_, message)| message.view_once.is_none())
                .collect())
        })
    }

    /// Active (non-expired) pinned messages for a conversation, newest pin first.
    pub fn get_pinned_messages(
        &self,
        chat_jid: String,
    ) -> Task<Result<Vec<oxidezap_core::PinnedMessage>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let canonical = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let now_ms = whatsapp_rust::wacore::time::now_millis();
            let mut pins = live
                .chat_store
                .pinned_messages(&canonical, now_ms)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            hydrate_pin_senders(&live, &mut pins).await;
            Ok(pins)
        })
    }

    /// Starred messages globally (`chat_jid: None`) or scoped to one chat, newest first.
    /// Returns `(chat_jid, message)` pairs so callers can open or unstar
    /// messages from global all-chat results. One page, continuing
    /// before `before`; `next` is `None` only at the end of the list.
    pub fn get_starred_messages(
        &self,
        chat_jid: Option<String>,
        before: Option<String>,
        limit: u32,
    ) -> Task<Result<super::paging::Page<(String, oxidezap_core::ChatMessage)>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            Self::starred_page(
                &live.chat_store,
                &live.client,
                &live.names,
                chat_jid,
                before,
                i64::from(limit),
            )
            .await
        })
    }

    /// One page of starred messages, global or scoped to one chat.
    ///
    /// The cursor is this side's to write and to read, in the same
    /// `(timestamp, seq)` spelling a history page uses: starred rows
    /// sort by exactly that pair, so the token names a position in
    /// either list. One row past the page is read so `next` is exact —
    /// a full page that happens to end the list hands back no cursor
    /// rather than one whose page is empty.
    pub(super) async fn starred_page(
        chat_store: &std::sync::Arc<oxidezap_chat_store::ChatStore>,
        client: &std::sync::Arc<whatsapp_rust::Client>,
        names: &std::sync::Arc<crate::names::NameBook>,
        chat_jid: Option<String>,
        before: Option<String>,
        limit: i64,
    ) -> Result<super::paging::Page<(String, oxidezap_core::ChatMessage)>, String> {
        // Every input is validated before the empty page below: a
        // malformed cursor or chat is refused at any limit, zero
        // included, instead of reading as an empty list.
        let before = before
            .map(|cursor| {
                super::paging::parse_message_cursor(&cursor)
                    .ok_or_else(|| "unreadable cursor".to_string())
            })
            .transpose()?;
        let chat = chat_jid
            .map(|jid_str| {
                jid_str
                    .parse::<Jid>()
                    .map_err(|_| "not a chat address".to_string())
            })
            .transpose()?;
        // Zero is a maximum like any other, not a request for one:
        // `--limit 0` answers the empty page it asked for, with no
        // cursor, instead of the single row a lower clamp invented.
        if limit <= 0 {
            return Ok(super::paging::Page {
                items: Vec::new(),
                next: None,
            });
        }
        let limit = limit.min(200);
        let mut rows = match chat {
            Some(chat) => {
                let canonical = names
                    .chat_key(client, &chat)
                    .await
                    .unwrap_or_else(|| chat.to_non_ad_string());
                chat_store
                    .starred_messages_in_chat(&canonical, before, limit + 1)
                    .await
            }
            None => chat_store.starred_messages(before, limit + 1).await,
        }
        .map_err(|e| format!("database query failed: {e}"))?;
        let next = ((rows.len() as i64) > limit)
            .then(|| {
                rows.truncate(limit as usize);
                rows.last().map(super::paging::message_cursor)
            })
            .flatten();
        let chat_jids: Vec<String> = rows.iter().map(|r| r.chat_jid.to_string()).collect();
        let mut messages: Vec<oxidezap_core::ChatMessage> =
            rows.into_iter().map(stored_to_chat_message).collect();
        Self::hydrate_sender_names(chat_store, client, &mut messages, names, false).await;
        Ok(super::paging::Page {
            items: chat_jids.into_iter().zip(messages).collect(),
            next,
        })
    }

    /// Shared media, documents, or link messages in a conversation, newest first.
    pub fn get_shared_media(
        &self,
        chat_jid: String,
        tab: oxidezap_core::SharedMediaTab,
        before_ms: Option<i64>,
        before_id: Option<String>,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Task<Result<(Vec<oxidezap_core::SharedMediaItem>, bool), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let canonical = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let limit = limit.clamp(1, 200);
            // Exact (timestamp, seq) boundary when the caller carries
            // the sequence; the legacy id boundary otherwise, which
            // re-includes a deleted boundary's timestamp rather than
            // skipping its unseen remainder.
            let mut rows = match (before_ms, before_seq) {
                (Some(timestamp_ms), Some(seq)) => {
                    live.chat_store
                        .shared_media_before(
                            &canonical,
                            tab.into(),
                            Some(oxidezap_chat_store::MessageCursor { timestamp_ms, seq }),
                            i64::from(limit) + 1,
                        )
                        .await
                }
                _ => {
                    live.chat_store
                        .shared_media(
                            &canonical,
                            tab.into(),
                            before_ms,
                            before_id.as_deref(),
                            i64::from(limit) + 1,
                        )
                        .await
                }
            }
            .map_err(|e| format!("database query failed: {e}"))?;
            let has_more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let kinds: Vec<String> = rows.iter().map(|r| r.kind.as_str().to_owned()).collect();
            let seqs: Vec<i64> = rows.iter().map(|r| r.seq).collect();
            let mut messages: Vec<oxidezap_core::ChatMessage> =
                rows.into_iter().map(stored_to_chat_message).collect();
            Self::hydrate_sender_names(
                &live.chat_store,
                &live.client,
                &mut messages,
                &live.names,
                false,
            )
            .await;
            let items = shared_media_items(messages, kinds, seqs, &canonical);
            Ok((items, has_more))
        })
    }

    /// Cross-chat shared media, documents, or link messages across all 1:1 and
    /// group chats (including archived), excluding Status, Channels, and Broadcasts.
    pub fn get_all_shared_media(
        &self,
        tab: oxidezap_core::SharedMediaTab,
        before_ms: Option<i64>,
        before_seq: Option<i64>,
        limit: u32,
    ) -> Task<Result<(Vec<oxidezap_core::SharedMediaItem>, bool), String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let limit = limit.clamp(1, 200);
            let cursor = match (before_ms, before_seq) {
                (Some(timestamp_ms), Some(seq)) => {
                    Some(oxidezap_chat_store::MessageCursor { timestamp_ms, seq })
                }
                _ => None,
            };
            let mut rows = live
                .chat_store
                .shared_media_all_before(tab.into(), cursor, i64::from(limit) + 1)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let has_more = rows.len() > limit as usize;
            rows.truncate(limit as usize);

            let mut canonical_cache: std::collections::HashMap<Jid, String> =
                std::collections::HashMap::new();
            let mut chat_jids = Vec::with_capacity(rows.len());
            for row in &rows {
                let canonical = if let Some(cached) = canonical_cache.get(&row.chat_jid) {
                    cached.clone()
                } else {
                    let resolved = live
                        .names
                        .chat_key(&live.client, &row.chat_jid)
                        .await
                        .unwrap_or_else(|| row.chat_jid.to_non_ad_string());
                    canonical_cache.insert(row.chat_jid.clone(), resolved.clone());
                    resolved
                };
                chat_jids.push(canonical);
            }

            let kinds: Vec<String> = rows.iter().map(|r| r.kind.as_str().to_owned()).collect();
            let seqs: Vec<i64> = rows.iter().map(|r| r.seq).collect();
            let mut messages: Vec<oxidezap_core::ChatMessage> =
                rows.into_iter().map(stored_to_chat_message).collect();
            Self::hydrate_sender_names(
                &live.chat_store,
                &live.client,
                &mut messages,
                &live.names,
                false,
            )
            .await;
            let items = shared_media_items_with_jids(messages, kinds, seqs, chat_jids);
            Ok((items, has_more))
        })
    }

    /// Detailed metadata for the right-side Chat / Group / Channel Info drawer.
    pub fn get_chat_info(&self, chat_jid: String) -> Task<Result<oxidezap_core::ChatInfo, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let chat: Jid = chat_jid
                .parse()
                .map_err(|_| "not a chat address".to_string())?;
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let canonical = live
                .names
                .chat_key(&live.client, &chat)
                .await
                .unwrap_or_else(|| chat.to_non_ad_string());
            let chat_entry = live.chat_store.chat(&chat).await.ok().flatten();
            let ephemeral_expiration = chat_entry.as_ref().and_then(|e| e.ephemeral_expiration);

            if chat.is_group() {
                let mut description = None;
                let mut group = None;
                let mut ephemeral_expiration = ephemeral_expiration;
                let mut participant_count = None;
                if live.client.is_socket_connected()
                    && let Ok(meta) = live.client.groups().fetch_metadata(&chat).await
                {
                    group = Some(Box::new(super::groups::group_settings(
                        &meta,
                        &super::history::own_jids(&live.client),
                    )));
                    ephemeral_expiration = meta
                        .ephemeral
                        .and_then(|e| e.expiration)
                        .or(ephemeral_expiration);
                    description = meta.description.filter(|d| !d.is_empty());
                    participant_count = Some(
                        meta.participant_count
                            .map(|c| c as usize)
                            .unwrap_or(meta.participants.len()),
                    );
                }
                if participant_count.is_none()
                    && let Ok(Some(bytes)) = live
                        .client
                        .persistence_manager()
                        .backend()
                        .get_group_metadata(&canonical)
                        .await
                    && let Ok(routing) =
                        serde_json::from_slice::<wacore::client::context::GroupRoutingInfo>(&bytes)
                {
                    participant_count = Some(routing.participants.len());
                }
                return Ok(oxidezap_core::ChatInfo {
                    group,
                    jid: canonical,
                    phone: None,
                    about: None,
                    description,
                    is_business: false,
                    ephemeral_expiration,
                    common_groups: Vec::new(),
                    participant_count,
                });
            }

            if chat.is_newsletter() {
                let mut description = chat_entry
                    .as_ref()
                    .and_then(|e| e.channel_info.as_ref())
                    .and_then(|c| c.description.clone());
                if description.is_none()
                    && live.client.is_socket_connected()
                    && let Ok(meta) = live.client.newsletter().get_metadata(&chat).await
                {
                    description = meta.description;
                }
                return Ok(oxidezap_core::ChatInfo {
                    group: None,
                    jid: canonical,
                    phone: None,
                    about: None,
                    description,
                    is_business: false,
                    ephemeral_expiration,
                    common_groups: Vec::new(),
                    participant_count: None,
                });
            }

            // 1:1 contact
            let identity = live.names.identity(&live.client, &chat).await;
            let mut phone = identity
                .contact_jids
                .iter()
                .chain(std::iter::once(&chat))
                .find(|j| j.is_pn())
                .map(|j| format!("+{}", j.user_base()));
            let contact_entry = live.chat_store.contact(&chat).await.ok().flatten();
            let mut is_business = contact_entry
                .as_ref()
                .is_some_and(|c| c.business_name.is_some());
            let mut about = None;
            if live.client.is_socket_connected()
                && let Ok(info_map) = live
                    .client
                    .contacts()
                    .get_user_info(std::slice::from_ref(&chat))
                    .await
                && let Some(info) = info_map.values().next()
            {
                about = info.status.clone().filter(|s| !s.is_empty());
                is_business |= info.is_business;
                if phone.is_none() {
                    phone = info
                        .pn_jid
                        .as_ref()
                        .or_else(|| info.jid.is_pn().then_some(&info.jid))
                        .map(|j| format!("+{}", j.user_base()));
                }
            }

            // Match against current group membership (live participating groups
            // when connected, or cached `GroupRoutingInfo` rosters when offline)
            // rather than historical message authorship so former groups are
            // excluded and quiet shared groups are included.
            let mut contact_keys: std::collections::HashSet<String> = identity
                .contact_jids
                .iter()
                .map(|j| j.to_non_ad_string())
                .collect();
            contact_keys.insert(chat.to_non_ad_string());
            contact_keys.insert(canonical.clone());

            let mut common_groups = Vec::new();
            if live.client.is_socket_connected()
                && let Ok(participating) = live.client.groups().list_participating().await
            {
                for meta in participating {
                    let Ok(routing) = live.client.groups().routing_info(&meta.id).await else {
                        continue;
                    };
                    if roster_contains(&routing, &contact_keys) {
                        let name = meta
                            .subject
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| meta.id.to_string());
                        common_groups.push(oxidezap_core::ChatInfoGroup {
                            jid: meta.id.to_string(),
                            name,
                            participant_count: Some(
                                meta.participant_count
                                    .map(|c| c as usize)
                                    .unwrap_or(routing.participants.len()),
                            ),
                        });
                    }
                }
                common_groups.sort_by(|a, b| a.name.cmp(&b.name));
            } else {
                // Page the whole chat list: capping at the first page
                // across all chat types silently dropped older groups
                // whose rosters are cached.
                let mut after = None;
                loop {
                    let Ok(chats) = live
                        .chat_store
                        .chats_page(oxidezap_chat_store::ChatArchiveFilter::All, after, 500)
                        .await
                    else {
                        break;
                    };
                    let page_is_short = chats.len() < 500;
                    after = chats.last().map(oxidezap_chat_store::ChatCursor::from);
                    for entry in chats.into_iter().filter(|c| c.jid.is_group()) {
                        let g_jid = entry.jid.to_string();
                        let Some(bytes) = live
                            .client
                            .persistence_manager()
                            .backend()
                            .get_group_metadata(&g_jid)
                            .await
                            .ok()
                            .flatten()
                        else {
                            continue;
                        };
                        let Ok(routing) = serde_json::from_slice::<
                            wacore::client::context::GroupRoutingInfo,
                        >(&bytes) else {
                            continue;
                        };
                        if roster_contains(&routing, &contact_keys) {
                            let g_identity = live.names.identity(&live.client, &entry.jid).await;
                            let (name, _) = live
                                .names
                                .resolve(
                                    &live.chat_store,
                                    &entry.jid,
                                    entry.name.as_deref(),
                                    &g_identity,
                                )
                                .await;
                            common_groups.push(oxidezap_core::ChatInfoGroup {
                                jid: g_identity.canonical_jid.clone(),
                                name,
                                participant_count: Some(routing.participants.len()),
                            });
                        }
                    }
                    if page_is_short {
                        break;
                    }
                }
                common_groups.sort_by(|a, b| a.name.cmp(&b.name));
            }

            Ok(oxidezap_core::ChatInfo {
                group: None,
                jid: canonical,
                phone,
                about,
                description: None,
                is_business,
                ephemeral_expiration,
                common_groups,
                participant_count: None,
            })
        })
    }

    /// Ordered list of favorite chat JIDs from App State.
    pub fn list_favorites(&self) -> Task<Result<Vec<String>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .favorites()
                .await
                .map_err(|e| format!("database query failed: {e}"))
        })
    }

    /// All active synced WhatsApp App State labels.
    pub fn list_labels(&self) -> Task<Result<Vec<oxidezap_core::ChatLabel>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            live.chat_store
                .all_labels()
                .await
                .map(|rows| rows.into_iter().map(Into::into).collect())
                .map_err(|e| format!("database query failed: {e}"))
        })
    }
}

pub(super) fn own_address(client: &whatsapp_rust::client::Client, lid: bool) -> Option<Jid> {
    let jid = if lid {
        client.lid().or_else(|| client.pn())
    } else {
        client.pn().or_else(|| client.lid())
    };
    jid.map(|j| j.to_non_ad())
}

async fn own_creator_jid(client: &whatsapp_rust::client::Client, chat: &Jid) -> Option<Jid> {
    let lid = if chat.is_group() {
        client
            .groups()
            .routing_info(chat)
            .await
            .is_ok_and(|r| r.addressing_mode == wacore::types::message::AddressingMode::Lid)
    } else {
        chat.is_lid()
    };
    own_address(client, lid)
}

/// The creator of a stored creation: ours when we sent it, the stored
/// sender otherwise.
async fn creation_creator(
    live: &super::Session,
    chat: &Jid,
    stored: &oxidezap_chat_store::StoredMessage,
) -> Option<Jid> {
    if stored.from_me {
        own_creator_jid(&live.client, chat).await
    } else {
        Some(stored.sender_jid.clone())
    }
}

pub(super) async fn hydrate_pin_senders(
    live: &super::Session,
    pins: &mut [oxidezap_core::PinnedMessage],
) {
    let mine = super::history::own_jids(&live.client);
    for pin in pins {
        if pin.sender_name.is_none() && !pin.sender_jid.is_empty() {
            if mine.iter().any(|own| own == &pin.sender_jid) {
                pin.sender_name = Some("You".to_string());
            } else if let Ok(sender_jid) = pin.sender_jid.parse::<Jid>() {
                pin.sender_name = live.names.known(&live.client, &sender_jid, None).await;
            }
        }
    }
}

/// The stored channel row as a view, for when an edit succeeded but the
/// metadata re-read did not.
fn stored_channel_view(
    channel: &Jid,
    stored: Option<&oxidezap_chat_store::ChatEntry>,
) -> Option<ChannelView> {
    let entry = stored?;
    let info = entry.channel_info.as_ref()?;
    Some(ChannelView {
        jid: channel.to_string(),
        muted: None,
        name: entry.name.clone().unwrap_or_default(),
        description: info.description.clone(),
        subscriber_count: info.subscriber_count,
        picture_url: info.picture_url.clone(),
        role: info.role,
        verified: info.verified,
        invite_code: info.invite_code.clone(),
        following: info.following,
        category: info.category.clone(),
        reaction_codes: None,
    })
}

/// Restore role/count an update reply omits from the stored row, so a
/// full upsert cannot demote an owner or zero the subscriber count.
fn preserve_stored_channel_fields(
    view: &mut ChannelView,
    stored: Option<&oxidezap_chat_store::ChatEntry>,
) {
    let Some(info) = stored.and_then(|entry| entry.channel_info.as_ref()) else {
        return;
    };
    if view.role == oxidezap_core::ChannelRole::Subscriber
        && info.role != oxidezap_core::ChannelRole::Subscriber
    {
        view.role = info.role;
    }
    if view.subscriber_count == 0 {
        view.subscriber_count = info.subscriber_count;
    }
}

/// Fetch `thread_metadata.settings.reaction_codes.value` for a newsletter via MEX.
async fn fetch_channel_reaction_codes(
    client: &whatsapp_rust::Client,
    channel: &Jid,
) -> Option<String> {
    use whatsapp_rust::features::MexRequest;
    use whatsapp_rust::wacore::iq::mex::MexDoc;
    let doc = MexDoc {
        name: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter::NAME,
        id: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter::DOC_ID,
    };
    let req = MexRequest::new_raw(
        doc,
        &[],
        serde_json::json!({
            "input": { "key": channel.to_string(), "type": "JID", "view_role": "GUEST" },
            "fetch_viewer_metadata": true,
            "fetch_full_image": false,
            "fetch_creation_time": false,
            "fetch_pinned_messages": false,
            "fetch_status_metadata": false,
            "fetch_wamo_sub": false,
        }),
    );
    let resp = client.mex().execute(req).await.ok()?;
    let data = resp.data?;
    data.pointer("/xwa2_newsletter/thread_metadata/settings/reaction_codes/value")
        .and_then(|v| v.as_str())
        .map(str::to_owned)
}

/// Decrypt stored `poll_votes` envelopes for `row` and populate
/// `view.tallies`. For `@newsletter` polls, fetches aggregate vote counts
/// and known voters via MEX. Tallies stay `None` when they cannot be
/// read: unavailable must not render as zero votes.
async fn hydrate_poll_tallies(
    live: &super::Session,
    row: &oxidezap_chat_store::StoredMessage,
    view: &mut PollView,
) {
    if row.chat_jid.is_newsletter() {
        // The post by its server id, however old: the latest page is not
        // where an older poll lives. Without a server id, the latest
        // page matched by message id is all there is.
        let post = match row.channel_server_id {
            Some(server_id) => live
                .client
                .newsletter()
                .get_messages(&row.chat_jid, 1, Some(server_id.saturating_add(1)))
                .await
                .ok()
                .and_then(|msgs| msgs.into_iter().find(|m| m.server_id == server_id)),
            None => live
                .client
                .newsletter()
                .get_messages(&row.chat_jid, 50, None)
                .await
                .ok()
                .and_then(|msgs| {
                    msgs.into_iter().find(|m| {
                        m.message_id
                            .as_ref()
                            .is_some_and(|mid| mid.as_str() == row.id.as_str())
                    })
                }),
        };
        let Some(post) = post else {
            return;
        };
        let mut tallies: Vec<PollTallyView> = view
            .options
            .iter()
            .map(|_| PollTallyView {
                count: 0,
                voters: Vec::new(),
                anonymous: Some(0),
            })
            .collect();
        let hashes: Vec<_> = view
            .options
            .iter()
            .map(|name| whatsapp_rust::wacore::poll::compute_option_hash(name))
            .collect();
        for vote in post.votes {
            let Some(idx) = hashes.iter().position(|h| *h == vote.option_hash) else {
                continue;
            };
            let total = u32::try_from(vote.count).unwrap_or(u32::MAX);
            let (voters, anonymous) = if total == 0 {
                (Vec::new(), Some(0))
            } else {
                use base64::{Engine, engine::general_purpose::STANDARD};
                use whatsapp_rust::features::MexRequest;
                use whatsapp_rust::wacore::iq::mex::MexDoc;
                let doc = MexDoc {
                    name: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_poll_voters::NAME,
                    id: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_poll_voters::DOC_ID,
                };
                let req = MexRequest::new_raw(
                    doc,
                    &[],
                    serde_json::json!({
                        "input": {
                            "newsletter_id": row.chat_jid.to_string(),
                            "server_id": post.server_id.to_string(),
                            "vote_hash": STANDARD.encode(vote.option_hash),
                            "limit": 50,
                        }
                    }),
                );
                let fetched = match live.client.mex().execute(req).await {
                    Ok(resp) => super::channels::mex_items(
                        resp,
                        "/xwa2_newsletters_poll_voters/voter_list/edges",
                        "channel poll voters",
                    ),
                    Err(e) => Err(e.to_string()),
                };
                match fetched {
                    Ok(edges) => {
                        let voters: Vec<String> = edges
                            .iter()
                            .filter_map(|edge| {
                                edge.pointer("/node/id")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_owned)
                            })
                            .collect();
                        // A full page may be a prefix: the remainder is
                        // unknown, not anonymous. A short page is the
                        // whole named list, so the remainder is.
                        let anonymous = if edges.len() < 50 {
                            Some(total.saturating_sub(voters.len() as u32))
                        } else {
                            None
                        };
                        (voters, anonymous)
                    }
                    Err(_) => (Vec::new(), None),
                }
            };
            tallies[idx] = PollTallyView {
                count: total,
                voters,
                anonymous,
            };
        }
        view.tallies = Some(tallies);
        return;
    }

    let Ok(votes) = live.chat_store.poll_votes(&row.chat_jid, &row.id).await else {
        return;
    };
    if votes.is_empty() {
        // No stored ballots is a known zero, not an unknown.
        view.tallies = Some(
            view.options
                .iter()
                .map(|_| PollTallyView {
                    count: 0,
                    voters: Vec::new(),
                    anonymous: Some(0),
                })
                .collect(),
        );
        return;
    }
    let Some(meta) = super::convert::poll_hydration_meta_of(std::slice::from_ref(row)).pop() else {
        return;
    };
    if let Some(rows) = meta
        .tallies(
            &live.client,
            &live.chat_store,
            &row.chat_jid,
            &view.options,
            &votes,
        )
        .await
        && rows.len() == view.options.len()
    {
        view.tallies = Some(
            rows.into_iter()
                .map(|voters| PollTallyView {
                    count: voters.len() as u32,
                    voters,
                    anonymous: Some(0),
                })
                .collect(),
        );
    }
}

/// Fetch per-reaction sender lists for a `@newsletter` post via MEX and merge
/// with aggregate reaction totals to distinguish known contacts from anonymous reactors.
async fn channel_reaction_breakdown(
    live: &super::Session,
    chat: &Jid,
    message_id: &str,
) -> Result<MessageReceiptsView, String> {
    use std::collections::HashMap;
    use whatsapp_rust::features::MexRequest;
    use whatsapp_rust::wacore::iq::mex::MexDoc;

    // The stored row first: a numeric message id is not a server sequence
    // number, and treating it as one targets a different post. Only an
    // id with no stored row may be read as a server id directly.
    let stored = live
        .chat_store
        .message(chat, message_id)
        .await
        .map_err(|e| format!("database query failed: {e}"))?;
    let (server_id, stored_msg_id) = match stored {
        Some(stored) => {
            let sid = stored
                .channel_server_id
                .ok_or_else(|| "channel message has no server_id".to_string())?;
            (sid, Some(stored.id))
        }
        None => (
            message_id
                .parse::<u64>()
                .map_err(|_| "channel message not found".to_string())?,
            None,
        ),
    };

    let doc = MexDoc {
        name: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_message_reaction_sender_list::NAME,
        id: whatsapp_rust::wacore::iq::mex_operations::fetch_newsletter_message_reaction_sender_list::DOC_ID,
    };
    let req = MexRequest::new_raw(
        doc,
        &[],
        serde_json::json!({
            "input": {
                "id": chat.to_string(),
                "server_id": server_id.to_string(),
            }
        }),
    );

    // A failed sender lookup is an error: reporting the totals as all
    // anonymous, or nothing at all, both invent a breakdown.
    let resp = live
        .client
        .mex()
        .execute(req)
        .await
        .map_err(|e| format!("reaction breakdown unavailable: {e}"))?;
    let items = super::channels::mex_items(
        resp,
        "/xwa2_newsletters_reaction_sender_list/reactions",
        "reaction breakdown",
    )?;

    let mut reactions = Vec::new();
    let mut known_per_emoji: HashMap<String, u64> = HashMap::new();
    for item in &items {
        let Some(code) = item
            .get("reaction_code")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        else {
            continue;
        };
        let edges = item
            .get("sender_list")
            .and_then(|v| v.get("edges"))
            .and_then(|v| v.as_array());
        for edge in edges.into_iter().flatten() {
            let Some(jid_str) = edge
                .get("node")
                .and_then(|n| n.get("id"))
                .and_then(|v| v.as_str())
            else {
                continue;
            };
            *known_per_emoji.entry(code.to_string()).or_insert(0) += 1;
            let parsed = jid_str.parse::<Jid>().ok();
            let contact = match parsed.as_ref() {
                Some(j) => live.chat_store.contact(j).await.ok().flatten(),
                None => None,
            };
            let is_contact = contact.as_ref().is_some_and(|c| {
                c.full_name.is_some() || c.first_name.is_some() || c.business_name.is_some()
            });
            let mut sender_name = contact.and_then(|c| {
                c.full_name
                    .or(c.first_name)
                    .or(c.push_name)
                    .or(c.business_name)
            });
            if sender_name.is_none()
                && let Some(j) = parsed.as_ref()
            {
                sender_name = live.names.known(&live.client, j, None).await;
            }
            reactions.push(ReactionView {
                target_author: None,
                sender_jid: jid_str.to_string(),
                sender_name,
                is_contact,
                emoji: code.to_string(),
                // The sender list does not say when; the fetch time is
                // not the reaction time.
                timestamp_ms: None,
            });
        }
    }

    // Merge with aggregate counts from stored `count:<N>` rows (or live fetch fallback).
    let mut totals: HashMap<String, (u64, i64)> = HashMap::new();
    if let Some(msg_id) = stored_msg_id.as_deref()
        && let Ok(rows) = live.chat_store.reactions(chat, msg_id).await
    {
        for r in rows {
            if let Some(n) = r.count {
                totals.insert(r.emoji, (n, r.timestamp.timestamp_millis()));
            }
        }
    }
    if totals.is_empty() {
        // No cached counts: the live post is the only source, and its
        // failure must not read as "no reactions".
        let msgs = live
            .client
            .newsletter()
            .get_messages(chat, 1, Some(server_id.saturating_add(1)))
            .await
            .map_err(|e| format!("reaction totals unavailable: {e}"))?;
        let msg = msgs
            .into_iter()
            .find(|m| m.server_id == server_id)
            .ok_or_else(|| "channel message not found".to_string())?;
        let ts = i64::try_from(msg.timestamp)
            .ok()
            .and_then(|s| s.checked_mul(1000))
            .unwrap_or_default();
        for r in msg.reactions {
            if r.count > 0 && !r.code.is_empty() {
                totals.insert(r.code, (r.count, ts));
            }
        }
    }

    for (emoji, (total_count, ts)) in totals {
        let known = known_per_emoji.get(&emoji).copied().unwrap_or(0);
        if total_count > known {
            let anon = total_count - known;
            reactions.push(ReactionView {
                target_author: None,
                sender_jid: format!("anonymous:{anon}"),
                sender_name: Some(format!("{anon} anonymous")),
                is_contact: false,
                emoji,
                timestamp_ms: Some(ts),
            });
        }
    }

    Ok(MessageReceiptsView {
        receipts: Vec::new(),
        reactions,
    })
}

/// A stored row as the poll its creation message describes.
fn poll_view_of(stored: &oxidezap_chat_store::StoredMessage) -> Option<PollView> {
    let proto = stored.message.as_deref()?;
    let creation = poll_creation_of(proto.get_base_message())?;
    Some(PollView {
        id: stored.id.clone(),
        chat_jid: stored.chat_jid.to_string(),
        question: creation.name.clone().unwrap_or_default(),
        options: creation
            .options
            .iter()
            .map(|o| o.option_name.clone().unwrap_or_default())
            .collect(),
        selectable_count: creation.selectable_options_count.unwrap_or(1),
        is_quiz: creation.poll_type == Some(wa::message::PollType::QUIZ),
        tallies: None,
    })
}

/// Whether a roster contains any of `contact_keys`, matching across the
/// LID/PN pair the roster itself carries: a phone-number contact whose
/// LID is not known yet still matches a LID-addressed roster entry, and
/// the reverse.
fn roster_contains(
    routing: &wacore::client::context::GroupRoutingInfo,
    contact_keys: &std::collections::HashSet<String>,
) -> bool {
    routing.participants.iter().any(|participant| {
        contact_keys.contains(&participant.to_non_ad_string())
            || routing
                .phone_jid_for_lid_user(&participant.user)
                .is_some_and(|pn| contact_keys.contains(&pn.to_non_ad_string()))
            || contact_keys.iter().any(|key| {
                key.split('@').next().is_some_and(|user| {
                    routing
                        .lid_user_for_phone_user(user)
                        .is_some_and(|lid| lid.as_str() == participant.user.as_str())
                })
            })
    })
}

fn sticker_cover_thumbnail(webp: &[u8]) -> Result<Vec<u8>, String> {
    let image = crate::media::decode(webp, image::ImageFormat::WebP, image::Limits::default())
        .map_err(|e| format!("cover sticker does not decode: {e}"))?;
    let mut jpeg = Vec::new();
    image
        .thumbnail(252, 252)
        .write_with_encoder(image::codecs::jpeg::JpegEncoder::new(&mut jpeg))
        .map_err(|e| format!("cover thumbnail does not encode: {e}"))?;
    Ok(jpeg)
}

fn is_webp(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP"
}

/// A sticker-pack entry: decodable WebP at the 512×512 WhatsApp draws.
fn validate_sticker_webp(bytes: &[u8]) -> Result<(), String> {
    if bytes.is_empty() {
        return Err("sticker file is empty".to_string());
    }
    if !is_webp(bytes) {
        return Err("not a WebP image".to_string());
    }
    let (width, height) =
        crate::media::dimensions(bytes, image::ImageFormat::WebP, image::Limits::default())
            .map_err(|e| format!("undecodable WebP: {e}"))?;
    if (width, height) != (512, 512) {
        return Err(format!(
            "sticker must be 512x512, this one is {width}x{height}"
        ));
    }
    Ok(())
}

/// One vCard text value, escaped for the field it sits in: backslash,
/// semicolon and comma are structure in `N`/`ORG`, and a raw line break
/// would start a field the sender never wrote.
fn vcard_escape(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            ';' => out.push_str("\\;"),
            ',' => out.push_str("\\,"),
            '\n' | '\r' => out.push_str("\\n"),
            _ => out.push(ch),
        }
    }
    out
}

fn build_vcard(display_name: &str, phone: &str, org: Option<&str>) -> String {
    let waid: String = phone.chars().filter(|c| c.is_ascii_digit()).collect();
    let name = vcard_escape(display_name);
    let mut vcard = format!("BEGIN:VCARD\nVERSION:3.0\nFN:{name}\nN:{name};;;;\n");
    if let Some(org_val) = org.map(str::trim).filter(|s| !s.is_empty()) {
        vcard.push_str(&format!("ORG:{}\n", vcard_escape(org_val)));
    }
    if !waid.is_empty() {
        vcard.push_str(&format!(
            "TEL;type=CELL;type=VOICE;waid={waid}:{}\n",
            vcard_escape(phone)
        ));
    } else {
        vcard.push_str(&format!(
            "TEL;type=CELL;type=VOICE:{}\n",
            vcard_escape(phone)
        ));
    }
    vcard.push_str("END:VCARD");
    vcard
}

#[cfg(test)]
mod status_exclusion_tests {
    use super::*;

    #[test]
    fn reshared_voice_note_uses_fresh_upload_and_preserves_audio_metadata() {
        let mut original = wa::message::AudioMessage::default();
        original.mimetype = Some("audio/ogg; codecs=opus".to_owned());
        original.seconds = Some(7);
        original.ptt = Some(true);
        original.waveform = Some(vec![10, 20, 30]);
        original.direct_path = Some("/old".into());
        original.media_key = Some(vec![1; 32]);
        original.file_enc_sha256 = Some(vec![2; 32]);
        let mut msg = wa::Message::default();
        msg.audio_message = whatsapp_rust::protobuf::MessageField::some(original);
        let media = super::super::media::media_of(&msg, None).unwrap();
        let voice = StatusAudio::from_message(&msg).unwrap();
        assert_eq!(media.media_type, oxidezap_core::MediaType::Audio);
        let mut context = wa::ContextInfo::default();
        context.status_attribution_type =
            Some(wa::context_info::StatusAttributionType::ResharedFromPost);
        let result = voice.message(
            super::super::outgoing::Uploaded {
                url: "https://example.invalid/audio".into(),
                direct_path: "/fresh".into(),
                media_key: vec![3; 32],
                file_enc_sha256: vec![4; 32],
                file_sha256: vec![5; 32],
                file_length: 123,
                media_key_timestamp: 12345,
                streaming_sidecar: None,
            },
            Some(context),
        );
        let audio = result.audio_message.as_option().unwrap();
        assert_eq!(audio.direct_path.as_deref(), Some("/fresh"));
        assert_eq!(audio.media_key.as_deref(), Some([3; 32].as_slice()));
        assert_eq!(audio.mimetype, Some(media.mime_type));
        assert_eq!(audio.seconds, Some(7));
        assert_eq!(audio.ptt, Some(true));
        assert_eq!(audio.waveform.as_deref(), Some([10, 20, 30].as_slice()));
        assert_eq!(
            audio
                .context_info
                .as_option()
                .unwrap()
                .status_attribution_type,
            Some(wa::context_info::StatusAttributionType::ResharedFromPost)
        );
        assert!(!result.image_message.is_set());
    }

    #[test]
    fn status_counts_people_once_across_receipt_states() {
        use oxidezap_chat_store::{MessageStatus::*, ReceiptEntry};
        let receipt = |user: &str, status| ReceiptEntry {
            user_jid: user.parse().unwrap(),
            status,
            timestamp: oxidezap_core::time::now_utc(),
        };
        assert_eq!(
            status_viewers(vec![
                receipt("1@lid", Read),
                receipt("1:3@lid", Played),
                receipt("2@lid", Played),
                receipt("3@lid", Delivered),
            ]),
            2
        );
    }

    /// A persisted star survives the shared-media projection, so the
    /// gallery menu can offer Unstar for an item the timeline never
    /// loaded this session.
    #[test]
    fn a_shared_item_keeps_its_persisted_star() {
        let mut starred = oxidezap_core::ChatMessage::new_incoming(
            "m1".into(),
            "559900000001@s.whatsapp.net".into(),
            String::new(),
        );
        starred.starred = true;
        starred.sender_name = Some("You".into());
        let plain = oxidezap_core::ChatMessage::new_outgoing("m2".into(), String::new());
        let items = shared_media_items(
            vec![starred, plain],
            vec!["image".into(), "image".into()],
            vec![7, 6],
            "559900000001@s.whatsapp.net",
        );
        assert!(items[0].starred);
        assert!(!items[1].starred);
        assert!(!items[0].is_from_me);
        assert_eq!(items[0].sender_name.as_deref(), Some("You"));
        assert!(items[1].is_from_me);
    }

    #[test]
    fn a_roster_matches_a_contact_across_the_lid_pn_pair() {
        let lid: Jid = "111222333444555@lid".parse().unwrap();
        let pn: Jid = "12025550143@s.whatsapp.net".parse().unwrap();
        let mut routing = wacore::client::context::GroupRoutingInfo::new(
            Vec::new(),
            wacore::types::message::AddressingMode::Lid,
        );
        // The mapping a routing lookup learns from the roster itself.
        routing.add_participants([(&lid, Some(&pn))]);
        let by_phone: std::collections::HashSet<String> =
            [pn.to_non_ad_string()].into_iter().collect();
        assert!(roster_contains(&routing, &by_phone));
        let stranger: std::collections::HashSet<String> =
            ["12025550199@s.whatsapp.net".to_string()]
                .into_iter()
                .collect();
        assert!(!roster_contains(&routing, &stranger));
    }

    #[test]
    fn sticker_cover_preserves_the_default_jpeg_encoding() {
        let pixels = image::RgbaImage::from_fn(512, 512, |x, y| {
            image::Rgba([x as u8, y as u8, (x ^ y) as u8, x.wrapping_add(y) as u8])
        });
        let mut webp = std::io::Cursor::new(Vec::new());
        pixels
            .write_to(&mut webp, image::ImageFormat::WebP)
            .unwrap();
        let webp = webp.into_inner();
        validate_sticker_webp(&webp).unwrap();

        let mut expected = std::io::Cursor::new(Vec::new());
        image::load_from_memory(&webp)
            .unwrap()
            .thumbnail(252, 252)
            .write_to(&mut expected, image::ImageFormat::Jpeg)
            .unwrap();
        assert_eq!(
            sticker_cover_thumbnail(&webp).unwrap(),
            expected.into_inner()
        );
        assert!(sticker_cover_thumbnail(&webp[..24]).is_err());
    }

    #[test]
    fn a_sticker_pack_entry_must_be_a_512_webp() {
        assert!(validate_sticker_webp(b"").is_err());
        assert!(validate_sticker_webp(b"\x89PNG\r\n\x1a\nrest").is_err());
        assert!(validate_sticker_webp(b"RIFF\x04\0\0\0WEBPjunk").is_err());
        // A real 512x512 WebP, encoded here so the fixture cannot drift.
        let img = image::RgbaImage::from_pixel(512, 512, image::Rgba([0, 0, 0, 0]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        img.write_to(&mut bytes, image::ImageFormat::WebP).unwrap();
        assert!(validate_sticker_webp(bytes.get_ref()).is_ok());
        let small = image::RgbaImage::from_pixel(64, 64, image::Rgba([0, 0, 0, 0]));
        let mut bytes = std::io::Cursor::new(Vec::new());
        small
            .write_to(&mut bytes, image::ImageFormat::WebP)
            .unwrap();
        assert!(validate_sticker_webp(bytes.get_ref()).is_err());
    }

    #[test]
    fn vcard_fields_escape_their_structure() {
        let vcard = build_vcard("Doe; Jane, Dr.", "+1 555", Some("Acme\\Inc\nWest"));
        assert!(vcard.contains("FN:Doe\\; Jane\\, Dr."), "{vcard}");
        assert!(vcard.contains("N:Doe\\; Jane\\, Dr.;;;;"), "{vcard}");
        assert!(vcard.contains("ORG:Acme\\\\Inc\\nWest"), "{vcard}");
        assert_eq!(vcard.lines().count(), 7, "{vcard}");
    }

    #[tokio::test]
    async fn excludes_by_lid_without_resolving_lid_addresses() {
        let excluded = Jid::lid("10000000001");
        let allowed = Jid::lid("10000000002");
        let book = vec![Jid::lid_device("10000000001", 1), allowed.clone()];
        let audience = status_exclusion_audience(book, vec![excluded], |_| async {
            panic!("a LID audience does not require a lookup")
        })
        .await
        .unwrap();
        assert_eq!(audience, vec![allowed]);
    }

    /// The lookup floor is the parser's floor: seven digits reach WhatsApp,
    /// six are not a number. A click-to-chat link carrying the shortest
    /// accepted number must not fail here for the length the parser let by.
    #[test]
    fn the_lookup_floor_matches_the_link_parser_floor() {
        assert_eq!(contact_check_digits("+1 234-567").unwrap(), "1234567");
        assert!(contact_check_digits("123456").is_err());
        assert!(contact_check_digits("").is_err());
        assert_eq!(
            oxidezap_core::MIN_PHONE_DIGITS,
            7,
            "pinned where both sides read it"
        );
    }

    #[tokio::test]
    async fn passes_the_checked_lids_to_delivery() {
        let blocked_phone = Jid::pn("15550000001");
        let allowed_phone = Jid::pn("15550000002");
        let blocked = Jid::lid("10000000001");
        let allowed = Jid::lid("10000000002");
        let book = vec![blocked_phone.clone(), allowed_phone];
        let audience = status_exclusion_audience(book, vec![blocked.clone()], |phone| {
            std::future::ready(Ok(if phone == blocked_phone {
                blocked.clone()
            } else {
                allowed.clone()
            }))
        })
        .await
        .unwrap();
        assert_eq!(audience, vec![allowed]);
    }
}
