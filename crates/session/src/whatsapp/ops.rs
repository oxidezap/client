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

    /// Create a poll. Returns the server-assigned message id and timestamp.
    pub fn create_poll(
        &self,
        to: String,
        question: String,
        options: Vec<String>,
        selectable_count: u32,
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
            let created = live
                .client
                .polls()
                .create(&chat, &question, &options, selectable_count.max(1))
                .await
                .map_err(|e| e.to_string())?;
            let result = created.send_result();
            Ok((
                result.message_id.to_string(),
                whatsapp_rust::wacore::time::now_millis(),
            ))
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
            // Outgoing direct history rows can have an empty sender. The
            // poll's creator is us, not the default JID hydrated from that
            // empty column; encryption and the vote key both need our real
            // identity in the chat's addressing namespace.
            let creator = if stored.from_me && !chat.is_group() {
                if chat.is_lid() {
                    live.client.lid().or_else(|| live.client.pn())
                } else {
                    live.client.pn()
                }
                .ok_or_else(|| "account JID unavailable for poll vote".to_string())?
            } else {
                stored.sender_jid.clone()
            };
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
            let result = live
                .client
                .polls()
                .vote_raw(&chat, &poll_id, &creator, &secret, &names)
                .await
                .map_err(|e| e.to_string())?;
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
                polls.extend(
                    rows.into_iter()
                        .filter_map(poll_view_of)
                        .take(limit - polls.len()),
                );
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
            Ok(stored.and_then(poll_view_of))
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
                Ok(_) => Ok((
                    msg_id.into_string(),
                    whatsapp_rust::wacore::time::now_millis(),
                )),
                Err(e) => {
                    super::mark_send_failed(&live.chat_store, &chat, msg_id.as_str());
                    Err(e.to_string())
                }
            }
        })
    }

    /// Publish a text status broadcast.
    pub fn send_status(
        &self,
        text: String,
        recipients: Vec<String>,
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
            body.background_argb = Some(0xFF1E_6E4F);
            body.font = Some(wa::message::extended_text_message::FontType::System);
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
            live.client
                .profile()
                .set_profile_picture(data)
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
            let entries = live
                .chat_store
                .contacts(query, limit.clamp(1, 200))
                .await
                .map_err(|e| format!("loading contacts failed: {e}"))?;
            Ok(entries.into_iter().map(contact_view_of).collect())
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
            let view = super::channels::channel_view_of(meta, following);
            if following {
                live.chat_store
                    .upsert_channel_metadata(vec![super::channels::store_tuple(&view)])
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
        limit: Option<u32>,
    ) -> Task<Result<Vec<ChannelView>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            super::channels::discover_channels(&live.client, query, view, limit).await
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
            let meta = live
                .client
                .newsletter()
                .join(&channel)
                .await
                .map_err(|e| e.to_string())?;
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

    /// Create a new channel owned by this account.
    pub fn create_channel(
        &self,
        name: String,
        description: Option<String>,
    ) -> Task<Result<ChannelView, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let meta = live
                .client
                .newsletter()
                .create(&name, description.as_deref())
                .await
                .map_err(|e| e.to_string())?;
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

    /// Mute or unmute updates (`MUTE_ADMIN_ACTIVITY`) for a channel.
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
            let request = whatsapp_rust::features::MediaReuploadRequest {
                target: whatsapp_rust::MessageRef::new(
                    &chat,
                    whatsapp_rust::MessageId::new(&message_id).map_err(|e| e.to_string())?,
                    participant.as_ref(),
                    from_me,
                )
                .map_err(|e| e.to_string())?,
                media_key: downloadable
                    .media_key
                    .as_slice()
                    .try_into()
                    .map_err(|_| "media key must contain 32 bytes".to_string())?,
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
    /// the row is where the reader jumps to.
    pub fn list_starred(
        &self,
        limit: i64,
    ) -> Task<Result<Vec<(String, oxidezap_core::ChatMessage)>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let rows = live
                .chat_store
                .starred_messages(limit.clamp(1, 200))
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let chats: Vec<String> = rows.iter().map(|s| s.chat_jid.to_string()).collect();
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
            Ok(chats.into_iter().zip(messages).collect())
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
            if let Some(oldest) = oldest {
                let from_me = oldest.from_me;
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
                        &oldest.id,
                        from_me,
                        oldest.timestamp.timestamp_millis(),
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
            for stored in rows {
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
            Ok(chats.into_iter().zip(messages).collect())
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
    pub fn get_starred_messages(
        &self,
        chat_jid: Option<String>,
        limit: u32,
    ) -> Task<Result<Vec<oxidezap_core::ChatMessage>, String>> {
        let session = self.session.clone();
        self.exec.spawn(async move {
            let Some(live) = session.lock().await.clone() else {
                return Err("no session yet".to_string());
            };
            let limit = i64::from(limit.clamp(1, 200));
            let rows = match chat_jid {
                Some(jid_str) => {
                    let chat: Jid = jid_str
                        .parse()
                        .map_err(|_| "not a chat address".to_string())?;
                    let canonical = live
                        .names
                        .chat_key(&live.client, &chat)
                        .await
                        .unwrap_or_else(|| chat.to_non_ad_string());
                    live.chat_store
                        .starred_messages_in_chat(&canonical, limit)
                        .await
                }
                None => live.chat_store.starred_messages(limit).await,
            }
            .map_err(|e| format!("database query failed: {e}"))?;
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
            Ok(messages)
        })
    }

    /// Shared media, documents, or link messages in a conversation, newest first.
    pub fn get_shared_media(
        &self,
        chat_jid: String,
        tab: oxidezap_core::SharedMediaTab,
        before_ms: Option<i64>,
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
            let mut rows = live
                .chat_store
                .shared_media(&canonical, tab.into(), before_ms, i64::from(limit) + 1)
                .await
                .map_err(|e| format!("database query failed: {e}"))?;
            let has_more = rows.len() > limit as usize;
            rows.truncate(limit as usize);
            let kinds: Vec<String> = rows.iter().map(|r| r.kind.as_str().to_owned()).collect();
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
            let items = messages
                .into_iter()
                .zip(kinds)
                .map(|(msg, kind)| {
                    let links = oxidezap_core::find_message_links(&msg.content)
                        .into_iter()
                        .map(|span| span.target)
                        .collect();
                    let sender_name = if msg.is_from_me {
                        Some("You".to_string())
                    } else {
                        msg.sender_name
                    };
                    oxidezap_core::SharedMediaItem {
                        message_id: msg.id,
                        chat_jid: canonical.clone(),
                        sender_name,
                        timestamp_ms: msg.timestamp.timestamp_millis(),
                        kind,
                        text: msg.content,
                        links,
                        media: msg.media,
                    }
                })
                .collect();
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
                let mut participant_count = None;
                if live.client.is_socket_connected()
                    && let Ok(meta) = live.client.groups().fetch_metadata(&chat).await
                {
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

            let common_entries = live
                .chat_store
                .common_groups(&canonical)
                .await
                .unwrap_or_default();
            let mut common_groups = Vec::with_capacity(common_entries.len());
            for entry in common_entries {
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
                let participant_count = live
                    .client
                    .persistence_manager()
                    .backend()
                    .get_group_metadata(&g_identity.canonical_jid)
                    .await
                    .ok()
                    .flatten()
                    .and_then(|bytes| {
                        serde_json::from_slice::<wacore::client::context::GroupRoutingInfo>(&bytes)
                            .ok()
                    })
                    .map(|routing| routing.participants.len());
                common_groups.push(oxidezap_core::ChatInfoGroup {
                    jid: g_identity.canonical_jid.clone(),
                    name,
                    participant_count,
                });
            }

            Ok(oxidezap_core::ChatInfo {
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

/// A stored row as the poll its creation message describes.
fn poll_view_of(stored: oxidezap_chat_store::StoredMessage) -> Option<PollView> {
    let proto = stored.message.as_deref()?;
    let creation = poll_creation_of(proto.get_base_message())?;
    Some(PollView {
        id: stored.id,
        chat_jid: stored.chat_jid.to_string(),
        question: creation.name.clone().unwrap_or_default(),
        options: creation
            .options
            .iter()
            .map(|o| o.option_name.clone().unwrap_or_default())
            .collect(),
        selectable_count: creation.selectable_options_count.unwrap_or(1),
    })
}

#[cfg(test)]
mod status_exclusion_tests {
    use super::*;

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
