//! WhatsApp Channels (Newsletters): metadata conversion, MEX directory
//! discovery, post conversion/persistence, and rate-limited initial backfill.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use log::{debug, warn};
use oxidezap_chat_store::{ChatStore, StoredChannelPost};
use oxidezap_core::{ChannelInfo, ChannelRole, ChatMessage, MessageStatus};
use serde_json::json;
use wacore::iq::mex::MexDoc;
use whatsapp_rust::Client;
use whatsapp_rust::features::{
    MexRequest, NewsletterMetadata, NewsletterRole, NewsletterVerification,
};
use whatsapp_rust::wacore_binary::jid::Jid;

use super::ops::ChannelView;

/// Persisted MEX query IDs matching WhatsApp's channel directory endpoints
/// (observed in `thrum/core/whatsmeow/newsletter.go`).
const QUERY_RECOMMENDED_NEWSLETTERS: MexDoc = MexDoc {
    name: "RecommendedNewsletters",
    id: "7263823273662354",
};
const QUERY_NEWSLETTERS_DIRECTORY: MexDoc = MexDoc {
    name: "NewslettersDirectoryList",
    id: "6190824427689257",
};
const QUERY_NEWSLETTERS_DIRECTORY_SEARCH: MexDoc = MexDoc {
    name: wacore::iq::mex_operations::fetch_newsletter_directory_search_results::NAME,
    id: wacore::iq::mex_operations::fetch_newsletter_directory_search_results::DOC_ID,
};

/// Minimum stored post count before a channel is considered hydrated during
/// background backfill.
pub(super) const BACKFILL_THRESHOLD: usize = 20;
/// Number of recent posts requested per channel during background backfill.
pub(super) const BACKFILL_COUNT: u32 = 25;
/// Maximum concurrent backfill fetches during startup sync.
const MAX_BACKFILL_CONCURRENCY: usize = 2;
/// Pause between backfill batches to avoid triggering WhatsApp IQ throttling.
const BACKFILL_BATCH_DELAY: Duration = Duration::from_millis(600);
/// Widest directory page any discovery branch asks for; a view search
/// examines this many candidates however few matches it returns.
const DIRECTORY_PAGE_MAX: u32 = 50;

pub(super) fn role_of(role: Option<&NewsletterRole>) -> ChannelRole {
    match role {
        Some(NewsletterRole::Owner) => ChannelRole::Owner,
        Some(NewsletterRole::Admin) => ChannelRole::Admin,
        Some(NewsletterRole::Guest) => ChannelRole::Guest,
        Some(NewsletterRole::Subscriber) | None | Some(_) => ChannelRole::Subscriber,
    }
}

pub(super) fn is_verified(verification: &NewsletterVerification) -> bool {
    matches!(verification, NewsletterVerification::Verified)
}

pub(super) fn channel_info_of(meta: &NewsletterMetadata, following: bool) -> ChannelInfo {
    ChannelInfo {
        role: role_of(meta.role.as_ref()),
        verified: is_verified(&meta.verification),
        subscriber_count: meta.subscriber_count,
        description: meta.description.clone(),
        invite_code: meta.invite_code.clone(),
        picture_url: meta.picture_url.clone(),
        following,
        category: None,
    }
}

pub(super) fn channel_view_of(meta: NewsletterMetadata, following: bool) -> ChannelView {
    let info = channel_info_of(&meta, following);
    ChannelView {
        jid: meta.jid.to_string(),
        muted: meta.muted,
        name: meta.name,
        description: meta.description,
        subscriber_count: meta.subscriber_count,
        picture_url: meta.picture_url,
        role: info.role,
        verified: info.verified,
        invite_code: info.invite_code,
        following,
        category: info.category,
        reaction_codes: None,
    }
}

/// Convert a [`ChannelView`] into an [`oxidezap_core::Chat`] for IPC channel
/// discovery, invite-lookup, and creation responses.
pub fn channel_view_to_chat(view: ChannelView) -> oxidezap_core::Chat {
    view.into_chat()
}

/// Convert a `ChannelView` into the `(jid, name, muted, ChannelInfo)` tuple
/// stored in `oxidezap-chat-store`.
pub(super) fn store_tuple(view: &ChannelView) -> (String, String, Option<bool>, ChannelInfo) {
    (
        view.jid.clone(),
        view.name.clone(),
        view.muted,
        ChannelInfo {
            role: view.role,
            verified: view.verified,
            subscriber_count: view.subscriber_count,
            description: view.description.clone(),
            invite_code: view.invite_code.clone(),
            picture_url: view.picture_url.clone(),
            following: view.following,
            category: view.category.clone(),
        },
    )
}

/// Extract an invite code from either a raw code or a `whatsapp.com/channel/<code>` URL.
pub(super) fn extract_invite_code(raw: &str) -> String {
    let trimmed = raw.trim().trim_end_matches('/');
    if let Some(pos) = trimmed.rfind("whatsapp.com/channel/") {
        let after = &trimmed[pos + "whatsapp.com/channel/".len()..];
        after
            .split(['?', '#', '/'])
            .next()
            .unwrap_or(after)
            .to_string()
    } else {
        trimmed.to_string()
    }
}

/// Whether a discovery query names one channel by invite link or raw code
/// rather than searching by text. A long spaceless token counts: it may be
/// a code, and callers still text-search when resolution finds nothing.
fn looks_like_invite(query: &str) -> bool {
    query.contains("whatsapp.com/channel/") || (query.len() >= 16 && !query.contains(' '))
}

/// Seed every subscribed (followed + owned/admin) channel into the chat store
/// and return the enriched views.
pub(super) async fn sync_subscribed_channels(
    client: &Client,
    chat_store: &ChatStore,
) -> Result<Vec<ChannelView>, String> {
    let mute_snapshot = chat_store
        .channel_mute_snapshot()
        .await
        .map_err(|e| e.to_string())?;
    // Follow decisions made while the list (and the enrichment reads
    // below) are in flight are newer than this response; the checked
    // applies preserve them instead of undoing a follow/unfollow.
    let follow_snapshot = chat_store
        .channel_follow_snapshot()
        .await
        .map_err(|e| e.to_string())?;
    let subscribed = client
        .newsletter()
        .list_subscribed()
        .await
        .map_err(|e| e.to_string())?;
    chat_store
        .apply_channel_mute_metadata(
            subscribed
                .iter()
                .filter_map(|meta| meta.muted.map(|muted| (meta.jid.to_string(), muted)))
                .collect(),
            mute_snapshot,
        )
        .map_err(|e| e.to_string())?;
    let subscribed_jids: Vec<String> = subscribed.iter().map(|m| m.jid.to_string()).collect();
    chat_store
        .apply_subscribed_channels(subscribed_jids, follow_snapshot.clone())
        .map_err(|e| e.to_string())?;
    let mut views: Vec<ChannelView> = subscribed
        .into_iter()
        .map(|meta| channel_view_of(meta, true))
        .collect();
    // `list_subscribed()` omits `subscriber_count` and `picture_url` for many
    // channels; enrich any incomplete entries via `get_metadata(&jid)`.
    for view in &mut views {
        if (view.subscriber_count == 0 || view.picture_url.is_none())
            && let Ok(jid) = view.jid.parse::<Jid>()
            && let Ok(meta) = client.newsletter().get_metadata(&jid).await
        {
            if meta.subscriber_count > 0 {
                view.subscriber_count = meta.subscriber_count;
            }
            if let Some(url) = meta.picture_url.filter(|u| !u.is_empty()) {
                view.picture_url = Some(if url.starts_with('/') {
                    format!("https://pps.whatsapp.net{url}")
                } else {
                    url
                });
            }
            if view.description.is_none() {
                view.description = meta.description;
            }
            if view.invite_code.is_none() {
                view.invite_code = meta.invite_code;
            }
            if is_verified(&meta.verification) {
                view.verified = true;
            }
        }
    }
    let metadata_writes: Vec<_> = views.iter().map(store_tuple).collect();
    chat_store
        .apply_channel_metadata(metadata_writes, follow_snapshot)
        .map_err(|e| e.to_string())?;
    chat_store.flush().await.map_err(|e| e.to_string())?;
    Ok(views)
}

/// Gently backfill up to `BACKFILL_COUNT` recent posts for each followed/owned
/// channel that currently has fewer than `BACKFILL_THRESHOLD` stored posts.
pub(super) async fn backfill_channels_gentle(client: Arc<Client>, chat_store: Arc<ChatStore>) {
    // Give the socket a moment to settle after connecting so initial sync
    // isn't competing with channel history fetches.
    oxidezap_platform::sleep(Duration::from_secs(2)).await;

    let views = match sync_subscribed_channels(&client, &chat_store).await {
        Ok(views) => views,
        Err(err) => {
            debug!("channel backfill: failed to list subscribed channels: {err}");
            return;
        }
    };

    let mut needed = Vec::new();
    for view in views {
        match chat_store
            .channel_post_count_and_oldest_server_id(&view.jid)
            .await
        {
            Ok((count, _)) if count < BACKFILL_THRESHOLD => needed.push(view.jid),
            Ok(_) => {}
            Err(err) => debug!(
                "channel backfill: post count check failed for {}: {err}",
                view.jid
            ),
        }
    }

    for chunk in needed.chunks(MAX_BACKFILL_CONCURRENCY) {
        if !client.is_socket_connected() {
            debug!("channel backfill: disconnected, pausing");
            return;
        }
        let mut futures = Vec::with_capacity(chunk.len());
        for jid in chunk {
            let client = Arc::clone(&client);
            let chat_store = Arc::clone(&chat_store);
            let jid = jid.clone();
            futures.push(async move {
                if let Err(err) = fetch_and_store_channel_messages(
                    &client,
                    &chat_store,
                    &jid,
                    BACKFILL_COUNT,
                    None,
                )
                .await
                {
                    warn!("channel backfill: failed for {jid}: {err}");
                }
            });
        }
        futures_util::future::join_all(futures).await;
        oxidezap_platform::sleep(BACKFILL_BATCH_DELAY).await;
    }
}

/// Fetch a page of messages from a channel, persist them in `chat_store`, and
/// return the materialized `ChatMessage` rows.
pub(super) async fn fetch_and_store_channel_messages(
    client: &Client,
    chat_store: &ChatStore,
    channel_jid: &str,
    count: u32,
    before_server_id: Option<u64>,
) -> Result<Vec<ChatMessage>, String> {
    let jid: Jid = channel_jid
        .parse()
        .map_err(|_| "not a channel address".to_string())?;
    let clamped = count.clamp(1, 50);
    let raw_messages = client
        .newsletter()
        .get_messages(&jid, clamped, before_server_id)
        .await
        .map_err(|e| e.to_string())?;

    // Best-effort live update subscription and own add-ons (reactions/votes).
    let _ = client.newsletter().subscribe_live_updates(&jid).await;
    let _ = client.newsletter().get_my_addons(&jid, 50).await;

    let mut stored_posts = Vec::with_capacity(raw_messages.len());
    let mut out_messages = Vec::with_capacity(raw_messages.len());

    for msg in raw_messages {
        let message_id = msg
            .message_id
            .as_ref()
            .map(ToString::to_string)
            .unwrap_or_else(|| format!("ch-{}", msg.server_id));
        let timestamp_ms = i64::try_from(msg.timestamp)
            .ok()
            .and_then(|s| s.checked_mul(1000))
            .unwrap_or(0);
        let revoked = msg.edit == wacore::types::message::EditAttribute::AdminRevoke;
        let edited_at_ms = msg
            .last_edit_timestamp_ms
            .and_then(|v| i64::try_from(v).ok());

        let (kind, text, proto) = if revoked {
            ("text".to_string(), None, None)
        } else if let Some(wa_msg) = msg.message.as_ref() {
            let base = oxidezap_chat_store::normalized_message(wa_msg);
            let kind = oxidezap_chat_store::message_kind(base).to_string();
            let text = base
                .conversation
                .clone()
                .or_else(|| {
                    base.extended_text_message
                        .as_option()
                        .and_then(|m| m.text.clone())
                })
                .or_else(|| {
                    base.image_message
                        .as_option()
                        .and_then(|m| m.caption.clone())
                })
                .or_else(|| {
                    base.video_message
                        .as_option()
                        .and_then(|m| m.caption.clone())
                })
                .or_else(|| {
                    base.document_message
                        .as_option()
                        .and_then(|m| m.caption.clone())
                });
            (kind, text, Some(Box::new(wa_msg.clone())))
        } else {
            ("text".to_string(), None, None)
        };

        let stored_reactions: Vec<(String, u64)> = msg
            .reactions
            .iter()
            .filter(|r| r.count > 0 && !r.code.is_empty())
            .map(|r| (r.code.clone(), r.count))
            .collect();
        let reactions = stored_reactions
            .iter()
            .map(|(code, count)| (code.clone(), vec![format!("count:{count}")]))
            .collect();

        stored_posts.push(StoredChannelPost {
            message_id: message_id.clone(),
            server_id: msg.server_id,
            timestamp_ms,
            is_from_me: msg.is_sender,
            kind: kind.clone(),
            text: text.clone(),
            proto: proto.clone(),
            views_count: msg.views_count,
            revoked,
            edited_at_ms,
            reactions: stored_reactions,
        });

        // One conversion for a post however it arrived: building the row
        // the store would hold and reading it back through
        // `stored_to_chat_message` is what keeps album links, sticker-pack
        // metadata and every other projection identical before and after
        // a reload, instead of a second hand-rolled copy drifting.
        let mut converted =
            super::convert::stored_to_chat_message(oxidezap_chat_store::StoredMessage {
                group_membership: None,
                chat_jid: jid.clone(),
                id: message_id,
                sender_jid: jid.clone(),
                from_me: msg.is_sender,
                timestamp: wacore::Timestamp::from_millis(timestamp_ms)
                    .map(oxidezap_core::time::from_sdk)
                    .unwrap_or_else(oxidezap_core::time::now_utc),
                kind: oxidezap_chat_store::MessageKind::from_db(kind),
                text,
                message: proto,
                status: oxidezap_chat_store::MessageStatus::Read,
                starred: false,
                edited_at: edited_at_ms.and_then(|ms| {
                    wacore::Timestamp::from_millis(ms).map(oxidezap_core::time::from_sdk)
                }),
                revoked,
                local_revoke_placeholder: false,
                received_as_shared_history: false,
                unread_backfill: false,
                seq: 0,
                channel_server_id: Some(msg.server_id),
                views_count: msg.views_count,
                pinned_until_ms: None,
            });
        converted.reactions = reactions;
        converted.is_read = true;
        converted.status = MessageStatus::Read;
        out_messages.push(converted);
    }

    if !stored_posts.is_empty() {
        let should_persist = chat_store
            .chat(&jid)
            .await
            .ok()
            .flatten()
            .and_then(|entry| entry.channel_info)
            .is_some_and(|info| {
                info.following
                    || matches!(
                        info.role,
                        oxidezap_core::ChannelRole::Owner | oxidezap_core::ChannelRole::Admin
                    )
            });
        if should_persist {
            chat_store
                .store_channel_messages(channel_jid.to_owned(), stored_posts)
                .map_err(|e| e.to_string())?;
            chat_store.flush().await.map_err(|e| e.to_string())?;
        }
    }

    out_messages.sort_by(|a, b| a.timestamp.cmp(&b.timestamp).then_with(|| a.id.cmp(&b.id)));
    Ok(out_messages)
}

/// A MEX reply's data, or why it is not one. Transport success is not
/// confirmation: GraphQL errors and a missing/null payload are failures,
/// and treating them as empty results is how a refused request looked
/// like "nothing there" across every MEX caller.
pub(super) fn mex_data(
    resp: wacore::iq::mex::MexResponse,
    what: &str,
) -> Result<serde_json::Value, String> {
    if let Some(errors) = resp.errors.filter(|e| !e.is_empty()) {
        return Err(format!("{what} rejected: {errors:?}"));
    }
    resp.data
        .filter(|data| !data.is_null())
        .ok_or_else(|| format!("{what} returned no data"))
}

/// The array at `pointer` in a MEX reply, confirmed present. An empty
/// array is a real answer; a missing one is a failed lookup.
pub(super) fn mex_items(
    resp: wacore::iq::mex::MexResponse,
    pointer: &str,
    what: &str,
) -> Result<Vec<serde_json::Value>, String> {
    mex_data(resp, what)?
        .pointer(pointer)
        .and_then(|v| v.as_array())
        .cloned()
        .ok_or_else(|| format!("{what} returned no result list"))
}

/// Whether a directory entry matches a search typed against one view.
fn channel_matches_query(view: &ChannelView, query: &str) -> bool {
    let needle = query.to_lowercase();
    view.name.to_lowercase().contains(&needle)
        || view
            .description
            .as_deref()
            .is_some_and(|d| d.to_lowercase().contains(&needle))
}

/// The matches a query makes inside one fetched view, capped at `limit`.
/// The cap applies after filtering, so a match ranked below non-matches
/// still fills it. An invite query matches the entry carrying its code or
/// the entry direct resolution named — directory entries do not always
/// carry a code — and that entry leads, as a pasted link names one channel
/// while the text fallback may match many. An invite resolving outside
/// the view matches nothing here: the view stays a filter, not a hint.
fn select_view_matches(
    views: Vec<ChannelView>,
    query: &str,
    invite_code: Option<&str>,
    resolved_jid: Option<&str>,
    limit: usize,
) -> Vec<ChannelView> {
    let mut invite_matches = Vec::new();
    let mut text_matches = Vec::new();
    for channel in views {
        let is_invite_match = invite_code
            .is_some_and(|code| channel.invite_code.as_deref() == Some(code))
            || resolved_jid.is_some_and(|jid| channel.jid == jid);
        if is_invite_match {
            invite_matches.push(channel);
        } else if channel_matches_query(&channel, query) {
            text_matches.push(channel);
        }
    }
    invite_matches.extend(text_matches);
    invite_matches.truncate(limit);
    invite_matches
}

/// One directory view's entries, confirmed or an error.
async fn fetch_directory_view(
    client: &Client,
    api_view: &str,
    label: &str,
    fetch_limit: u32,
    country_code: Option<&str>,
    followed: &HashSet<String>,
) -> Result<Vec<ChannelView>, String> {
    let countries: Vec<String> = match country_code.map(str::trim).filter(|s| !s.is_empty()) {
        Some(code) => vec![code.to_uppercase()],
        None => vec![
            "US".into(),
            "GB".into(),
            "NG".into(),
            "IN".into(),
            "BR".into(),
        ],
    };
    let dir_req = MexRequest::new_raw(
        QUERY_NEWSLETTERS_DIRECTORY,
        &[],
        json!({
            "input": {
                "view": api_view,
                "limit": fetch_limit,
                "filters": {
                    "country_codes": countries,
                }
            }
        }),
    );
    let resp = client
        .mex()
        .execute(dir_req)
        .await
        .map_err(|e| e.to_string())?;
    let items = mex_items(
        resp,
        "/xwa2_newsletters_directory_list/result",
        "channel directory",
    )?;
    Ok(items
        .iter()
        .filter_map(|item| parse_mex_channel(item, followed, label))
        .collect())
}

/// Discover recommended/directory channels via WhatsApp MEX GraphQL queries,
/// plus optional direct invite-link/code lookup when `query` looks like one.
pub(super) async fn discover_channels(
    client: &Client,
    query: Option<String>,
    view: Option<String>,
    country_code: Option<String>,
    limit: Option<u32>,
) -> Result<Vec<ChannelView>, String> {
    let followed: HashSet<String> = client
        .newsletter()
        .list_subscribed()
        .await
        .unwrap_or_default()
        .into_iter()
        .map(|m| m.jid.to_string())
        .collect();

    let mut out: Vec<ChannelView> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let fetch_limit = limit.unwrap_or(25).clamp(1, DIRECTORY_PAGE_MAX);

    let mut push_view = |mut v: ChannelView, category: &str| {
        if !seen.insert(v.jid.clone()) {
            return;
        }
        v.following = followed.contains(&v.jid);
        if v.category.is_none() {
            v.category = Some(category.to_string());
        }
        out.push(v);
    };

    let mut any_succeeded = false;
    let mut last_error: Option<String> = None;
    let query = query.as_deref().map(str::trim).filter(|s| !s.is_empty());
    let view = view.as_deref().map(str::trim).filter(|s| !s.is_empty());

    if let (Some(q), Some(v)) = (query, view) {
        // A query against a named view searches that view: the directory
        // search endpoint has no view input, so the view is fetched and
        // filtered here rather than silently searching everything. The
        // widest page is fetched because `limit` caps matches returned,
        // not candidates examined; the list request carries no cursor to
        // page further, so a match below that page stays unfound.
        match fetch_directory_view(
            client,
            &v.to_uppercase(),
            v,
            DIRECTORY_PAGE_MAX,
            country_code.as_deref(),
            &followed,
        )
        .await
        {
            Ok(views) => {
                any_succeeded = true;
                // An invite link keeps resolving with a view selected,
                // but only into that view. Resolution is skipped when an
                // entry already carries the code, and a failed one falls
                // back to the text filter, as in the viewless branch.
                let (invite_code, resolved_jid) = if looks_like_invite(q) {
                    let code = extract_invite_code(q);
                    let carried = views
                        .iter()
                        .any(|channel| channel.invite_code.as_deref() == Some(code.as_str()));
                    let resolved = if carried {
                        None
                    } else {
                        client
                            .newsletter()
                            .get_metadata_by_invite(&code)
                            .await
                            .ok()
                            .map(|meta| meta.jid.to_string())
                    };
                    (Some(code), resolved)
                } else {
                    (None, None)
                };
                for channel in select_view_matches(
                    views,
                    q,
                    invite_code.as_deref(),
                    resolved_jid.as_deref(),
                    fetch_limit as usize,
                ) {
                    push_view(channel, v);
                }
            }
            Err(err) => last_error = Some(err),
        }
    } else if let Some(q) = query {
        // 1. Direct invite URL/code resolution when query looks like one.
        if looks_like_invite(q) {
            let code = extract_invite_code(q);
            match client.newsletter().get_metadata_by_invite(&code).await {
                Ok(meta) => {
                    any_succeeded = true;
                    let is_following = followed.contains(&meta.jid.to_string());
                    push_view(channel_view_of(meta, is_following), "Explore channels");
                }
                Err(err) => {
                    last_error = Some(err.to_string());
                }
            }
        }

        // 2. Server-side directory search query.
        let search_req = MexRequest::new_raw(
            QUERY_NEWSLETTERS_DIRECTORY_SEARCH,
            &[],
            json!({
                "fetch_status_metadata": false,
                "input": {
                    "search_text": q,
                    "limit": fetch_limit,
                }
            }),
        );
        match client.mex().execute(search_req).await {
            Ok(resp) => match mex_items(
                resp,
                "/xwa2_newsletters_directory_search/result",
                "channel search",
            ) {
                Ok(items) => {
                    any_succeeded = true;
                    for item in &items {
                        if let Some(view) = parse_mex_channel(item, &followed, "Search") {
                            push_view(view, "Search");
                        }
                    }
                }
                Err(err) => last_error = Some(err),
            },
            Err(err) => {
                last_error = Some(err.to_string());
            }
        }
    } else {
        // 1. Recommended newsletters query.
        let rec_req = MexRequest::new_raw(
            QUERY_RECOMMENDED_NEWSLETTERS,
            &[],
            json!({
                "input": {
                    "limit": fetch_limit,
                    "country_codes": ["US", "GB", "NG", "IN", "BR"],
                }
            }),
        );
        match client.mex().execute(rec_req).await {
            Ok(resp) => match mex_items(resp, "/xwa2_newsletters_recommended", "channel discovery")
            {
                Ok(items) => {
                    any_succeeded = true;
                    for item in &items {
                        if let Some(view) = parse_mex_channel(item, &followed, "Recommended") {
                            push_view(view, "Recommended");
                        }
                    }
                }
                Err(err) => last_error = Some(err),
            },
            Err(err) => {
                last_error = Some(err.to_string());
            }
        }

        // 2. Directory list query across requested or default views.
        let views: Vec<(String, String)> = match view {
            Some(v) => vec![(v.to_uppercase(), v.to_string())],
            None => vec![
                ("POPULAR".into(), "Popular".into()),
                ("TRENDING".into(), "Trending".into()),
                ("FEATURED".into(), "Featured".into()),
            ],
        };

        for (api_view, label) in views {
            match fetch_directory_view(
                client,
                &api_view,
                &label,
                fetch_limit,
                country_code.as_deref(),
                &followed,
            )
            .await
            {
                Ok(channels) => {
                    any_succeeded = true;
                    for channel in channels {
                        push_view(channel, &label);
                    }
                }
                Err(err) => last_error = Some(err),
            }
        }
    }

    if !any_succeeded {
        return Err(last_error.unwrap_or_else(|| "channel discovery failed".to_string()));
    }

    Ok(out)
}

fn parse_mex_channel(
    item: &serde_json::Value,
    followed: &HashSet<String>,
    category: &str,
) -> Option<ChannelView> {
    let jid = item.get("id").and_then(|v| v.as_str())?.to_string();
    if !jid.ends_with("@newsletter") {
        return None;
    }
    let thread = item.get("thread_metadata");
    let name = thread
        .and_then(|t| t.get("name"))
        .and_then(|n| n.get("text"))
        .and_then(|v| v.as_str())
        .or_else(|| item.get("name").and_then(|v| v.as_str()))
        .unwrap_or("Channel")
        .to_string();
    let description = thread
        .and_then(|t| t.get("description"))
        .and_then(|d| d.get("text"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let subscriber_count = thread
        .and_then(|t| t.get("subscribers_count"))
        .and_then(|v| {
            v.as_u64()
                .or_else(|| v.as_str().and_then(|s| s.parse().ok()))
        })
        .unwrap_or(0);
    let verified = thread
        .and_then(|t| t.get("verification"))
        .and_then(|v| v.as_str())
        .is_some_and(|s| s.eq_ignore_ascii_case("VERIFIED"));
    let invite_code = thread
        .and_then(|t| t.get("invite"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let picture_url = thread
        .and_then(|t| t.get("picture").or_else(|| t.get("preview")))
        .and_then(|p| p.get("direct_path").or_else(|| p.get("url")))
        .and_then(|v| v.as_str())
        .filter(|s| !s.is_empty())
        .map(|s| {
            if s.starts_with("http") {
                s.to_string()
            } else {
                format!("https://pps.whatsapp.net{s}")
            }
        });
    let role = match item
        .get("viewer_metadata")
        .and_then(|v| v.get("role"))
        .and_then(|v| v.as_str())
    {
        Some(r) if r.eq_ignore_ascii_case("OWNER") => ChannelRole::Owner,
        Some(r) if r.eq_ignore_ascii_case("ADMIN") => ChannelRole::Admin,
        Some(r) if r.eq_ignore_ascii_case("GUEST") => ChannelRole::Guest,
        _ => ChannelRole::Subscriber,
    };
    let following = followed.contains(&jid);
    Some(ChannelView {
        jid,
        muted: None,
        name,
        description,
        subscriber_count,
        picture_url,
        role,
        verified,
        invite_code,
        following,
        category: Some(category.to_string()),
        reaction_codes: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resp(data: Option<serde_json::Value>) -> wacore::iq::mex::MexResponse {
        wacore::iq::mex::MexResponse { data, errors: None }
    }

    /// Missing or null data and a missing result list are failures; an
    /// empty list is the only empty answer.
    #[test]
    fn a_mex_reply_without_a_result_list_is_not_empty() {
        assert!(mex_items(resp(None), "/x/result", "search").is_err());
        assert!(mex_items(resp(Some(serde_json::Value::Null)), "/x/result", "search").is_err());
        assert!(mex_items(resp(Some(json!({"x": {}}))), "/x/result", "search").is_err());
        assert_eq!(
            mex_items(
                resp(Some(json!({"x": {"result": []}}))),
                "/x/result",
                "search"
            )
            .unwrap()
            .len(),
            0
        );
    }

    #[test]
    fn a_view_search_matches_name_and_description_only() {
        let mut view = parse_mex_channel(
            &json!({
                "id": "123@newsletter",
                "thread_metadata": {
                    "name": {"text": "Daily News"},
                    "description": {"text": "Headlines"},
                }
            }),
            &HashSet::new(),
            "Trending",
        )
        .unwrap();
        assert!(channel_matches_query(&view, "news"));
        assert!(channel_matches_query(&view, "HEADLINES"));
        assert!(!channel_matches_query(&view, "sports"));
        view.description = None;
        assert!(!channel_matches_query(&view, "headlines"));
    }

    fn directory_entry(jid: &str, name: &str, invite_code: Option<&str>) -> ChannelView {
        parse_mex_channel(
            &json!({
                "id": jid,
                "thread_metadata": {
                    "name": {"text": name},
                    "invite": invite_code,
                }
            }),
            &HashSet::new(),
            "Trending",
        )
        .unwrap()
    }

    fn jids(views: &[ChannelView]) -> Vec<&str> {
        views.iter().map(|view| view.jid.as_str()).collect()
    }

    /// The limit caps matches, not candidates: `--query news --view
    /// trending --limit 1` finds the match ranked second, and a second
    /// match does not push past the cap.
    #[test]
    fn a_view_search_limit_counts_matches_not_candidates() {
        let views = vec![
            directory_entry("1@newsletter", "Sports Daily", None),
            directory_entry("2@newsletter", "Daily News", None),
            directory_entry("3@newsletter", "News Tonight", None),
        ];
        let selected = select_view_matches(views, "news", None, None, 1);
        assert_eq!(jids(&selected), ["2@newsletter"]);
    }

    /// An invite link selected against a view resolves into that view —
    /// by the code an entry carries, or by the jid direct resolution
    /// names when entries carry no code — leads text matches, and
    /// matches nothing when it resolves outside the view.
    #[test]
    fn an_invite_link_resolves_only_into_the_selected_view() {
        let link = "https://whatsapp.com/channel/AbCdEfGhIjKlMnOp";
        assert!(looks_like_invite(link));
        let code = extract_invite_code(link);

        let by_code = select_view_matches(
            vec![
                directory_entry("1@newsletter", "Sports Daily", None),
                directory_entry("2@newsletter", "Daily News", Some(&code)),
            ],
            link,
            Some(&code),
            None,
            1,
        );
        assert_eq!(jids(&by_code), ["2@newsletter"]);

        let by_resolution = select_view_matches(
            vec![
                directory_entry("1@newsletter", "Sports Daily", None),
                directory_entry("2@newsletter", "Daily News", None),
            ],
            link,
            Some(&code),
            Some("2@newsletter"),
            1,
        );
        assert_eq!(jids(&by_resolution), ["2@newsletter"]);

        let leads_text = select_view_matches(
            vec![
                directory_entry("1@newsletter", &format!("{code} fans"), None),
                directory_entry("2@newsletter", "Daily News", Some(&code)),
            ],
            &code,
            Some(&code),
            None,
            1,
        );
        assert_eq!(jids(&leads_text), ["2@newsletter"]);

        let outside = select_view_matches(
            vec![directory_entry("1@newsletter", "Sports Daily", None)],
            link,
            Some(&code),
            Some("9@newsletter"),
            1,
        );
        assert!(outside.is_empty());
    }

    /// A long spaceless word only looks like a code; when resolution
    /// finds nothing it still text-searches the view.
    #[test]
    fn an_unresolved_invite_lookalike_still_text_searches() {
        let query = "internationalnews";
        assert!(looks_like_invite(query));
        assert!(!looks_like_invite("daily news headlines"));
        let selected = select_view_matches(
            vec![
                directory_entry("1@newsletter", "Sports Daily", None),
                directory_entry("2@newsletter", "InternationalNews", None),
            ],
            query,
            Some(query),
            None,
            1,
        );
        assert_eq!(jids(&selected), ["2@newsletter"]);
    }
}
