//! Read API. Every query runs on the shared pool's blocking thread; results
//! come back as plain owned values (the SQLite page cache is the cache — no
//! row caching on this side).

use std::collections::HashMap;
use std::str::FromStr;

use chrono::{DateTime, Utc};
use diesel::prelude::*;
use diesel::query_builder::{AstPass, Query, QueryFragment, QueryId};
use diesel::sqlite::Sqlite;
use log::warn;
use wacore_binary::jid::{Jid, JidExt};

use crate::error::{ChatStoreError, Result, db_err};
use crate::schema;
use crate::store::ChatStore;
use crate::store::status_posts::{POSTS, storage_key};
use crate::types::MessagePublication;
use crate::types::{
    ArrivalCursor, AvatarDescriptor, ChatArchiveFilter, ChatCursor, ChatEntry,
    ChatNotificationMetadata, ContactEntry, LabelEntry, MediaRef, MessageCoverage, MessageCursor,
    MessageKind, MessageStatus, ReactionEntry, ReceiptEntry, SharedMediaFilter, StoredMessage,
    StoredPollVote,
};
use oxidezap_core::{PinnedMessage, STATUS_BROADCAST_JID, StatusPostKey};

/// A conversation's durable read verdicts at one point in time.
/// Reuse within an offline batch; live arrivals should request fresh state.
pub struct MessageReadState {
    states: Vec<crate::store::read_state::ReadState>,
}

impl MessageReadState {
    pub fn covers(&self, message_id: &str, timestamp: DateTime<Utc>) -> bool {
        self.states
            .iter()
            .any(|state| state.covers(timestamp.timestamp_millis(), message_id))
    }
}

/// How many keys one batched lookup may bind at a time.
///
/// SQLite's compiled-in parameter ceiling is 999 on older builds; a page well
/// under it costs one extra statement per fifty chats at most.
pub(crate) const BIND_CHUNK: usize = 400;

/// A runtime integer limit for the timestamp-indexed message pages.
///
/// Bundled SQLite 3.53 specializes a bare `LIMIT ?` during `sqlite3_step`,
/// recompiling even a reused statement. CAST keeps the i64 bound at runtime.
/// It also prevents limit-sensitive planning, so this is scoped to the page
/// readers whose plans and pooled workloads are measured in
/// `docs/sqlite-page-limit-performance.md`, rather than every limited query.
struct PageLimit<Q> {
    query: Q,
    limit: i64,
}

impl<Q: Query> Query for PageLimit<Q> {
    type SqlType = Q::SqlType;
}

impl<Q> QueryId for PageLimit<Q> {
    type QueryId = ();
    const HAS_STATIC_QUERY_ID: bool = false;
}

impl<Q: QueryFragment<Sqlite>> QueryFragment<Sqlite> for PageLimit<Q> {
    fn walk_ast<'b>(&'b self, mut out: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
        self.query.walk_ast(out.reborrow())?;
        out.push_sql(" LIMIT CAST(");
        out.push_bind_param::<diesel::sql_types::BigInt, _>(&self.limit)?;
        out.push_sql(" AS INTEGER)");
        Ok(())
    }
}

impl<Q> RunQueryDsl<SqliteConnection> for PageLimit<Q> {}

fn ms_to_utc(ms: i64) -> Option<DateTime<Utc>> {
    DateTime::<Utc>::from_timestamp_millis(crate::types::clamp_ms(ms))
}

/// A wall-clock instant as the first whole millisecond at or after it.
///
/// `timestamp_millis` truncates, and stored timestamps are whole milliseconds,
/// so a bound landing inside a millisecond has to move to the next one for both
/// ends of a half-open window: a row at `.500` is neither `>= .500_5` nor
/// excluded by `< .500_5`, and truncation gets both backwards. `Utc::now()`
/// carries nanoseconds, so this is the common case for a caller passing "an
/// hour ago", not an exotic one.
fn ceil_to_ms(t: DateTime<Utc>) -> i64 {
    let ms = t.timestamp_millis();
    if t.timestamp_subsec_nanos().is_multiple_of(1_000_000) {
        ms
    } else {
        ms.saturating_add(1)
    }
}

type ContactRow = (
    String,
    Option<String>,
    Option<String>,
    Option<String>,
    Option<String>,
);

type MediaRefRow = (Vec<u8>, String, Option<String>, Option<i64>, i64);

/// One contact's device-local labels: alias and tags.
type ContactLabels = (Option<String>, Vec<String>);

/// Labels for these stored contact keys, in one read.
fn labels_for(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    jids: &[String],
) -> std::result::Result<HashMap<String, ContactLabels>, wacore::store::error::StoreError> {
    use schema::contact_labels::dsl;
    let mut out = HashMap::new();
    for page in jids.chunks(BIND_CHUNK) {
        let rows: Vec<(String, Option<String>, String)> = dsl::contact_labels
            .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(page)))
            .select((dsl::jid, dsl::alias, dsl::tags))
            .load(conn)
            .map_err(db_err)?;
        for (jid, alias, tags) in rows {
            out.insert(jid, (alias, decode_tags(&tags)));
        }
    }
    Ok(out)
}

/// One contact's labels inside a transaction: the stored row, or blank.
fn read_labels(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    jid: &str,
) -> std::result::Result<ContactLabels, wacore::store::error::StoreError> {
    use schema::contact_labels::dsl;
    let current: Option<(Option<String>, String)> = dsl::contact_labels
        .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq(jid)))
        .select((dsl::alias, dsl::tags))
        .first(conn)
        .optional()
        .map_err(db_err)?;
    Ok(match current {
        Some((alias, tags)) => (alias, decode_tags(&tags)),
        None => (None, Vec::new()),
    })
}

/// Upsert one contact's labels inside a transaction.
fn write_labels(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    jid: &str,
    labels: &ContactLabels,
) -> std::result::Result<(), wacore::store::error::StoreError> {
    use schema::contact_labels::dsl;
    let tags = serde_json::to_string(&labels.1).unwrap_or_else(|_| "[]".into());
    diesel::insert_into(dsl::contact_labels)
        .values((
            dsl::device_id.eq(device_id),
            dsl::jid.eq(jid),
            dsl::alias.eq(&labels.0),
            dsl::tags.eq(&tags),
        ))
        .on_conflict((dsl::device_id, dsl::jid))
        .do_update()
        .set((dsl::alias.eq(&labels.0), dsl::tags.eq(&tags)))
        .execute(conn)
        .map(|_| ())
        .map_err(db_err)
}

/// Tags as stored: a JSON array, with a lenient fallback for rows written by
/// anything else.
fn decode_tags(raw: &str) -> Vec<String> {
    serde_json::from_str::<Vec<String>>(raw).unwrap_or_else(|_| {
        if raw.is_empty() {
            Vec::new()
        } else {
            vec![raw.to_string()]
        }
    })
}

/// Parse a stored JID column; empty (own history messages with no participant)
/// maps to the default JID rather than an error.
fn parse_jid(raw: &str) -> Jid {
    if raw.is_empty() {
        return Jid::default();
    }
    Jid::from_str(raw).unwrap_or_else(|_| {
        warn!("chat-store: unparseable JID in database: {raw}");
        Jid::default()
    })
}

/// One stored poll-vote envelope row.
#[derive(Queryable)]
struct PollVoteRow {
    poll_msg_id: String,
    voter_jid: String,
    enc_payload: Vec<u8>,
    enc_iv: Vec<u8>,
    sender_ts_ms: i64,
}

/// Resolve stored vote rows to `(poll_msg_id, vote)` pairs.
///
/// An empty voter is this account: outgoing direct-chat history carries no
/// participant, so the vote was filed under the empty sentinel. It must
/// read back as the account identity in the chat's addressing mode — the
/// SDK derives the vote key from the voter JID, and the default JID
/// decrypts nothing, so the vote silently went uncounted. The same voter
/// filed under both spellings (empty and resolved, or either chat alias)
/// collapses to their newest vote. `chat_aliases` is every key the peer's
/// rows may live under: a vote cast under either identity is the peer's one
/// vote, but the surviving row keeps the voter it was cast with — that
/// spelling is what the envelope decrypts under, so canonicalizing it here
/// would lose the vote the dedup exists to count once.
fn stored_poll_votes(
    rows: Vec<PollVoteRow>,
    own_jid: Option<&str>,
    chat_aliases: &[String],
) -> Vec<(String, StoredPollVote)> {
    let mut newest: HashMap<(String, String), StoredPollVote> = HashMap::new();
    for row in rows {
        let voter = if row.voter_jid.is_empty() {
            own_jid.unwrap_or_default().to_string()
        } else {
            row.voter_jid
        };
        let vote = StoredPollVote {
            voter_jid: parse_jid(&voter),
            enc_payload: row.enc_payload,
            enc_iv: row.enc_iv,
            sender_ts_ms: row.sender_ts_ms,
        };
        let voter_key = if chat_aliases.len() > 1 && chat_aliases.contains(&voter) {
            chat_aliases[0].clone()
        } else {
            voter
        };
        match newest.entry((row.poll_msg_id, voter_key)) {
            std::collections::hash_map::Entry::Occupied(mut entry) => {
                if vote.sender_ts_ms >= entry.get().sender_ts_ms {
                    entry.insert(vote);
                }
            }
            std::collections::hash_map::Entry::Vacant(entry) => {
                entry.insert(vote);
            }
        }
    }
    let mut votes: Vec<(String, StoredPollVote)> = newest
        .into_iter()
        .map(|((poll_msg_id, _), vote)| (poll_msg_id, vote))
        .collect();
    votes.sort_by_key(|(_, vote)| vote.sender_ts_ms);
    votes
}

#[derive(Queryable)]
struct ChatRow {
    #[allow(dead_code)]
    device_id: i32,
    jid: String,
    name: Option<String>,
    last_message_ts: i64,
    last_message_preview: Option<String>,
    last_message_kind: Option<String>,
    unread_count: i32,
    pinned_at: Option<i64>,
    muted_until: Option<i64>,
    archived: bool,
    ephemeral_expiration: Option<i32>,
    #[allow(dead_code)]
    read_boundary_ms: i64,
    #[allow(dead_code)]
    read_boundary_ids: Option<String>,
    #[allow(dead_code)]
    mute_appstate_seen: bool,
    #[allow(dead_code)]
    mute_revision: i64,
    #[allow(dead_code)]
    archive_appstate_seen: bool,
    #[allow(dead_code)]
    name_from_address_book: bool,
    #[allow(dead_code)]
    address_book_fallback: Option<String>,
    group_hierarchy: Option<String>,
    #[allow(dead_code)]
    unread_initialized: bool,
    #[allow(dead_code)]
    unread_seed_ms: i64,
}

impl From<ChatRow> for ChatEntry {
    fn from(row: ChatRow) -> Self {
        let group_hierarchy_json = row.group_hierarchy;
        ChatEntry {
            jid: parse_jid(&row.jid),
            name: row.name,
            last_message_at: (row.last_message_ts > 0)
                .then(|| ms_to_utc(row.last_message_ts))
                .flatten(),
            last_message_preview: row.last_message_preview,
            last_message_kind: row.last_message_kind.map(MessageKind::from_db),
            unread_count: row.unread_count,
            pinned_at: row.pinned_at.and_then(ms_to_utc),
            // The writer stores i64::MAX for "muted forever"; that value is
            // outside DateTime's range, and silently mapping it to None would
            // make a forever-muted chat read as unmuted.
            muted_until: row.muted_until.and_then(|ms| {
                if ms == i64::MAX {
                    Some(DateTime::<Utc>::MAX_UTC)
                } else {
                    ms_to_utc(ms)
                }
            }),
            archived: row.archived,
            ephemeral_expiration: row.ephemeral_expiration.map(|e| e as u32),
            group_hierarchy: group_hierarchy_json
                .as_deref()
                .and_then(|raw| serde_json::from_str(raw).ok()),
            group_hierarchy_json,
            channel_info: None,
            is_saved_contact: false,
            is_favorite: false,
            label_ids: Vec::new(),
            pinned_messages: Vec::new(),
        }
    }
}

#[derive(Clone, Queryable)]
pub(crate) struct MessageRow {
    // Positioned first to match the table's column order.
    pub(crate) id: i64,
    #[allow(dead_code)]
    device_id: i32,
    chat_jid: String,
    msg_id: String,
    sender_jid: String,
    from_me: bool,
    timestamp_ms: i64,
    kind: String,
    text_content: Option<String>,
    proto: Option<Vec<u8>>,
    pub(crate) proto_codec: i32,
    status: i32,
    starred: bool,
    edited_at_ms: Option<i64>,
    revoked: bool,
    local_revoke_placeholder: bool,
    received_as_shared_history: bool,
    group_membership: Option<String>,
    _rendition_parent_id: Option<String>,
    unread_backfill: bool,
    _unread_live: bool,
    _seed_revoke_ms: Option<i64>,
    viewport_read: bool,
    scheduled_at_ms: Option<i64>,
}

#[diesel::dsl::auto_type(no_type_alias)]
pub(crate) fn phone_history_anchor() -> _ {
    schema::messages::kind.ne("group_membership").and(
        schema::messages::kind
            .ne("call")
            .or(schema::messages::msg_id.not_like("call:%")),
    )
}

impl MessageRow {
    fn same_stanza_id(&self, other: &Self) -> bool {
        self.msg_id == other.msg_id && (self.chat_jid == POSTS) == (other.chat_jid == POSTS)
    }
}

/// Fold an author-equivalent legacy copy for a read without hiding a
/// tombstone or treating a sender collision as the same message.
fn fold_read_duplicate(
    held: MessageRow,
    incoming: MessageRow,
    held_edit_source_id: Option<i64>,
    incoming_edit_source_id: Option<i64>,
) -> (MessageRow, Option<i64>) {
    let held_is_survivor = held.id <= incoming.id;
    let mut survivor = if held_is_survivor {
        held.clone()
    } else {
        incoming.clone()
    };
    let revoked = held.revoked || incoming.revoked;
    let edited = match (
        held.edited_at_ms
            .map(|timestamp| (timestamp, held_edit_source_id.unwrap_or(held.id))),
        incoming
            .edited_at_ms
            .map(|timestamp| (timestamp, incoming_edit_source_id.unwrap_or(incoming.id))),
    ) {
        (Some((left, left_id)), Some((right, right_id)))
            if right > left || (right == left && right_id < left_id) =>
        {
            Some((&incoming, right_id))
        }
        (Some(_), Some(_)) => Some((&held, held_edit_source_id.unwrap_or(held.id))),
        (Some((_, left_id)), None) => Some((&held, left_id)),
        (None, Some((_, right_id))) => Some((&incoming, right_id)),
        (None, None) => None,
    };
    let content = if revoked {
        None
    } else {
        edited.map(|(row, _)| row).or_else(|| {
            [&held, &incoming].into_iter().max_by_key(|row| {
                (
                    row.text_content.is_some(),
                    row.proto.is_some(),
                    std::cmp::Reverse(row.id),
                )
            })
        })
    };
    let status = if MessageStatus::from_raw(incoming.status)
        .wins_over(MessageStatus::from_raw(held.status))
    {
        incoming.status
    } else {
        held.status
    };
    survivor.revoked = revoked;
    survivor.viewport_read = held.viewport_read || incoming.viewport_read;
    survivor.unread_backfill = (held.unread_backfill || held.received_as_shared_history)
        && (incoming.unread_backfill || incoming.received_as_shared_history);
    survivor.received_as_shared_history =
        held.received_as_shared_history && incoming.received_as_shared_history;
    survivor.local_revoke_placeholder =
        held.local_revoke_placeholder || incoming.local_revoke_placeholder;
    survivor.status = status;
    survivor.starred = held.starred || incoming.starred;
    survivor.timestamp_ms = held.timestamp_ms.max(incoming.timestamp_ms);
    survivor.edited_at_ms = edited.map(|(row, _)| row.edited_at_ms.unwrap_or_default());
    if let Some(content) = content {
        survivor.kind = content.kind.clone();
    }
    survivor.text_content = content.and_then(|row| row.text_content.clone());
    survivor.scheduled_at_ms = content.and_then(|row| row.scheduled_at_ms);
    survivor.proto = content.and_then(|row| row.proto.clone());
    survivor.proto_codec = if revoked {
        crate::storage_proto::CODEC_RAW
    } else {
        content.map_or(survivor.proto_codec, |row| row.proto_codec)
    };
    (survivor, edited.map(|(_, source_id)| source_id))
}

fn fold_read_copies(mut copies: Vec<MessageRow>) -> (MessageRow, Option<i64>) {
    copies.sort_by_key(|row| row.id);
    let mut folded = copies.remove(0);
    let mut edit_source_id = folded.edited_at_ms.map(|_| folded.id);
    for incoming in copies {
        let incoming_edit_source_id = incoming.edited_at_ms.map(|_| incoming.id);
        (folded, edit_source_id) =
            fold_read_duplicate(folded, incoming, edit_source_id, incoming_edit_source_id);
    }
    (folded, edit_source_id)
}

/// Fold every author-equivalent copy of the stanza ids in one raw page. The
/// page query remains timestamp-indexed; this bounded follow-up lets a copy
/// outside its raw slice contribute content and be suppressed on later pages.
fn page_rows_with_copies(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    keys: &[String],
    rows: &[MessageRow],
) -> std::result::Result<Vec<(MessageRow, Option<i64>, bool)>, wacore::store::error::StoreError> {
    use schema::messages::dsl;
    let mut msg_ids: Vec<String> = rows.iter().map(|row| row.msg_id.clone()).collect();
    msg_ids.sort();
    msg_ids.dedup();
    let mut candidates = Vec::new();
    for key_page in keys.chunks(BIND_CHUNK / 2) {
        let id_chunk_size = BIND_CHUNK - key_page.len() - 1;
        for id_page in msg_ids.chunks(id_chunk_size) {
            candidates.extend(
                dsl::messages
                    .filter(dsl::rendition_parent_id.is_null())
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(key_page.to_vec()))
                            .and(dsl::msg_id.eq_any(id_page.to_vec())),
                    )
                    .load::<MessageRow>(conn)
                    .map_err(db_err)?,
            );
        }
    }

    let mut folded_rows = Vec::with_capacity(rows.len());
    for row in rows {
        let mut copies = Vec::new();
        for candidate in candidates
            .iter()
            .filter(|candidate| candidate.same_stanza_id(row) && candidate.from_me == row.from_me)
        {
            if crate::store::message_identity::authors_match(
                conn,
                device_id,
                row.from_me,
                &row.sender_jid,
                candidate.from_me,
                &candidate.sender_jid,
            )
            .map_err(db_err)?
            {
                copies.push(candidate.clone());
            }
        }
        if copies.is_empty() {
            copies.push(row.clone());
        }
        let has_alias_copies = copies.len() > 1;
        let (folded, edit_source_id) = fold_read_copies(copies);
        folded_rows.push((folded, edit_source_id, has_alias_copies));
    }
    Ok(folded_rows)
}

fn rows_at_timestamp(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    keys: &[String],
    timestamp_ms: i64,
) -> std::result::Result<Vec<MessageRow>, wacore::store::error::StoreError> {
    use schema::messages::dsl;
    dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(keys.to_vec()))
                .and(dsl::timestamp_ms.eq(timestamp_ms)),
        )
        .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
        .load(conn)
        .map_err(db_err)
}

fn key_is_before_page(row: &MessageRow, cursor: Option<&MessageCursor>) -> bool {
    match cursor {
        Some(cursor) => (row.timestamp_ms, row.id) < (cursor.timestamp_ms, cursor.seq),
        None => true,
    }
}

fn key_is_after_page(row: &MessageRow, cursor: &MessageCursor) -> bool {
    (row.timestamp_ms, row.id) > (cursor.timestamp_ms, cursor.seq)
}

fn push_unique_message(
    conn: &mut diesel::SqliteConnection,
    device_id: i32,
    kept: &mut Vec<MessageRow>,
    edit_source_ids: &mut std::collections::HashMap<i64, i64>,
    row: MessageRow,
    incoming_edit_source_id: Option<i64>,
) -> std::result::Result<(), wacore::store::error::StoreError> {
    for prior in kept.iter_mut() {
        if prior.same_stanza_id(&row)
            && crate::store::message_identity::authors_match(
                conn,
                device_id,
                prior.from_me,
                &prior.sender_jid,
                row.from_me,
                &row.sender_jid,
            )
            .map_err(db_err)?
        {
            let held_id = prior.id;
            let incoming_id = row.id;
            let held_source_id = edit_source_ids.get(&held_id).copied();
            let (folded, edit_source_id) =
                fold_read_duplicate(prior.clone(), row, held_source_id, incoming_edit_source_id);
            edit_source_ids.remove(&held_id);
            edit_source_ids.remove(&incoming_id);
            if let Some(edit_source_id) = edit_source_id {
                edit_source_ids.insert(folded.id, edit_source_id);
            } else {
                edit_source_ids.remove(&folded.id);
            }
            *prior = folded;
            return Ok(());
        }
    }
    if let Some(edit_source_id) = incoming_edit_source_id {
        edit_source_ids.insert(row.id, edit_source_id);
    }
    kept.push(row);
    Ok(())
}

impl From<MessageRow> for StoredMessage {
    fn from(row: MessageRow) -> Self {
        let message = row.proto.as_deref().and_then(|bytes| {
            match crate::storage_proto::decode_storage_proto(bytes, row.proto_codec) {
                Ok(msg) => Some(Box::new(msg)),
                Err(e) => {
                    // Denormalized columns still render; only the proto is lost.
                    warn!(
                        "chat-store: stored proto for {} undecodable: {e}",
                        row.msg_id
                    );
                    None
                }
            }
        });
        StoredMessage {
            group_membership: row
                .group_membership
                .as_deref()
                .and_then(|s| serde_json::from_str(s).ok()),
            chat_jid: if row.chat_jid == POSTS {
                Jid::status_broadcast()
            } else {
                parse_jid(&row.chat_jid)
            },
            id: if row.chat_jid == STATUS_BROADCAST_JID {
                StatusPostKey::broadcast_feed_id(row.msg_id)
            } else {
                row.msg_id
            },
            sender_jid: parse_jid(&row.sender_jid),
            from_me: row.from_me,
            timestamp: ms_to_utc(row.timestamp_ms).unwrap_or_default(),
            kind: MessageKind::from_db(row.kind),
            text: row.text_content,
            message,
            status: MessageStatus::from_raw(row.status),
            starred: row.starred,
            edited_at: row.edited_at_ms.and_then(ms_to_utc),
            revoked: row.revoked,
            local_revoke_placeholder: row.local_revoke_placeholder,
            received_as_shared_history: row.received_as_shared_history,
            unread_backfill: row.unread_backfill || row.viewport_read,
            seq: row.id,
            channel_server_id: None,
            views_count: None,
            pinned_until_ms: None,
            scheduled_at_ms: row.scheduled_at_ms,
        }
    }
}

/// The session-wide arrival page, as a query. Split out so a test can pin its
/// plan: this read is only cheap while SQLite answers `ORDER BY id DESC` by
/// walking the table's own B-tree backwards, and nothing in the SQL says so
/// (`id INTEGER PRIMARY KEY` *is* the rowid, so the table's B-tree is keyed
/// by arrival).
fn arrival_page_query(
    device_id: i32,
    after: Option<ArrivalCursor>,
    since_ms: Option<i64>,
    until_ms: Option<i64>,
    limit: i64,
) -> schema::messages::BoxedQuery<'static, diesel::sqlite::Sqlite> {
    use diesel::sql_types::{Bool, Integer};
    use schema::messages::dsl;
    // The unary `+` keeps `device_id` off the indexes the planner would
    // otherwise reach for. Both the identity UNIQUE autoindex and
    // `idx_messages_chat_time` lead with `device_id`, so SQLite scores one as
    // the better entry point and then pays a temp B-tree to put the whole
    // device's messages back in arrival order — a full sort of the table on
    // every page, to return one page. (The partial `idx_messages_by_id` needs
    // a `from_me` predicate this query has no use for, so it is not a
    // candidate here either way.) Denied every index, the planner reads the
    // table backwards and stops at LIMIT, which is the plan this feed is
    // designed around.
    let mut query = dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(diesel::dsl::sql::<Bool>("+device_id = ").bind::<Integer, _>(device_id))
        .into_boxed();
    if let Some(cursor) = after {
        query = query.filter(dsl::id.lt(cursor.seq));
    }
    // Wall-clock bounds are predicates over the arrival scan, never the
    // ordering key: see `messages_by_arrival_in_range`.
    if let Some(since_ms) = since_ms {
        query = query.filter(dsl::timestamp_ms.ge(since_ms));
    }
    if let Some(until_ms) = until_ms {
        query = query.filter(dsl::timestamp_ms.lt(until_ms));
    }
    query.order(dsl::id.desc()).limit(limit)
}

impl ChatStore {
    /// Chat list in a sensible default order (pinned first, then latest
    /// activity). Purely a default: every ordering input (`pinned_at`,
    /// `last_message_at`, `archived`, ...) is on [`ChatEntry`], so a frontend
    /// with different needs re-sorts freely.
    ///
    /// Equivalent to [`chats_page`](Self::chats_page) with no cursor.
    pub async fn chats(&self, include_archived: bool, limit: i64) -> Result<Vec<ChatEntry>> {
        let filter = if include_archived {
            ChatArchiveFilter::All
        } else {
            ChatArchiveFilter::Unarchived
        };
        self.chats_page(filter, None, limit).await
    }

    /// One page of the chat list. Pass the cursor of the last chat you already
    /// have to get the page after it. Keep the same archive filter while paging;
    /// start again without a cursor when changing the filter.
    ///
    /// The list is two ordered runs concatenated — pinned chats by pin time,
    /// then everything else by activity — because SQLite cannot serve the
    /// combined `(pinned_at IS NULL, pinned_at DESC, last_message_ts DESC)`
    /// sort from any column index, and paying a full scan plus a temp B-tree
    /// per call is what this shape avoids. Each run is a plain ordered range
    /// scan that stops at `limit`.
    pub async fn chats_page(
        &self,
        archive_filter: ChatArchiveFilter,
        after: Option<ChatCursor>,
        limit: i64,
    ) -> Result<Vec<ChatEntry>> {
        use schema::chats::dsl;
        // A negative LIMIT means "unbounded" to SQLite; never let that happen.
        let limit = limit.max(0);
        let device_id = self.device_id();
        let rows: Vec<ChatRow> = self
            .db()
            .read(move |conn| {
                // A cursor in the activity run has already passed every pinned
                // chat, so that run is skipped entirely rather than re-read.
                let resume_pinned = match &after {
                    Some(cursor) => cursor.pinned_at_ms,
                    None => None,
                };
                let start_in_activity_run =
                    matches!(&after, Some(cursor) if cursor.pinned_at_ms.is_none());

                let not_unfollowed = diesel::dsl::sql::<diesel::sql_types::Bool>(
                    "NOT EXISTS (SELECT 1 FROM channel_metadata cm \
                     WHERE cm.device_id = chats.device_id AND cm.jid = chats.jid AND cm.following = 0)",
                );
                let mut rows: Vec<ChatRow> = Vec::new();
                if !start_in_activity_run {
                    let mut query = dsl::chats
                        .filter(dsl::device_id.eq(device_id))
                        .filter(dsl::pinned_at.is_not_null())
                        .filter(not_unfollowed.clone())
                        .into_boxed();
                    if let Some(archived) = archive_filter.archived() {
                        query = query.filter(dsl::archived.eq(archived));
                    }
                    if let (Some(pinned_at), Some(cursor)) = (resume_pinned, &after) {
                        query = query.filter(
                            dsl::pinned_at
                                .lt(pinned_at)
                                .or(dsl::pinned_at.eq(pinned_at).and(
                                    dsl::last_message_ts.lt(cursor.last_message_ts).or(
                                        dsl::last_message_ts
                                            .eq(cursor.last_message_ts)
                                            .and(dsl::jid.lt(cursor.jid.clone())),
                                    ),
                                )),
                        );
                    }
                    // Activity still decides between equally-pinned chats —
                    // history-sync pin times are second-precision and collide,
                    // and the old combined sort ranked them this way too.
                    rows = query
                        .order((
                            dsl::pinned_at.desc(),
                            dsl::last_message_ts.desc(),
                            dsl::jid.desc(),
                        ))
                        .limit(limit)
                        .load(conn)
                        .map_err(db_err)?;
                }

                let remaining = limit - rows.len() as i64;
                if remaining > 0 {
                    let mut query = dsl::chats
                        .filter(dsl::device_id.eq(device_id))
                        .filter(dsl::pinned_at.is_null())
                        .filter(not_unfollowed)
                        .into_boxed();
                    if let Some(archived) = archive_filter.archived() {
                        query = query.filter(dsl::archived.eq(archived));
                    }
                    if start_in_activity_run && let Some(cursor) = &after {
                        query = query.filter(
                            dsl::last_message_ts.lt(cursor.last_message_ts).or(
                                dsl::last_message_ts
                                    .eq(cursor.last_message_ts)
                                    .and(dsl::jid.lt(cursor.jid.clone())),
                            ),
                        );
                    }
                    let tail: Vec<ChatRow> = query
                        .order((dsl::last_message_ts.desc(), dsl::jid.desc()))
                        .limit(remaining)
                        .load(conn)
                        .map_err(db_err)?;
                    rows.extend(tail);
                }
                Ok(rows)
            })
            .await?;
        let mut entries: Vec<ChatEntry> = rows.into_iter().map(Into::into).collect();
        self.hydrate_chat_entries(&mut entries).await?;
        entries.retain(|e| !e.channel_info.as_ref().is_some_and(|info| !info.following));
        Ok(entries)
    }

    /// Count of this device's stored archived chat rows with `unread_count > 0`,
    /// independent of chat-list pagination. Counts rows, not messages.
    ///
    /// Like [`chats_page`](Self::chats_page), this reads stored metadata before
    /// session alias hydration: an unreconciled PN/LID pair can contribute two
    /// rows. Reconciliation, not this query, merges their metadata.
    ///
    /// Negative manual-unread markers never contribute, even if message rows
    /// exist behind them. This does not reconstruct unread state from receipts.
    pub async fn archived_unread_total(&self) -> Result<i64> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        Ok(self
            .db()
            .read(move |conn| {
                dsl::chats
                    .filter(dsl::device_id.eq(device_id))
                    .filter(dsl::archived.eq(true))
                    .filter(dsl::unread_count.gt(0))
                    .count()
                    .get_result(conn)
                    .map_err(db_err)
            })
            .await?)
    }

    /// One chat by key, or `None` if the store has never seen it.
    ///
    /// A 1:1 chat may be addressed by either of the peer's identities (phone
    /// number or LID); both resolve to the row the thread is actually stored
    /// under. This is the point lookup the primary key always supported —
    /// mapping an addressed JID back to a store key, or folding one chat's
    /// unread count, does not need the whole list.
    ///
    /// Returns one stored row, never a synthesized merge of two. While a
    /// PN/LID pair is still split, sticky metadata (pin, mute, archive, name)
    /// can sit on the side this does not return, exactly as it can in
    /// [`chats`](Self::chats), which lists such a pair as two entries. Unioning
    /// the two is [`merge_chat_metadata`]'s job and it happens on
    /// reconciliation; doing it again here would put write-path precedence
    /// rules in a query and make this disagree with the list.
    ///
    /// [`merge_chat_metadata`]: ChatStore::reconcile_chat
    pub async fn chat(&self, jid: &Jid) -> Result<Option<ChatEntry>> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        let jid = jid.to_string();
        let row: Option<ChatRow> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &jid).map_err(db_err)?;
                dsl::chats
                    .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(keys)))
                    // A split pair (rows under both identities, not yet merged)
                    // would match twice; the active thread is the one with
                    // activity on it. Same tiebreak as the list, so the two
                    // surfaces cannot disagree about which row is the thread
                    // when both sides carry the same activity time (common
                    // right after a reconcile, and whenever both are 0).
                    .order((dsl::last_message_ts.desc(), dsl::jid.desc()))
                    .first(conn)
                    .optional()
                    .map_err(db_err)
            })
            .await?;
        let mut entry = row.map(Into::into);
        if let Some(one) = entry.as_mut() {
            self.hydrate_chat_entries(std::slice::from_mut(one)).await?;
        }
        Ok(entry)
    }

    /// Populate `channel_info`, `is_saved_contact`, `is_favorite`, `label_ids`,
    /// and `pinned_messages` across a slice of `ChatEntry`s in one snapshot read.
    async fn hydrate_chat_entries(&self, entries: &mut [ChatEntry]) -> Result<()> {
        if entries.is_empty() {
            return Ok(());
        }
        let device_id = self.device_id();
        let now_ms = wacore::time::now_millis();
        let entry_jids: Vec<String> = entries.iter().map(|e| e.jid.to_string()).collect();
        let newsletter_jids: Vec<String> = entries
            .iter()
            .filter(|e| e.jid.is_newsletter())
            .map(|e| e.jid.to_string())
            .collect();
        let user_jids: std::collections::HashSet<String> = entries
            .iter()
            .filter(|e| e.jid.integrator == 0 && (e.jid.is_pn() || e.jid.is_lid()))
            .map(|e| e.jid.to_string())
            .collect();

        type HydratedBundle = (
            HashMap<String, Vec<String>>,
            HashMap<String, oxidezap_core::ChannelInfo>,
            std::collections::HashSet<String>,
            std::collections::HashSet<String>,
            HashMap<String, Vec<String>>,
            HashMap<String, Vec<PinnedMessage>>,
        );

        let (aliases, channel_by_jid, saved_keys, fav_keys, labels_by_key, pins_by_entry): HydratedBundle = self
            .db()
            .read(move |conn| {
                let aliases =
                    crate::lid::chat_key_candidates_batch(conn, device_id, &entry_jids)
                        .map_err(db_err)?;
                let mut all_keys: Vec<String> =
                    aliases.values().flatten().cloned().collect();
                all_keys.sort();
                all_keys.dedup();

                // 1. Channel metadata
                let mut channel_by_jid = HashMap::new();
                if !newsletter_jids.is_empty() {
                    use schema::channel_metadata::dsl;
                    type MetaRow = (
                        String,
                        String,
                        i32,
                        i64,
                        Option<String>,
                        Option<String>,
                        Option<String>,
                        i32,
                        Option<String>,
                    );
                    for page in newsletter_jids.chunks(BIND_CHUNK) {
                        let rows: Vec<MetaRow> = dsl::channel_metadata
                            .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(page)))
                            .select((
                                dsl::jid,
                                dsl::role,
                                dsl::verified,
                                dsl::subscriber_count,
                                dsl::description,
                                dsl::invite_code,
                                dsl::picture_url,
                                dsl::following,
                                dsl::category,
                            ))
                            .load(conn)
                            .map_err(db_err)?;
                        for (
                            jid,
                            role,
                            verified,
                            subscriber_count,
                            description,
                            invite_code,
                            picture_url,
                            following,
                            category,
                        ) in rows
                        {
                            channel_by_jid.insert(
                                jid,
                                oxidezap_core::ChannelInfo {
                                    role: crate::store::channels::role_from_db(&role),
                                    verified: verified != 0,
                                    subscriber_count: subscriber_count.max(0) as u64,
                                    description,
                                    invite_code,
                                    picture_url,
                                    following: following != 0,
                                    category,
                                },
                            );
                        }
                    }
                }

                // 2. Saved address-book contacts (non-empty full_name or first_name)
                let mut saved_keys = std::collections::HashSet::new();
                if !user_jids.is_empty() {
                    let mut contact_candidates: Vec<String> = user_jids
                        .iter()
                        .flat_map(|jid| aliases.get(jid).into_iter().flatten().cloned())
                        .collect();
                    contact_candidates.sort();
                    contact_candidates.dedup();
                    use schema::contacts::dsl;
                    for page in contact_candidates.chunks(BIND_CHUNK) {
                        let rows: Vec<String> = dsl::contacts
                            .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(page)))
                            .filter(
                                (dsl::full_name.is_not_null().and(
                                    diesel::dsl::sql::<diesel::sql_types::Bool>(
                                        "trim(full_name) != ''",
                                    ),
                                ))
                                .or(dsl::first_name.is_not_null().and(
                                    diesel::dsl::sql::<diesel::sql_types::Bool>(
                                        "trim(first_name) != ''",
                                    ),
                                )),
                            )
                            .select(dsl::jid)
                            .load(conn)
                            .map_err(db_err)?;
                        saved_keys.extend(rows);
                    }
                }

                // 3. Favorites
                let mut fav_keys = std::collections::HashSet::new();
                {
                    use schema::app_favorites::dsl;
                    for page in all_keys.chunks(BIND_CHUNK) {
                        let rows: Vec<String> = dsl::app_favorites
                            .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq_any(page)))
                            .select(dsl::chat_jid)
                            .load(conn)
                            .map_err(db_err)?;
                        fav_keys.extend(rows);
                    }
                }

                // 4. Chat label associations (excluding deleted labels)
                let deleted_labels: std::collections::HashSet<String> = {
                    use schema::app_labels::dsl;
                    dsl::app_labels
                        .filter(dsl::device_id.eq(device_id).and(dsl::deleted.ne(0)))
                        .select(dsl::label_id)
                        .load::<String>(conn)
                        .map_err(db_err)?
                        .into_iter()
                        .collect()
                };
                let mut labels_by_key: HashMap<String, Vec<String>> = HashMap::new();
                {
                    use schema::chat_label_associations::dsl;
                    for page in all_keys.chunks(BIND_CHUNK) {
                        let rows: Vec<(String, String)> = dsl::chat_label_associations
                            .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq_any(page)))
                            .select((dsl::chat_jid, dsl::label_id))
                            .order((dsl::updated_ms.asc(), dsl::label_id.asc()))
                            .load(conn)
                            .map_err(db_err)?;
                        for (chat_jid, label_id) in rows {
                            if !deleted_labels.contains(&label_id) {
                                labels_by_key.entry(chat_jid).or_default().push(label_id);
                            }
                        }
                    }
                }

                // 5. Active pinned messages
                let pins_by_entry =
                    load_pinned_messages_batch(conn, device_id, &entry_jids, &aliases, now_ms)
                        .map_err(db_err)?;

                Ok((
                    aliases,
                    channel_by_jid,
                    saved_keys,
                    fav_keys,
                    labels_by_key,
                    pins_by_entry,
                ))
            })
            .await?;

        for entry in entries.iter_mut() {
            let key = entry.jid.to_string();
            if let Some(info) = channel_by_jid.get(&key) {
                entry.channel_info = Some(info.clone());
            }
            let keys = aliases.get(&key).map(Vec::as_slice).unwrap_or(&[]);
            entry.is_saved_contact =
                keys.iter().any(|k| saved_keys.contains(k)) || saved_keys.contains(&key);
            entry.is_favorite =
                keys.iter().any(|k| fav_keys.contains(k)) || fav_keys.contains(&key);
            let mut label_ids: Vec<String> = Vec::new();
            for k in keys.iter().chain(std::iter::once(&key)) {
                if let Some(list) = labels_by_key.get(k) {
                    for id in list {
                        if !label_ids.contains(id) {
                            label_ids.push(id.clone());
                        }
                    }
                }
            }
            entry.label_ids = label_ids;
            if let Some(pins) = pins_by_entry.get(&key) {
                entry.pinned_messages = pins.clone();
            }
        }
        Ok(())
    }

    /// Stored post count and oldest server id for a `@newsletter` channel.
    ///
    /// Joins against `messages` so cleared or purged posts whose
    /// `channel_post_meta` rows survived do not block startup backfill.
    pub async fn channel_post_count_and_oldest_server_id(
        &self,
        chat_jid: &str,
    ) -> Result<(usize, Option<u64>)> {
        #[derive(QueryableByName)]
        struct CountRow {
            #[diesel(sql_type = diesel::sql_types::BigInt)]
            cnt: i64,
            #[diesel(sql_type = diesel::sql_types::Nullable<diesel::sql_types::BigInt>)]
            oldest: Option<i64>,
        }
        let device_id = self.device_id();
        let chat_jid = chat_jid.to_owned();
        let row: CountRow = self
            .db()
            .read(move |conn| {
                diesel::sql_query(
                    "SELECT COUNT(*) AS cnt, MIN(pm.server_id) AS oldest \
                     FROM channel_post_meta pm \
                     INNER JOIN messages m \
                       ON m.device_id = pm.device_id \
                      AND m.chat_jid = pm.chat_jid \
                      AND m.msg_id = pm.message_id \
                      AND m.rendition_parent_id IS NULL \
                     WHERE pm.device_id = ? AND pm.chat_jid = ?",
                )
                .bind::<diesel::sql_types::Integer, _>(device_id)
                .bind::<diesel::sql_types::Text, _>(&chat_jid)
                .get_result(conn)
                .map_err(db_err)
            })
            .await?;
        Ok((
            row.cnt.max(0) as usize,
            row.oldest.and_then(|v| u64::try_from(v).ok()),
        ))
    }

    /// Whether a phone or companion read verdict already covers this incoming
    /// message. Check every proven chat alias, using the same watermark and
    /// explicit boundary ids that drive unread recounts. This does not infer
    /// read state from the message's delivery status or the chat's badge.
    pub async fn message_is_read(
        &self,
        jid: &Jid,
        message_id: &str,
        timestamp: chrono::DateTime<chrono::Utc>,
    ) -> Result<bool> {
        Ok(self
            .message_read_state(jid)
            .await?
            .covers(message_id, timestamp))
    }

    /// Read all proven aliases once for a batch of incoming messages.
    pub async fn message_read_state(&self, jid: &Jid) -> Result<MessageReadState> {
        let device_id = self.device_id();
        let jid = jid.to_string();
        let states = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &jid).map_err(db_err)?;
                keys.into_iter()
                    .map(|key| {
                        crate::store::read_state::read_state(conn, device_id, &key).map_err(db_err)
                    })
                    .collect()
            })
            .await?;
        Ok(MessageReadState { states })
    }

    /// Alert policy and title from the durable conversation rows.
    ///
    /// A live message may precede GUI hydration, so the front end's `Chat`
    /// cannot answer whether the phone muted or archived the conversation.
    /// Unlike `chat()`, this reads *both* sides of a split PN/LID pair: a
    /// stale alias with an active mute must not be bypassed just because the
    /// other side has the newer message. No row means unknown, not allowed.
    pub async fn notification_metadata(
        &self,
        jid: &Jid,
    ) -> Result<Option<ChatNotificationMetadata>> {
        match self.notification_snapshot(jid, None).await? {
            MessagePublication::Visible { metadata, .. } => Ok(metadata),
            MessagePublication::Revoked => unreachable!("no message key supplied"),
        }
    }

    pub async fn message_publication(
        &self,
        info: &wacore::types::message::MessageInfo,
    ) -> Result<MessagePublication> {
        self.notification_snapshot(&info.source.chat, Some(info))
            .await
    }

    async fn notification_snapshot(
        &self,
        jid: &Jid,
        message: Option<&wacore::types::message::MessageInfo>,
    ) -> Result<MessagePublication> {
        use schema::chats::dsl;
        use schema::messages as m;
        let device_id = self.device_id();
        let is_group = jid.is_group();
        let jid = jid.to_string();
        let key = message.map(|info| {
            (
                info.id.clone(),
                info.source.is_from_me,
                info.source.sender.clone(),
            )
        });
        let now_ms = wacore::time::now_millis();
        let rows = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &jid).map_err(db_err)?;
                let mut viewport_read = false;
                if let Some((id, own, sender)) = key {
                    // Only check author aliases for rows carrying a local verdict.
                    // A group stanza ID by itself does not identify the row.
                    let authors = m::table
                        .filter(m::device_id.eq(device_id))
                        .filter(m::chat_jid.eq_any(&keys))
                        .filter(m::msg_id.eq(id.as_str()))
                        .filter(m::from_me.eq(own))
                        .filter(m::revoked.eq(true).or(m::viewport_read.eq(true)))
                        .select((m::sender_jid, m::revoked, m::viewport_read))
                        .load::<(String, bool, bool)>(conn)
                        .map_err(db_err)?;
                    for (author, revoked, read) in authors {
                        if crate::store::message_identity::authors_match(
                            conn,
                            device_id,
                            own,
                            &author,
                            own,
                            &sender.to_non_ad_string(),
                        )
                        .map_err(db_err)?
                        {
                            if revoked {
                                return Ok(None);
                            }
                            viewport_read |= read;
                        }
                    }
                }
                dsl::chats
                    .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(keys)))
                    .order((dsl::last_message_ts.desc(), dsl::jid.desc()))
                    .select((dsl::muted_until, dsl::archived, dsl::name))
                    .load::<(Option<i64>, bool, Option<String>)>(conn)
                    .map(|rows| Some((rows, viewport_read)))
                    .map_err(db_err)
            })
            .await?;
        let Some((rows, viewport_read)) = rows else {
            return Ok(MessagePublication::Revoked);
        };
        if rows.is_empty() {
            return Ok(MessagePublication::Visible {
                metadata: None,
                viewport_read,
            });
        }
        let muted_until_ms = rows.iter().filter_map(|(mute, _, _)| *mute).max();
        let muted = muted_until_ms.is_some_and(|until| until > now_ms);
        let archived = rows.iter().any(|(_, archived, _)| *archived);
        let name = rows
            .into_iter()
            .filter_map(|(_, _, name)| name)
            .find(|name| {
                let name = name.trim();
                !(name.is_empty()
                    || is_group && matches!(name, "Unnamed group" | "Group name unavailable"))
            });
        Ok(MessagePublication::Visible {
            viewport_read,
            metadata: Some(ChatNotificationMetadata {
                muted,
                muted_until_ms,
                archived,
                allowed: !muted && !archived,
                name,
            }),
        })
    }

    /// Snapshot channel mute state before awaiting server metadata.
    pub async fn channel_mute_snapshot(&self) -> Result<crate::types::ChannelMuteSnapshot> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        Ok(self
            .db()
            .read(move |conn| {
                let rows: Vec<(String, i64)> = dsl::chats
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::jid.like("%@newsletter")),
                    )
                    .select((dsl::jid, dsl::mute_revision))
                    .load(conn)
                    .map_err(db_err)?;
                Ok(rows.into_iter().collect())
            })
            .await?)
    }

    /// Snapshot channel follow revisions before awaiting server metadata,
    /// to hand to `apply_subscribed_channels` / `apply_channel_metadata`
    /// when the response lands. Capture it at the same point as
    /// [`channel_mute_snapshot`](Self::channel_mute_snapshot), before the
    /// request starts.
    pub async fn channel_follow_snapshot(&self) -> Result<crate::types::ChannelFollowSnapshot> {
        use schema::channel_metadata::dsl;
        let device_id = self.device_id();
        Ok(self
            .db()
            .read(move |conn| {
                let rows: Vec<(String, i64)> = dsl::channel_metadata
                    .filter(dsl::device_id.eq(device_id))
                    .select((dsl::jid, dsl::follow_revision))
                    .load(conn)
                    .map_err(db_err)?;
                Ok(rows.into_iter().collect())
            })
            .await?)
    }

    /// Every special chat's identity columns, in one read.
    ///
    /// The chat-name resolver's full pass works from this, not from the
    /// paged chat list: names are durable per-chat data, not viewport data
    /// like avatar bytes, so an account with more chats than any page holds
    /// still revalidates all of them. Archived chats are included — the
    /// archived list draws them with the same fallback — and the answer is
    /// the stored JID, name and exact hierarchy JSON (or their absence), which
    /// are the resolver's compare-and-swap expectations. Keeping the raw value
    /// lets a fresh answer replace metadata this client cannot decode.
    ///
    /// One statement in practice: the two domain suffixes are SQL `LIKE`
    /// predicates, not a bound list of JIDs.
    pub async fn special_chat_names(&self) -> Result<Vec<(Jid, Option<String>, Option<String>)>> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        let rows: Vec<(String, Option<String>, Option<String>)> = self
            .db()
            .read(move |conn| {
                dsl::chats
                    .filter(dsl::device_id.eq(device_id))
                    .filter(dsl::jid.like("%@g.us").or(dsl::jid.like("%@newsletter")))
                    .select((dsl::jid, dsl::name, dsl::group_hierarchy))
                    .load(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(rows
            .into_iter()
            .filter_map(|(jid, name, hierarchy_json)| {
                jid.parse::<Jid>()
                    .ok()
                    .map(|jid| (jid, name, hierarchy_json))
            })
            .collect())
    }

    /// The stored rows for these exact keys, in one read.
    ///
    /// Not a batched [`chat`](Self::chat): that resolves an *addressed* JID to
    /// the row a thread is stored under, which is a question with a per-JID
    /// answer. This is for a caller that already holds one half of a PN/LID
    /// pair and names the other — it wants the row under that key, or nothing.
    ///
    /// One read because the callers ask about a page at a time: a hundred
    /// chats asking per alias is a hundred permits, blocking tasks and
    /// snapshot transactions spent mostly learning that a person has one row.
    /// Keys that name no row are simply absent from the answer, and a key
    /// naming a row twice cannot happen — `jid` is the primary key.
    pub async fn chats_by_jids(&self, jids: Vec<Jid>) -> Result<Vec<ChatEntry>> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        let keys: Vec<String> = jids.iter().map(ToString::to_string).collect();
        let rows: Vec<ChatRow> = self
            .db()
            .read(move |conn| {
                let mut rows = Vec::new();
                for page in keys.chunks(BIND_CHUNK) {
                    rows.extend(
                        dsl::chats
                            .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(page)))
                            .load::<ChatRow>(conn)
                            .map_err(db_err)?,
                    );
                }
                Ok(rows)
            })
            .await?;
        let mut entries: Vec<ChatEntry> = rows.into_iter().map(Into::into).collect();
        self.hydrate_chat_entries(&mut entries).await?;
        entries.retain(|e| !e.channel_info.as_ref().is_some_and(|info| !info.following));
        Ok(entries)
    }

    /// One page of a chat's messages and how much of the unread tail it still
    /// owes, out of one snapshot.
    ///
    /// Starting with the newest row, spend one slot on each
    /// [`StoredMessage::is_unread_candidate`] until the count reaches zero.
    /// Older pages already discount eligible rows ahead of their cursor.
    ///
    /// Both out of one read, and not only to save a permit and a transaction.
    /// Asked separately, a message committed between the two raises the
    /// counter without appearing in the page, and the tail then reaches one
    /// row further back than the page's own rows justify — a message already
    /// read, advertised as owing a receipt. Counted over every key the chat
    /// is filed under, the same set the page is read over, or half a split
    /// PN/LID pair answers for the whole thread.
    pub async fn page_with_unread(
        &self,
        chat: &Jid,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<(Vec<StoredMessage>, i64)> {
        use schema::messages::dsl;
        let limit = limit.max(0);
        let device_id = self.device_id();
        // Status has its own watched state. Its raw activity counter must
        // still follow insertions and revokes, but it owes no chat receipts.
        if chat.is_status_broadcast() {
            return Ok((self.messages(chat, before, limit).await?, 0));
        }
        let chat = chat.to_string();
        let (messages, unread): (Vec<StoredMessage>, i64) = self
            .db()
            .read(move |conn| {
                use schema::chats::dsl as chats;
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let rows = fill_unique(conn, device_id, &keys, before.clone(), limit)?;
                let messages = finalize_messages(conn, device_id, rows)?;

                let counts: Vec<i32> = chats::chats
                    .filter(
                        chats::device_id
                            .eq(device_id)
                            .and(chats::jid.eq_any(keys.clone())),
                    )
                    .select(chats::unread_count)
                    .load(conn)
                    .map_err(db_err)?;
                // -1 is "manually marked unread", which is a badge and not a
                // tail of rows: it owes no receipts.
                let unread: i64 = counts.iter().map(|c| (*c).max(0) as i64).sum();
                let Some(cursor) = before else {
                    return Ok((messages, unread));
                };
                let ahead: i64 = dsl::messages
                    .filter(crate::store::read_state::unread_candidate())
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(keys))
                            .and(
                                dsl::timestamp_ms
                                    .gt(cursor.timestamp_ms)
                                    .or(dsl::timestamp_ms
                                        .eq(cursor.timestamp_ms)
                                        .and(dsl::id.ge(cursor.seq))),
                            ),
                    )
                    .count()
                    .get_result(conn)
                    .map_err(db_err)?;
                Ok((messages, (unread - ahead).max(0)))
            })
            .await?;
        Ok((messages, unread))
    }

    /// One page of a chat's messages, newest first. Pass the cursor of the
    /// oldest message you already have to get the page before it.
    ///
    /// A 1:1 chat may be addressed by either of the peer's identities (phone
    /// number or LID); the query resolves the alias, so both find the thread.
    pub async fn messages(
        &self,
        chat: &Jid,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        let limit = limit.max(0);
        let device_id = self.device_id();
        let chat = chat.to_string();
        let messages: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let rows = fill_unique(conn, device_id, &keys, before, limit)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(messages)
    }

    /// Media, document, link, audio and starred counts for one chat.
    pub async fn chat_media_stats(&self, chat: &Jid) -> Result<ChatMediaStats> {
        let device_id = self.device_id();
        let chat = chat.to_string();
        self.db()
            .read(move |conn| {
                use schema::messages::dsl as m;
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let media = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq_any(&keys))
                    .filter(m::revoked.eq(false))
                    .filter(m::rendition_parent_id.is_null())
                    .filter(m::kind.eq_any(["image", "video"]))
                    .count()
                    .get_result::<i64>(conn)
                    .map_err(db_err)?;
                let docs = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq_any(&keys))
                    .filter(m::revoked.eq(false))
                    .filter(m::kind.eq("document"))
                    .count()
                    .get_result::<i64>(conn)
                    .map_err(db_err)?;
                let audio = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq_any(&keys))
                    .filter(m::revoked.eq(false))
                    .filter(m::kind.eq_any(["ptt", "audio"]))
                    .count()
                    .get_result::<i64>(conn)
                    .map_err(db_err)?;
                let links = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq_any(&keys))
                    .filter(m::revoked.eq(false))
                    .filter(m::kind.eq("text"))
                    .filter(
                        m::text_content
                            .like("%http://%")
                            .or(m::text_content.like("%https://%")),
                    )
                    .count()
                    .get_result::<i64>(conn)
                    .map_err(db_err)?;
                let starred = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq_any(&keys))
                    .filter(m::revoked.eq(false))
                    .filter(m::starred.eq(true))
                    .count()
                    .get_result::<i64>(conn)
                    .map_err(db_err)?;
                Ok(ChatMediaStats {
                    media: media as u32,
                    docs: docs as u32,
                    links: links as u32,
                    audio: audio as u32,
                    starred: starred as u32,
                })
            })
            .await
            .map_err(Into::into)
    }

    /// Count active (non-revoked, since `since_ms`) status posts per participant
    /// JID (mapped to both LID and PN counterparts) and per group JID for
    /// group status updates.
    pub async fn active_status_counts(
        &self,
        since_ms: i64,
    ) -> Result<std::collections::HashMap<String, u32>> {
        let device_id = self.device_id();
        let counts = self
            .db()
            .read(move |conn| {
                use schema::messages::dsl as m;
                use std::collections::HashMap;

                let mut counts: HashMap<String, u32> = HashMap::new();

                // 1) 1:1 participant statuses in status@broadcast (and legacy channel status keys)
                let broadcast_rows: Vec<(String, String)> = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq("status@broadcast"))
                    .filter(m::revoked.eq(false))
                    .filter(m::timestamp_ms.ge(since_ms))
                    .select((m::sender_jid, m::msg_id))
                    .load::<(String, String)>(conn)
                    .map_err(db_err)?;

                let mut raw_counts: HashMap<String, u32> = HashMap::new();
                for (sender, msg_id) in broadcast_rows {
                    let unwrapped = msg_id.strip_prefix("~status/broadcast/").unwrap_or(&msg_id);
                    if let Some(json_str) = unwrapped.strip_prefix("~status/post/")
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str)
                        && let Some(origin) = val.get("origin").and_then(|v| v.as_str())
                        && origin.ends_with("@newsletter")
                    {
                        *counts.entry(origin.to_string()).or_insert(0) += 1;
                    } else if !sender.is_empty() {
                        *raw_counts.entry(sender).or_insert(0) += 1;
                    }
                }
                for (sender, count) in raw_counts {
                    *counts.entry(sender.clone()).or_insert(0) += count;
                    if let Ok(Some(alt)) =
                        crate::lid::counterpart_chat_key(conn, device_id, &sender)
                    {
                        *counts.entry(alt).or_insert(0) += count;
                    }
                }

                // 2) Group statuses (GroupStatusMessage / GroupStatusMessageV2)
                let group_rows: Vec<(String, Option<Vec<u8>>, i32)> = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.like("%@g.us"))
                    .filter(m::revoked.eq(false))
                    .filter(m::timestamp_ms.ge(since_ms))
                    .filter(m::proto.is_not_null())
                    .select((m::chat_jid, m::proto, m::proto_codec))
                    .load::<(String, Option<Vec<u8>>, i32)>(conn)
                    .map_err(db_err)?;

                for (chat_jid, proto_bytes, proto_codec) in group_rows {
                    let Some(bytes) = proto_bytes else { continue };
                    let Ok(msg) = crate::storage_proto::decode_storage_proto(&bytes, proto_codec)
                    else {
                        continue;
                    };
                    if msg.group_status_message.is_set() || msg.group_status_message_v2.is_set() {
                        *counts.entry(chat_jid).or_insert(0) += 1;
                    }
                }

                // 3) Incoming group/channel statuses stored in #status-posts
                let post_ids: Vec<String> = m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::chat_jid.eq(POSTS))
                    .filter(m::revoked.eq(false))
                    .filter(m::timestamp_ms.ge(since_ms))
                    .select(m::msg_id)
                    .load::<String>(conn)
                    .map_err(db_err)?;

                for raw_id in post_ids {
                    if let Some(json_str) = raw_id.strip_prefix("~status/post/")
                        && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str)
                        && let Some(origin) = val.get("origin").and_then(|v| v.as_str())
                    {
                        *counts.entry(origin.to_string()).or_insert(0) += 1;
                    }
                }

                Ok(counts)
            })
            .await?;
        Ok(counts)
    }

    /// Fetch active (non-revoked, since `since_ms`) statuses across personal
    /// `status@broadcast`, `#status-posts` (incoming group/channel statuses),
    /// outgoing group statuses, and channel statuses. Returns `(origin_jid, StoredMessage)`.
    ///
    /// The per-source caps bound how many statuses are *returned*, never how
    /// many rows are scanned: origin and shape filtering happens before a
    /// source's cap is spent, paging through batches until the cap fills or
    /// the source runs out. A global `LIMIT` ahead of the filter let newer
    /// rows from other origins crowd out every matching status, so a
    /// filtered listing came back empty while the counts reported matches.
    pub async fn active_statuses(
        &self,
        since_ms: i64,
        origin_filter: Option<String>,
    ) -> Result<Vec<(String, StoredMessage)>> {
        let device_id = self.device_id();
        let rows: Vec<(String, StoredMessage)> = self
            .db()
            .read(move |conn| {
                use schema::messages::dsl as m;
                let mut out: Vec<(String, StoredMessage)> = Vec::new();
                let mut seen: std::collections::HashSet<(String, String)> =
                    std::collections::HashSet::new();
                let filter = origin_filter.as_deref();

                // 1) Personal status@broadcast. The filter may name the
                // broadcast itself or one author in it.
                if filter.is_none_or(|f| {
                    f == "status@broadcast" || f.ends_with("@s.whatsapp.net") || f.ends_with("@lid")
                }) {
                    let mut q = m::messages
                        .filter(m::device_id.eq(device_id))
                        .filter(m::chat_jid.eq("status@broadcast"))
                        .filter(m::revoked.eq(false))
                        .filter(m::timestamp_ms.ge(since_ms))
                        .into_boxed();
                    if let Some(author) = filter.filter(|f| *f != "status@broadcast") {
                        let keys = crate::lid::chat_key_candidates(conn, device_id, author)
                            .map_err(db_err)?;
                        q = q.filter(m::sender_jid.eq_any(keys));
                    }
                    let broadcast_rows = q
                        .order((m::timestamp_ms.desc(), m::id.desc()))
                        .limit(200)
                        .load::<MessageRow>(conn)
                        .map_err(db_err)?;
                    for row in broadcast_rows {
                        let stored: StoredMessage = row.into();
                        if seen.insert(("status@broadcast".into(), stored.id.clone())) {
                            out.push(("status@broadcast".into(), stored));
                        }
                    }
                }

                // 2) #status-posts (incoming group/channel statuses). The
                // origin lives inside the scoped message id, so it can only
                // be filtered after reading: page until the cap fills.
                {
                    let mut collected = 0usize;
                    let mut offset = 0i64;
                    while collected < 200 {
                        let post_rows = m::messages
                            .filter(m::device_id.eq(device_id))
                            .filter(m::chat_jid.eq(POSTS))
                            .filter(m::revoked.eq(false))
                            .filter(m::timestamp_ms.ge(since_ms))
                            .order((m::timestamp_ms.desc(), m::id.desc()))
                            .limit(200)
                            .offset(offset)
                            .load::<MessageRow>(conn)
                            .map_err(db_err)?;
                        let batch = post_rows.len();
                        offset += batch as i64;
                        for row in post_rows {
                            let raw_id = row.msg_id.clone();
                            let (origin, real_id) = if let Some(json_str) =
                                raw_id.strip_prefix("~status/post/")
                                && let Ok(val) = serde_json::from_str::<serde_json::Value>(json_str)
                            {
                                let orig = val
                                    .get("origin")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("status@broadcast")
                                    .to_string();
                                let rid = val
                                    .get("id")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or(&raw_id)
                                    .to_string();
                                (orig, rid)
                            } else {
                                ("status@broadcast".into(), raw_id)
                            };
                            if filter.is_some_and(|f| f != origin) {
                                continue;
                            }
                            let mut stored: StoredMessage = row.into();
                            stored.id = real_id.clone();
                            if seen.insert((origin.clone(), real_id)) {
                                out.push((origin, stored));
                                collected += 1;
                                if collected >= 200 {
                                    break;
                                }
                            }
                        }
                        if batch < 200 {
                            break;
                        }
                    }
                }

                // 3) Outgoing group statuses in @g.us. Origin is the chat
                // key, so it filters in SQL; the proto shape check still
                // needs batches, or ordinary proto-bearing messages in the
                // same group crowd the statuses out.
                if filter.is_none_or(|f| f.ends_with("@g.us")) {
                    let mut collected = 0usize;
                    let mut offset = 0i64;
                    while collected < 200 {
                        let mut q = m::messages
                            .filter(m::device_id.eq(device_id))
                            .filter(m::revoked.eq(false))
                            .filter(m::timestamp_ms.ge(since_ms))
                            .filter(m::proto.is_not_null())
                            .into_boxed();
                        q = match filter {
                            Some(group) => q.filter(m::chat_jid.eq(group.to_string())),
                            None => q.filter(m::chat_jid.like("%@g.us")),
                        };
                        let group_rows = q
                            .order((m::timestamp_ms.desc(), m::id.desc()))
                            .limit(200)
                            .offset(offset)
                            .load::<MessageRow>(conn)
                            .map_err(db_err)?;
                        let batch = group_rows.len();
                        offset += batch as i64;
                        for row in group_rows {
                            let is_gs = row
                                .proto
                                .as_deref()
                                .and_then(|b| {
                                    crate::storage_proto::decode_storage_proto(b, row.proto_codec)
                                        .ok()
                                })
                                .is_some_and(|msg| {
                                    msg.group_status_message.is_set()
                                        || msg.group_status_message_v2.is_set()
                                });
                            if is_gs {
                                let origin = row.chat_jid.clone();
                                let stored: StoredMessage = row.into();
                                if seen.insert((origin.clone(), stored.id.clone())) {
                                    out.push((origin, stored));
                                    collected += 1;
                                    if collected >= 200 {
                                        break;
                                    }
                                }
                            }
                        }
                        if batch < 200 {
                            break;
                        }
                    }
                }

                // 4) Channel statuses in @newsletter, same shape as groups.
                if filter.is_none_or(|f| f.ends_with("@newsletter")) {
                    let mut collected = 0usize;
                    let mut offset = 0i64;
                    while collected < 100 {
                        let mut q = m::messages
                            .filter(m::device_id.eq(device_id))
                            .filter(m::revoked.eq(false))
                            .filter(m::timestamp_ms.ge(since_ms))
                            .into_boxed();
                        q = match filter {
                            Some(channel) => q.filter(m::chat_jid.eq(channel.to_string())),
                            None => q.filter(m::chat_jid.like("%@newsletter")),
                        };
                        let nl_rows = q
                            .order((m::timestamp_ms.desc(), m::id.desc()))
                            .limit(200)
                            .offset(offset)
                            .load::<MessageRow>(conn)
                            .map_err(db_err)?;
                        let batch = nl_rows.len();
                        offset += batch as i64;
                        for row in nl_rows {
                            use wacore::proto_helpers::MessageExt as _;
                            let attributed = row.proto.as_deref()
                                .and_then(|bytes| crate::storage_proto::decode_storage_proto(bytes, row.proto_codec).ok())
                                .is_some_and(|message| message.context_info().is_some_and(|ctx| {
                                    ctx.status_attributions.iter().any(|a| a.r#type == Some(waproto::whatsapp::status_attribution::Type::NewsletterStatus))
                                }));
                            if attributed {
                                let origin = row.chat_jid.clone();
                                let stored: StoredMessage = row.into();
                                if seen.insert((origin.clone(), stored.id.clone())) {
                                    out.push((origin, stored));
                                    collected += 1;
                                    if collected >= 100 {
                                        break;
                                    }
                                }
                            }
                        }
                        if batch < 200 {
                            break;
                        }
                    }
                }

                out.sort_by_key(|a| std::cmp::Reverse(a.1.timestamp));
                Ok(out)
            })
            .await?;
        Ok(rows)
    }

    /// Recent outgoing stickers across the linked account's stored chats.
    pub async fn own_recent_stickers(&self) -> Result<Vec<StoredMessage>> {
        let device_id = self.device_id();
        let rows = self
            .db()
            .read(move |conn| {
                use schema::messages::dsl as m;
                m::messages
                    .filter(m::device_id.eq(device_id))
                    .filter(m::from_me.eq(true))
                    .filter(m::kind.eq("sticker"))
                    .filter(m::revoked.eq(false))
                    .filter(m::proto.is_not_null())
                    .order((m::timestamp_ms.desc(), m::id.desc()))
                    .limit(512)
                    .load::<MessageRow>(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(rows.into_iter().map(Into::into).collect())
    }

    /// One page of a chat's messages *after* a cursor, in the same oldest-first
    /// order a timeline is drawn in.
    ///
    /// The mirror of [`messages`](Self::messages): that one walks backwards
    /// from the newest row, this one walks forwards from a row the caller
    /// already holds. Both ends use the same tiebreak, or a page boundary
    /// inside a same-second run would skip or repeat rows.
    pub async fn messages_after(
        &self,
        chat: &Jid,
        after: MessageCursor,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        let limit = limit.max(0);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let device_id = self.device_id();
        let chat = chat.to_string();
        let messages: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let rows = fill_unique_after(conn, device_id, &keys, after, limit)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(messages)
    }
}

/// One page of `limit` *unique* rows, not `limit` raw ones.
///
/// A caller reads a short page as the start of the conversation and stops
/// asking, so a duplicate collapsed inside the page would end the history at
/// the split rather than at its beginning — and a page that serves the unread
/// tail would leave the messages it dropped out of `ReadTracker`, where their
/// receipts are owed. Each raw batch makes one indexed lookup for its stanza
/// ids across the chat's alias keys; that lets a
/// copy outside the raw limit contribute its folded timestamp and keeps it
/// from reappearing on a later page.
///
/// Both readers go through it: the single chat's page and the batch an attach
/// load asks for. Rows sharing an id collapse only when their authors are
/// proven equivalent; sender collisions remain separate bubbles.
fn fill_unique(
    conn: &mut SqliteConnection,
    device_id: i32,
    keys: &[String],
    before: Option<MessageCursor>,
    limit: i64,
) -> std::result::Result<Vec<MessageRow>, wacore::store::error::StoreError> {
    use schema::messages::dsl;
    let feed_keys = super::store::status_posts::page_keys(keys);
    let keys = feed_keys.as_deref().unwrap_or(keys);
    let mut kept: Vec<MessageRow> = Vec::new();
    let mut edit_source_ids = std::collections::HashMap::new();
    let mut saw_alias_copies = false;
    let page_cursor = before.clone();
    let mut before = before;
    while (kept.len() as i64) < limit {
        let wanted = limit - kept.len() as i64;
        let rows: Vec<MessageRow> = PageLimit {
            query: page_query(device_id, keys, before.as_ref())
                .order((dsl::timestamp_ms.desc(), dsl::id.desc())),
            limit: wanted,
        }
        .load(conn)
        .map_err(db_err)?;
        let exhausted = (rows.len() as i64) < wanted;
        before = rows.last().map(|row| MessageCursor {
            timestamp_ms: row.timestamp_ms,
            seq: row.id,
        });
        for (row, edit_source_id, has_alias_copies) in
            page_rows_with_copies(conn, device_id, keys, &rows)?
        {
            saw_alias_copies |= has_alias_copies;
            if key_is_before_page(&row, page_cursor.as_ref()) {
                push_unique_message(
                    conn,
                    device_id,
                    &mut kept,
                    &mut edit_source_ids,
                    row,
                    edit_source_id,
                )?;
            }
        }
        if !exhausted && limit > 0 && (kept.len() as i64) >= limit && saw_alias_copies {
            kept.sort_by_key(|row| std::cmp::Reverse((row.timestamp_ms, row.id)));
            let cutoff = kept[(limit - 1) as usize].timestamp_ms;
            let tied_rows = rows_at_timestamp(conn, device_id, keys, cutoff)?;
            for (row, edit_source_id, _) in
                page_rows_with_copies(conn, device_id, keys, &tied_rows)?
            {
                if key_is_before_page(&row, page_cursor.as_ref()) {
                    push_unique_message(
                        conn,
                        device_id,
                        &mut kept,
                        &mut edit_source_ids,
                        row,
                        edit_source_id,
                    )?;
                }
            }
        }
        if exhausted {
            break;
        }
    }
    kept.sort_by_key(|row| std::cmp::Reverse((row.timestamp_ms, row.id)));
    kept.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok(kept)
}

/// [`fill_unique`], walking forward instead of back.
///
/// A forward page is read as oldest-first, so the cursor advances upward and
/// the query is the ascending twin of [`page_query`]. The dedup is the same
/// one, for the same reason: a 1:1 chat's PN and LID rows are one logical
/// message, and returning both would spend two slots on one bubble — which
/// for a caller paging forward is a page that ends early and a cursor that
/// re-reads what it already had.
fn fill_unique_after(
    conn: &mut SqliteConnection,
    device_id: i32,
    keys: &[String],
    after: MessageCursor,
    limit: i64,
) -> std::result::Result<Vec<MessageRow>, wacore::store::error::StoreError> {
    use schema::messages::dsl;
    let feed_keys = super::store::status_posts::page_keys(keys);
    let keys = feed_keys.as_deref().unwrap_or(keys);
    let mut kept: Vec<MessageRow> = Vec::new();
    let mut edit_source_ids = std::collections::HashMap::new();
    let mut saw_alias_copies = false;
    let page_cursor = after.clone();
    let mut after = after;
    while (kept.len() as i64) < limit {
        let wanted = limit - kept.len() as i64;
        let rows: Vec<MessageRow> = PageLimit {
            query: page_query_after(device_id, keys, &after)
                .order((dsl::timestamp_ms.asc(), dsl::id.asc())),
            limit: wanted,
        }
        .load(conn)
        .map_err(db_err)?;
        let exhausted = (rows.len() as i64) < wanted;
        if let Some(last) = rows.last() {
            after = MessageCursor {
                timestamp_ms: last.timestamp_ms,
                seq: last.id,
            };
        }
        for (row, edit_source_id, has_alias_copies) in
            page_rows_with_copies(conn, device_id, keys, &rows)?
        {
            saw_alias_copies |= has_alias_copies;
            if key_is_after_page(&row, &page_cursor) {
                push_unique_message(
                    conn,
                    device_id,
                    &mut kept,
                    &mut edit_source_ids,
                    row,
                    edit_source_id,
                )?;
            }
        }
        if !exhausted && limit > 0 && (kept.len() as i64) >= limit && saw_alias_copies {
            kept.sort_by_key(|row| (row.timestamp_ms, row.id));
            let cutoff = kept[(limit - 1) as usize].timestamp_ms;
            let tied_rows = rows_at_timestamp(conn, device_id, keys, cutoff)?;
            for (row, edit_source_id, _) in
                page_rows_with_copies(conn, device_id, keys, &tied_rows)?
            {
                if key_is_after_page(&row, &page_cursor) {
                    push_unique_message(
                        conn,
                        device_id,
                        &mut kept,
                        &mut edit_source_ids,
                        row,
                        edit_source_id,
                    )?;
                }
            }
        }
        // `rows` was empty: the store is exhausted and the cursor did not
        // move, so another pass would ask the same question forever.
        if exhausted {
            break;
        }
    }
    kept.sort_by_key(|row| (row.timestamp_ms, row.id));
    kept.truncate(usize::try_from(limit).unwrap_or(usize::MAX));
    Ok(kept)
}

/// The rows of one page, before they are ordered and limited.
///
/// Written once because two readers ask for it — the page on its own, and the
/// page beside its unread tail — and a page boundary that differed between
/// them would be two different pages.
fn page_query<'a>(
    device_id: i32,
    keys: &[String],
    before: Option<&MessageCursor>,
) -> schema::messages::BoxedQuery<'a, diesel::sqlite::Sqlite> {
    use schema::messages::dsl;
    let mut query = dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(keys.to_vec())),
        )
        .into_boxed();
    if let Some(cursor) = before {
        // Give SQLite a time range it can seek in idx_messages_chat_time.
        // Within that range, time < bound OR id < seq is the exact same
        // non-null lexicographic boundary as time < bound OR
        // (time = bound AND id < seq), without rescanning newer timestamps.
        // A row-value comparison still scans a same-time run in bundled
        // SQLite 3.53.2 and does more VM work there than this scalar form.
        query = query.filter(
            dsl::timestamp_ms.le(cursor.timestamp_ms).and(
                dsl::timestamp_ms
                    .lt(cursor.timestamp_ms)
                    .or(dsl::id.lt(cursor.seq)),
            ),
        );
    }
    query
}

// The ascending twin must seek too, rather than scan from the oldest row.
fn page_query_after<'a>(
    device_id: i32,
    keys: &[String],
    after: &MessageCursor,
) -> schema::messages::BoxedQuery<'a, diesel::sqlite::Sqlite> {
    use schema::messages::dsl;
    dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(keys.to_vec()))
                .and(dsl::timestamp_ms.ge(after.timestamp_ms))
                .and(
                    dsl::timestamp_ms
                        .gt(after.timestamp_ms)
                        .or(dsl::id.gt(after.seq)),
                ),
        )
        .into_boxed()
}

/// Rows into messages, with the quotes the writer stripped filled back in.
///
/// The writer drops a reply's embedded snapshot when the parent is stored
/// locally and keeps only the linkage (stanza id, participant), so a read
/// has to rehydrate: find every stripped quote on the page, fetch the
/// parents, and inject the snapshots into the in-memory copies. One identity
/// resolution for every chat on the page plus one parent lookup per chat — a
/// page of fifty stripped replies costs chats + 1 statements, never fifty.
///
/// Replies whose parent is gone (or was never local) keep the bare linkage
/// the stripped row carries; resends always did. The injected snapshot is
/// never written back.
fn hydrate_quotes(
    conn: &mut SqliteConnection,
    device_id: i32,
    messages: &mut [StoredMessage],
) -> std::result::Result<(), wacore::store::error::StoreError> {
    use crate::storage_proto::{
        decode_storage_proto, inject_quoted, pick_quote_parent, quote_link, quote_snapshot,
    };

    struct Need {
        idx: usize,
        chat: String,
        stanza: String,
        participant: String,
    }
    let mut needs = Vec::new();
    for (idx, message) in messages.iter().enumerate() {
        let Some(decoded) = message.message.as_deref() else {
            continue;
        };
        // A snapshot still on the row, or no linkage at all: nothing to do.
        if quote_snapshot(decoded).is_some() {
            continue;
        }
        let Some(link) = quote_link(decoded) else {
            continue;
        };
        needs.push(Need {
            idx,
            chat: message.chat_jid.to_string(),
            stanza: link.stanza_id,
            participant: link.participant,
        });
    }
    if needs.is_empty() {
        return Ok(());
    }
    // One identity resolution for every chat on the page.
    let mut chats: Vec<String> = needs.iter().map(|need| need.chat.clone()).collect();
    chats.sort();
    chats.dedup();
    let candidates =
        crate::lid::chat_key_candidates_batch(conn, device_id, &chats).map_err(db_err)?;
    // One parent lookup per chat, then per-reply matching in memory.
    let mut by_chat: std::collections::HashMap<&str, Vec<&Need>> = std::collections::HashMap::new();
    for need in &needs {
        by_chat.entry(need.chat.as_str()).or_default().push(need);
    }
    // Complete alias components, resolved once per distinct participant and
    // only when its normalized exact author misses.
    let mut aliases: std::collections::HashMap<String, Vec<String>> =
        std::collections::HashMap::new();
    let mut own_participants: Option<Vec<String>> = None;
    for (chat, chat_needs) in by_chat {
        let keys = candidates
            .get(chat)
            .cloned()
            .unwrap_or_else(|| vec![chat.to_string()]);
        let stanzas: Vec<&str> = chat_needs
            .iter()
            .map(|need| need.stanza.as_str())
            .collect::<std::collections::HashSet<_>>()
            .into_iter()
            .collect();
        let mut parents: std::collections::HashMap<String, Vec<crate::storage_proto::ParentRow>> =
            std::collections::HashMap::new();
        for chunk in stanzas.chunks(BIND_CHUNK) {
            for row in parent_chunk(conn, device_id, &keys, chunk).map_err(db_err)? {
                parents.entry(row.msg_id.clone()).or_default().push(row);
            }
        }
        if parents.values().flatten().any(|row| row.from_me) && own_participants.is_none() {
            own_participants = Some(
                crate::store::message_identity::own_participant_jids(conn, device_id)
                    .map_err(db_err)?,
            );
        }
        let own_participant_keys = own_participants.as_deref().unwrap_or(&[]);
        for need in chat_needs {
            let rows: &[crate::storage_proto::ParentRow] =
                parents.get(&need.stanza).map(Vec::as_slice).unwrap_or(&[]);
            if !aliases.contains_key(&need.participant) {
                // Resolve the full component even when an exact row exists:
                // an equivalent copy may carry the tombstone, edit, or
                // recovered content that wins the storage merge.
                let aliases_for_participant = if need.participant.is_empty() {
                    Vec::new()
                } else {
                    crate::lid::chat_key_candidates(conn, device_id, &need.participant)
                        .unwrap_or_default()
                };
                aliases.insert(need.participant.clone(), aliases_for_participant);
            }
            let aliases_for_participant = aliases
                .get(&need.participant)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let Some(parent) = pick_quote_parent(
                rows,
                &need.participant,
                aliases_for_participant,
                own_participant_keys,
            ) else {
                continue;
            };
            let Some(bytes) = parent.proto.as_deref() else {
                continue;
            };
            let Ok(parent_msg) = decode_storage_proto(bytes, parent.codec) else {
                continue;
            };
            if let Some(message) = messages
                .get_mut(need.idx)
                .and_then(|message| message.message.as_deref_mut())
            {
                inject_quoted(message, &need.stanza, &parent_msg);
            }
        }
    }
    Ok(())
}

/// One page of parent rows: `(msg_id, sender, from_me, proto, codec)` for a
/// chunk of stanza ids under either storage identity of one chat.
fn parent_chunk(
    conn: &mut SqliteConnection,
    device_id: i32,
    keys: &[String],
    stanzas: &[&str],
) -> QueryResult<Vec<crate::storage_proto::ParentRow>> {
    use crate::storage_proto::ParentRow;
    use schema::messages::dsl;
    dsl::messages
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(keys.to_vec()))
                .and(dsl::msg_id.eq_any(stanzas.to_vec())),
        )
        .select((
            dsl::id,
            dsl::msg_id,
            dsl::sender_jid,
            dsl::from_me,
            dsl::text_content.is_not_null(),
            dsl::proto,
            dsl::proto_codec,
            dsl::edited_at_ms,
            dsl::revoked,
        ))
        .load::<(
            i64,
            String,
            String,
            bool,
            bool,
            Option<Vec<u8>>,
            i32,
            Option<i64>,
            bool,
        )>(conn)
        .map(|rows| {
            rows.into_iter()
                .map(
                    |(
                        id,
                        msg_id,
                        sender,
                        from_me,
                        text_present,
                        proto,
                        codec,
                        edited_at_ms,
                        revoked,
                    )| {
                        let proto_present = proto.is_some();
                        ParentRow {
                            id,
                            msg_id,
                            sender,
                            from_me,
                            text_present,
                            proto_present,
                            proto,
                            codec,
                            edited_at_ms,
                            revoked,
                        }
                    },
                )
                .collect()
        })
}

/// The conversion every read ends with: rows into messages, quotes
/// rehydrated. Runs inside the read closure, where the connection the
/// hydration queries need is still at hand.
pub(crate) fn finalize_messages(
    conn: &mut SqliteConnection,
    device_id: i32,
    rows: Vec<MessageRow>,
) -> std::result::Result<Vec<StoredMessage>, wacore::store::error::StoreError> {
    let mut messages: Vec<StoredMessage> = rows.into_iter().map(Into::into).collect();
    hydrate_quotes(conn, device_id, &mut messages)?;
    hydrate_channel_post_meta(conn, device_id, &mut messages)?;
    hydrate_pin_meta(conn, device_id, &mut messages)?;
    Ok(messages)
}

fn hydrate_pin_meta(
    conn: &mut SqliteConnection,
    device_id: i32,
    messages: &mut [StoredMessage],
) -> std::result::Result<(), wacore::store::error::StoreError> {
    if messages.is_empty() {
        return Ok(());
    }
    let now_ms = wacore::time::now_millis();
    let mut chat_jids: Vec<String> = messages.iter().map(|m| m.chat_jid.to_string()).collect();
    chat_jids.sort();
    chat_jids.dedup();
    let aliases =
        crate::lid::chat_key_candidates_batch(conn, device_id, &chat_jids).map_err(db_err)?;
    let mut all_keys: Vec<String> = aliases.values().flatten().cloned().collect();
    all_keys.sort();
    all_keys.dedup();

    let mut msg_ids: Vec<String> = messages.iter().map(|m| m.id.clone()).collect();
    msg_ids.sort();
    msg_ids.dedup();

    use schema::pin_in_chat_message::dsl;
    let mut active: HashMap<(String, String), (i64, Option<i64>)> = HashMap::new();
    for key_page in all_keys.chunks(BIND_CHUNK / 2) {
        let id_chunk = (BIND_CHUNK - key_page.len() - 1).max(1);
        for id_page in msg_ids.chunks(id_chunk) {
            let rows: Vec<(String, String, i64, Option<i64>)> = dsl::pin_in_chat_message
                .filter(dsl::device_id.eq(device_id))
                .filter(dsl::chat_jid.eq_any(key_page))
                .filter(dsl::target_msg_id.eq_any(id_page))
                .filter(dsl::pinned.eq(1))
                .filter(
                    dsl::expires_at_ms
                        .is_null()
                        .or(dsl::expires_at_ms.gt(now_ms)),
                )
                .select((
                    dsl::chat_jid,
                    dsl::target_msg_id,
                    dsl::pinned_at_ms,
                    dsl::expires_at_ms,
                ))
                .load(conn)
                .map_err(db_err)?;
            for (cj, mid, pat, exp) in rows {
                let entry = active.entry((cj, mid)).or_insert((pat, exp));
                if pat >= entry.0 {
                    *entry = (pat, exp);
                }
            }
        }
    }
    if active.is_empty() {
        return Ok(());
    }
    for msg in messages.iter_mut() {
        let cj = msg.chat_jid.to_string();
        let best = aliases
            .get(&cj)
            .into_iter()
            .flatten()
            .filter_map(|k| active.get(&(k.clone(), msg.id.clone())))
            .max_by_key(|(pat, _)| *pat);
        if let Some((_, exp)) = best {
            msg.pinned_until_ms = Some(exp.unwrap_or(i64::MAX));
        }
    }
    Ok(())
}

fn pin_kind_preview(kind: &str) -> &'static str {
    match kind {
        "image" => "Photo",
        "video" | "ptv" => "Video",
        "audio" | "ptt" => "Audio",
        "document" => "Document",
        "sticker" => "Sticker",
        "sticker_pack" => "Sticker pack",
        "poll" => "Poll",
        "location" => "Location",
        "contact" => "Contact",
        _ => "",
    }
}

fn load_pinned_messages_batch(
    conn: &mut SqliteConnection,
    device_id: i32,
    entry_jids: &[String],
    aliases: &HashMap<String, Vec<String>>,
    now_ms: i64,
) -> QueryResult<HashMap<String, Vec<PinnedMessage>>> {
    use schema::pin_in_chat_message::dsl;
    let mut all_keys: Vec<String> = aliases.values().flatten().cloned().collect();
    for jid in entry_jids {
        if !all_keys.contains(jid) {
            all_keys.push(jid.clone());
        }
    }
    all_keys.sort();
    all_keys.dedup();
    if all_keys.is_empty() {
        return Ok(HashMap::new());
    }

    type PinRow = (String, String, String, i64, Option<i64>);
    let mut pin_rows: Vec<PinRow> = Vec::new();
    for page in all_keys.chunks(BIND_CHUNK) {
        pin_rows.extend(
            dsl::pin_in_chat_message
                .filter(dsl::device_id.eq(device_id))
                .filter(dsl::chat_jid.eq_any(page))
                .filter(dsl::pinned.eq(1))
                .filter(
                    dsl::expires_at_ms
                        .is_null()
                        .or(dsl::expires_at_ms.gt(now_ms)),
                )
                .select((
                    dsl::chat_jid,
                    dsl::target_msg_id,
                    dsl::sender_jid,
                    dsl::pinned_at_ms,
                    dsl::expires_at_ms,
                ))
                .order(dsl::pinned_at_ms.desc())
                .load::<PinRow>(conn)?,
        );
    }
    if pin_rows.is_empty() {
        return Ok(HashMap::new());
    }

    // Map each storage key back to the requested entry JID(s).
    let mut key_to_entries: HashMap<String, Vec<String>> = HashMap::new();
    for entry_jid in entry_jids {
        if let Some(keys) = aliases.get(entry_jid) {
            for k in keys {
                key_to_entries
                    .entry(k.clone())
                    .or_default()
                    .push(entry_jid.clone());
            }
        } else {
            key_to_entries
                .entry(entry_jid.clone())
                .or_default()
                .push(entry_jid.clone());
        }
    }

    let mut target_ids: Vec<String> = pin_rows
        .iter()
        .map(|(_, mid, _, _, _)| mid.clone())
        .collect();
    target_ids.sort();
    target_ids.dedup();

    type MsgMetaRow = (String, String, String, bool, String, Option<String>, bool);
    let mut msg_meta: HashMap<(String, String), MsgMetaRow> = HashMap::new();
    for key_page in all_keys.chunks(BIND_CHUNK / 2) {
        let id_chunk = (BIND_CHUNK - key_page.len() - 1).max(1);
        for id_page in target_ids.chunks(id_chunk) {
            use schema::messages::dsl as m;
            let rows: Vec<MsgMetaRow> = m::messages
                .filter(m::rendition_parent_id.is_null())
                .filter(
                    m::device_id
                        .eq(device_id)
                        .and(m::chat_jid.eq_any(key_page))
                        .and(m::msg_id.eq_any(id_page)),
                )
                .select((
                    m::chat_jid,
                    m::msg_id,
                    m::sender_jid,
                    m::from_me,
                    m::kind,
                    m::text_content,
                    m::revoked,
                ))
                .load(conn)?;
            for row in rows {
                let k = (row.0.clone(), row.1.clone());
                msg_meta.entry(k).or_insert(row);
            }
        }
    }

    let mut sender_jids: Vec<String> = pin_rows
        .iter()
        .map(|(_, _, s, _, _)| s.clone())
        .chain(msg_meta.values().map(|(_, _, s, _, _, _, _)| s.clone()))
        .filter(|s| !s.is_empty())
        .collect();
    sender_jids.sort();
    sender_jids.dedup();

    let mut contact_names: HashMap<String, String> = HashMap::new();
    for page in sender_jids.chunks(BIND_CHUNK) {
        use schema::contacts::dsl as c;
        let rows: Vec<ContactRow> = c::contacts
            .filter(c::device_id.eq(device_id).and(c::jid.eq_any(page)))
            .select((
                c::jid,
                c::push_name,
                c::full_name,
                c::first_name,
                c::business_name,
            ))
            .load(conn)?;
        for (jid, push, full, first, biz) in rows {
            if let Some(name) = full
                .filter(|s| !s.trim().is_empty())
                .or_else(|| first.filter(|s| !s.trim().is_empty()))
                .or_else(|| push.filter(|s| !s.trim().is_empty()))
                .or_else(|| biz.filter(|s| !s.trim().is_empty()))
            {
                contact_names.insert(jid, name);
            }
        }
    }

    let mut by_entry: HashMap<String, HashMap<String, PinnedMessage>> = HashMap::new();
    for (row_chat, target_msg_id, pin_sender, pinned_at_ms, expires_at_ms) in pin_rows {
        let Some(targets) = key_to_entries.get(&row_chat) else {
            continue;
        };
        for entry_jid in targets {
            let candidate_keys = aliases.get(entry_jid).map(Vec::as_slice).unwrap_or(&[]);
            let found_msg = candidate_keys
                .iter()
                .chain(std::iter::once(&row_chat))
                .find_map(|k| msg_meta.get(&(k.clone(), target_msg_id.clone())));
            let (sender_jid, sender_name, preview) = match found_msg {
                Some((_, _, msg_sender, from_me, kind, text, revoked)) => {
                    let s_jid = if *from_me {
                        String::new()
                    } else if !msg_sender.is_empty() {
                        msg_sender.clone()
                    } else {
                        pin_sender.clone()
                    };
                    let s_name = if *from_me {
                        Some("You".to_string())
                    } else {
                        contact_names.get(&s_jid).cloned()
                    };
                    let preview = if *revoked {
                        "[Message deleted]".to_string()
                    } else if kind == "scheduled_message" {
                        // The stored text is the sender's pending projection,
                        // not a posted message a pin banner may quote.
                        "Scheduled message".to_string()
                    } else if let Some(t) = text.as_deref().filter(|s| !s.trim().is_empty()) {
                        t.to_string()
                    } else {
                        pin_kind_preview(kind).to_string()
                    };
                    (s_jid, s_name, preview)
                }
                None => {
                    let s_name = if pin_sender.is_empty() {
                        Some("You".to_string())
                    } else {
                        contact_names.get(&pin_sender).cloned()
                    };
                    (pin_sender.clone(), s_name, String::new())
                }
            };
            let pin = PinnedMessage {
                chat_jid: entry_jid.clone(),
                message_id: target_msg_id.clone(),
                sender_jid,
                sender_name,
                preview,
                pinned_at_ms,
                expires_at_ms,
            };
            let slot = by_entry
                .entry(entry_jid.clone())
                .or_default()
                .entry(target_msg_id.clone());
            match slot {
                std::collections::hash_map::Entry::Vacant(v) => {
                    v.insert(pin);
                }
                std::collections::hash_map::Entry::Occupied(mut o) => {
                    if pin.pinned_at_ms > o.get().pinned_at_ms {
                        o.insert(pin);
                    }
                }
            }
        }
    }

    Ok(by_entry
        .into_iter()
        .map(|(entry_jid, map)| {
            let mut pins: Vec<PinnedMessage> = map.into_values().collect();
            pins.sort_by(|a, b| {
                b.pinned_at_ms
                    .cmp(&a.pinned_at_ms)
                    .then_with(|| a.message_id.cmp(&b.message_id))
            });
            (entry_jid, pins)
        })
        .collect())
}

fn hydrate_channel_post_meta(
    conn: &mut SqliteConnection,
    device_id: i32,
    messages: &mut [StoredMessage],
) -> std::result::Result<(), wacore::store::error::StoreError> {
    let mut chat_jids: Vec<String> = Vec::new();
    let mut msg_ids: Vec<String> = Vec::new();
    for msg in messages.iter() {
        if msg.chat_jid.is_newsletter() {
            let cj = msg.chat_jid.to_string();
            if !chat_jids.contains(&cj) {
                chat_jids.push(cj);
            }
            msg_ids.push(msg.id.clone());
        }
    }
    if msg_ids.is_empty() {
        return Ok(());
    }
    use schema::channel_post_meta::dsl;
    let rows: Vec<(String, String, i64, Option<i64>)> = dsl::channel_post_meta
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(&chat_jids))
                .and(dsl::message_id.eq_any(&msg_ids)),
        )
        .select((
            dsl::chat_jid,
            dsl::message_id,
            dsl::server_id,
            dsl::views_count,
        ))
        .load(conn)
        .map_err(db_err)?;
    if rows.is_empty() {
        return Ok(());
    }
    let meta: std::collections::HashMap<(String, String), (u64, Option<u64>)> = rows
        .into_iter()
        .map(|(cj, mid, sid, views)| {
            (
                (cj, mid),
                (sid.max(0) as u64, views.and_then(|v| u64::try_from(v).ok())),
            )
        })
        .collect();
    for msg in messages.iter_mut() {
        if msg.chat_jid.is_newsletter()
            && let Some((sid, views)) = meta.get(&(msg.chat_jid.to_string(), msg.id.clone()))
        {
            msg.channel_server_id = Some(*sid);
            msg.views_count = *views;
        }
    }
    Ok(())
}

impl ChatStore {
    /// The newest page of each of several chats, in one read.
    ///
    /// The same statement [`messages`](Self::messages) runs, once per chat,
    /// on one connection inside one snapshot. A front end attaching asks for
    /// a hundred of these at once and the per-call cost — a permit, a
    /// blocking task, a transaction — was being paid a hundred times to run
    /// a hundred indexed lookups of a few microseconds each.
    ///
    /// Keyed by the JID string as passed, so a caller holding chat entries
    /// can look its own page back up. A chat with no rows is absent rather
    /// than empty; both mean the same thing to a caller using
    /// `unwrap_or_default`.
    ///
    /// A limit per chat rather than one for all of them, because the caller
    /// does not want the same number from each: a load that exists to serve a
    /// chat list wants the newest row of most chats and the unread tail of a
    /// few.
    pub async fn pages(
        &self,
        wanted: Vec<(Jid, i64)>,
    ) -> Result<HashMap<String, Vec<StoredMessage>>> {
        let device_id = self.device_id();
        let wanted: Vec<(String, i64)> = wanted
            .iter()
            .map(|(jid, limit)| (jid.to_string(), (*limit).max(0)))
            .collect();
        let pages: HashMap<String, Vec<StoredMessage>> = self
            .db()
            .read(move |conn| {
                // Every chat's other identity in one statement. Asked per
                // chat, this read paid a mapping query for each of them
                // inside the one snapshot it exists to hold.
                let chats: Vec<String> = wanted.iter().map(|(chat, _)| chat.clone()).collect();
                let candidates = crate::lid::chat_key_candidates_batch(conn, device_id, &chats)
                    .map_err(db_err)?;
                // Convert first and hydrate once across every chat, so the
                // quote parents resolve in one batched pass per chat rather
                // than one per page.
                let mut order: Vec<(String, usize)> = Vec::with_capacity(wanted.len());
                let mut flat: Vec<StoredMessage> = Vec::new();
                for (chat, limit) in wanted {
                    let keys = candidates
                        .get(&chat)
                        .cloned()
                        .unwrap_or_else(|| vec![chat.clone()]);
                    let rows = fill_unique(conn, device_id, &keys, None, limit)?;
                    if !rows.is_empty() {
                        order.push((chat, rows.len()));
                        flat.extend(rows.into_iter().map(StoredMessage::from));
                    }
                }
                hydrate_quotes(conn, device_id, &mut flat)?;
                hydrate_channel_post_meta(conn, device_id, &mut flat)?;
                hydrate_pin_meta(conn, device_id, &mut flat)?;
                let mut pages = HashMap::with_capacity(order.len());
                let mut rest = flat.into_iter();
                for (chat, count) in order {
                    pages.insert(chat, rest.by_ref().take(count).collect());
                }
                Ok(pages)
            })
            .await?;
        Ok(pages)
    }

    /// One page of the whole session's messages, every chat interleaved, newest
    /// arrival first. `after` is the cursor of the last row of the page you
    /// have; it yields the page after that one, which is the next batch of
    /// *older* arrivals.
    ///
    /// This is the read a reconciliation consumer wants — "everything that
    /// landed since I last looked, across all chats" — which the chat list plus
    /// [`messages`](Self::messages) can only answer by paging every thread.
    /// Each pass re-enters at the head and walks down until it recognizes what
    /// it already has; the cursor pages *within* a pass and is not carried
    /// across passes:
    ///
    /// ```ignore
    /// let mut after = None;
    /// loop {
    ///     let page = store.messages_by_arrival(after, 100).await?;
    ///     let Some(oldest) = page.last() else { break };
    ///     after = Some(oldest.into());
    ///     // Stop on content, never on a remembered `seq` — see below.
    ///     if page.iter().all(|m| already_stored(&m.chat_jid, &m.id)) { break }
    ///     // ... take the ones that are new ...
    /// }
    /// ```
    ///
    /// Two ways to get this wrong, both silent:
    ///
    /// Passing a remembered cursor as `after` does the opposite of what it
    /// reads like — it asks for rows *older* than that point, so the consumer
    /// walks back into its own history and never sees a new message.
    ///
    /// Stopping at a remembered `seq` skips messages. `seq` is the `id`
    /// column (`INTEGER PRIMARY KEY`), which SQLite assigns as `max(id) + 1`:
    /// deleting the newest message hands its number to the next arrival, and
    /// clearing a chat entirely restarts at 1. A `VACUUM` preserves the values
    /// (unlike the implicit rowid this column replaces), but the reuse cases
    /// still put a genuinely new message at or below a remembered value,
    /// where a watermark comparison reads it as already seen. Deleting and
    /// clearing are ordinary app-state events this store applies, so it is
    /// routine rather than a corner case. Compare content across passes —
    /// `(chat_jid, id)` is the stable identity.
    ///
    /// Equivalent to [`messages_by_arrival_in_range`](Self::messages_by_arrival_in_range)
    /// with no bounds.
    pub async fn messages_by_arrival(
        &self,
        after: Option<ArrivalCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        self.messages_by_arrival_in_range(after, None, None, limit)
            .await
    }

    /// The arrival feed restricted to a half-open wall-clock window,
    /// `since <= timestamp < until`. Either end may be `None` for unbounded.
    /// Sub-millisecond bounds are honored exactly; stored timestamps are whole
    /// milliseconds, so each end resolves to the first one at or after it.
    ///
    /// The window is a filter over the scan, not a seek: cost tracks the rows
    /// walked, not the rows returned, so a narrow window over an old part of a
    /// large store reads everything newer than it before yielding anything.
    /// Narrowing that would take a `(device_id, timestamp_ms)` index, which
    /// costs every message write; the feed itself does not need one.
    ///
    /// # Ordering
    ///
    /// Arrival, not timestamp — [`StoredMessage::seq`] descending. History-sync
    /// backfill inserts old conversations at new `seq`, so a poller keyed on
    /// `timestamp` would skip those rows forever while an arrival-keyed one
    /// sees them on its next pull. Paging runs newest-first because that is the
    /// direction a volatile cursor survives: every pass re-enters at the head,
    /// so nothing depends on a `seq` still meaning what it did last time.
    ///
    /// # Arrival, not change
    ///
    /// A tombstone or an undecryptable placeholder is a row like any other and
    /// appears here. A *mutation* of a row does not: an edit, a revoke, a star
    /// or a status change rewrites the row in place, and `seq` is assigned by
    /// the INSERT and survives every UPDATE, so a message the consumer has
    /// already walked past never resurfaces at the head no matter what happens
    /// to it afterwards. A consumer that has to track those subscribes to
    /// [`StoreChange::Messages`](crate::types::StoreChange::Messages) via
    /// [`ChatStore::subscribe`] and re-reads the chat it names; this feed
    /// answers "what has arrived", not "what has changed".
    ///
    /// # Cost
    ///
    /// A reverse walk of the `messages` B-tree, which is why the session-wide
    /// read needs no index of its own. The session's `device_id` rides along as
    /// a predicate, so a database file holding several devices walks past its
    /// siblings' rows to fill a page.
    pub async fn messages_by_arrival_in_range(
        &self,
        after: Option<ArrivalCursor>,
        since: Option<DateTime<Utc>>,
        until: Option<DateTime<Utc>>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        // A negative LIMIT means "unbounded" to SQLite; never let that happen.
        let limit = limit.max(0);
        let device_id = self.device_id();
        let since_ms = since.map(ceil_to_ms);
        let until_ms = until.map(ceil_to_ms);
        let messages: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let rows: Vec<MessageRow> =
                    arrival_page_query(device_id, after, since_ms, until_ms, limit)
                        .load(conn)
                        .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(messages)
    }

    /// The oldest stored message usable as a history anchor, if the chat has one.
    ///
    /// Membership notices and synced call logs have local IDs. A call sent
    /// as a message still carries a stanza ID the phone can resolve.
    pub async fn oldest_message(&self, chat: &Jid) -> Result<Option<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.to_string();
        let messages: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let rows: Vec<MessageRow> = dsl::messages
                    .filter(dsl::rendition_parent_id.is_null())
                    .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq_any(keys)))
                    .filter(phone_history_anchor())
                    .order((dsl::timestamp_ms.asc(), dsl::id.asc()))
                    .limit(1)
                    .load(conn)
                    .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(messages.into_iter().next())
    }

    /// Fallback anchor from `msg_secrets` when a chat has no rows in `messages`
    /// (for example after a `deleteChat` app-state replay left only orphaned
    /// secrets). Returns `(msg_id, sender_jid, timestamp_ms)`.
    pub async fn newest_msg_secret_anchor(
        &self,
        chat: &Jid,
    ) -> Result<Option<(String, String, i64)>> {
        let device_id = self.device_id();
        let chat = chat.to_string();
        self.db()
            .read(move |conn| {
                #[derive(diesel::QueryableByName)]
                struct SecretAnchor {
                    #[diesel(sql_type = diesel::sql_types::Text)]
                    msg_id: String,
                    #[diesel(sql_type = diesel::sql_types::Text)]
                    sender: String,
                    #[diesel(sql_type = diesel::sql_types::BigInt)]
                    message_ts: i64,
                }
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let mut best: Option<SecretAnchor> = None;
                for key in keys {
                    let row = diesel::sql_query(
                        "SELECT msg_id, sender, message_ts FROM msg_secrets \
                         WHERE device_id = ? AND chat = ? AND message_ts IS NOT NULL AND message_ts > 0 \
                         ORDER BY message_ts DESC LIMIT 1",
                    )
                    .bind::<diesel::sql_types::Integer, _>(device_id)
                    .bind::<diesel::sql_types::Text, _>(&key)
                    .get_result::<SecretAnchor>(conn)
                    .optional()
                    .map_err(db_err)?;
                    if let Some(candidate) = row
                        && best
                            .as_ref()
                            .is_none_or(|cur| candidate.message_ts > cur.message_ts)
                    {
                        best = Some(candidate);
                    }
                }
                Ok(best.map(|a| (a.msg_id, a.sender, a.message_ts.saturating_mul(1000))))
            })
            .await
            .map_err(Into::into)
    }

    /// Whether this account already submitted the played receipt or learned it
    /// from a linked device. Local-only playback does not set this bit.
    pub async fn audio_played_receipt_sent(&self, message: &StoredMessage) -> Result<bool> {
        if message.from_me {
            return Ok(false);
        }
        let device_id = self.device_id();
        let chat = message.chat_jid.to_non_ad_string();
        let sender = message.sender_jid.to_non_ad_string();
        let id = message.id.clone();
        self.db()
            .read(move |conn| {
                #[derive(diesel::QueryableByName)]
                struct Count {
                    #[diesel(sql_type = diesel::sql_types::BigInt)]
                    count: i64,
                }
                let aliases =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                for chat in aliases {
                    let rows = crate::store::message_identity::matching_rows(
                        conn, device_id, &chat, &id, false, &sender,
                    )
                    .map_err(db_err)?;
                    for row in rows {
                        let count = diesel::sql_query(
                            "SELECT count(*) AS count FROM audio_played_receipts \
                             WHERE device_id = ? AND message_row_id = ?",
                        )
                        .bind::<diesel::sql_types::Integer, _>(device_id)
                        .bind::<diesel::sql_types::BigInt, _>(row.id)
                        .get_result::<Count>(conn)
                        .map_err(db_err)?;
                        if count.count > 0 {
                            return Ok(true);
                        }
                    }
                }
                Ok(false)
            })
            .await
            .map_err(Into::into)
    }

    pub async fn message(&self, chat: &Jid, msg_id: &str) -> Result<Option<StoredMessage>> {
        self.message_by_ownership(chat, msg_id, None).await
    }

    /// One outgoing target, even when another group author reused its id.
    pub async fn own_message(&self, chat: &Jid, msg_id: &str) -> Result<Option<StoredMessage>> {
        self.message_by_ownership(chat, msg_id, Some(true)).await
    }

    async fn message_by_ownership(
        &self,
        chat: &Jid,
        msg_id: &str,
        from_me: Option<bool>,
    ) -> Result<Option<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.to_string();
        let msg_id = msg_id.to_owned();
        let messages: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let (partition, msg_id) =
                    storage_key(conn, device_id, &chat, &msg_id).map_err(db_err)?;
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, partition).map_err(db_err)?;
                let query = dsl::messages
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(keys))
                            .and(dsl::msg_id.eq(&msg_id)),
                    )
                    .into_boxed();
                let query = match from_me {
                    Some(from_me) => query.filter(dsl::from_me.eq(from_me)),
                    None => query,
                };
                let rows: Vec<MessageRow> = query.load(conn).map_err(db_err)?;
                let mut unique = Vec::new();
                let mut edit_source_ids = std::collections::HashMap::new();
                for row in rows {
                    let edit_source_id = row.edited_at_ms.map(|_| row.id);
                    push_unique_message(
                        conn,
                        device_id,
                        &mut unique,
                        &mut edit_source_ids,
                        row,
                        edit_source_id,
                    )?;
                }
                finalize_messages(conn, device_id, unique)
            })
            .await?;
        // `message()` names no sender, so same-id rows from two group
        // participants come back together; the page (which carries sender
        // identity) is the disambiguator.
        match <[StoredMessage; 1]>::try_from(messages) {
            Ok([message]) => Ok(Some(message)),
            Err(messages) if messages.is_empty() => Ok(None),
            Err(_) => Err(ChatStoreError::AmbiguousMessageId),
        }
    }

    /// A poll creation's secret from the library's `msg_secrets` index.
    ///
    /// The fallback when the stored proto carries no secret: rows compacted
    /// before poll votes existed had their secret-only envelope stripped,
    /// and history re-inserts never overwrite them, so those polls would
    /// otherwise stay unvotable forever. The library captures the secret
    /// into this same file at receive time (and seeds history in bulk),
    /// keyed by non-AD chat and sender exactly as derived here — the same
    /// derivation its own `MsgSecretEntry::new` uses, so the two cannot
    /// drift. `None` when no row is there (pruned, or never captured), in
    /// which case the vote is refused rather than guessed.
    /// Stored encrypted poll vote envelopes for a poll creation message across
    /// all known PN/LID aliases of `chat`, ordered by `sender_ts_ms ASC`.
    pub async fn poll_votes(&self, chat: &Jid, poll_msg_id: &str) -> Result<Vec<StoredPollVote>> {
        use schema::poll_votes::dsl;
        let device_id = self.device_id();
        let chat_key = chat.to_non_ad_string();
        let poll_msg_id = poll_msg_id.to_owned();
        let (rows, own_jid, keys): (Vec<PollVoteRow>, Option<String>, Vec<String>) = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_key).map_err(db_err)?;
                let own_jid =
                    crate::store::message_identity::own_jid_for_chat(conn, device_id, &chat_key)
                        .map_err(db_err)?;
                let rows = dsl::poll_votes
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(&keys))
                            .and(dsl::poll_msg_id.eq(&poll_msg_id)),
                    )
                    .select((
                        dsl::poll_msg_id,
                        dsl::voter_jid,
                        dsl::enc_payload,
                        dsl::enc_iv,
                        dsl::sender_ts_ms,
                    ))
                    .order(dsl::sender_ts_ms.asc())
                    .load(conn)
                    .map_err(db_err)?;
                Ok((rows, own_jid, keys))
            })
            .await?;
        Ok(stored_poll_votes(rows, own_jid.as_deref(), &keys)
            .into_iter()
            .map(|(_, vote)| vote)
            .collect())
    }

    /// Batched lookup of stored poll vote envelopes for multiple poll creation
    /// messages in `chat`, grouped by `poll_msg_id` and ordered by `sender_ts_ms ASC`.
    pub async fn poll_votes_for_messages(
        &self,
        chat: &Jid,
        poll_msg_ids: &[String],
    ) -> Result<HashMap<String, Vec<StoredPollVote>>> {
        if poll_msg_ids.is_empty() {
            return Ok(HashMap::new());
        }
        use schema::poll_votes::dsl;
        let device_id = self.device_id();
        let chat_key = chat.to_non_ad_string();
        let ids: Vec<String> = poll_msg_ids.to_vec();
        let (rows, own_jid, keys): (Vec<PollVoteRow>, Option<String>, Vec<String>) = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_key).map_err(db_err)?;
                let own_jid =
                    crate::store::message_identity::own_jid_for_chat(conn, device_id, &chat_key)
                        .map_err(db_err)?;
                let rows = dsl::poll_votes
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(&keys))
                            .and(dsl::poll_msg_id.eq_any(&ids)),
                    )
                    .select((
                        dsl::poll_msg_id,
                        dsl::voter_jid,
                        dsl::enc_payload,
                        dsl::enc_iv,
                        dsl::sender_ts_ms,
                    ))
                    .order(dsl::sender_ts_ms.asc())
                    .load(conn)
                    .map_err(db_err)?;
                Ok((rows, own_jid, keys))
            })
            .await?;
        let mut grouped: HashMap<String, Vec<StoredPollVote>> = HashMap::new();
        for (poll_msg_id, vote) in stored_poll_votes(rows, own_jid.as_deref(), &keys) {
            grouped.entry(poll_msg_id).or_default().push(vote);
        }
        Ok(grouped)
    }

    pub async fn event_responses(&self, chat: &Jid, event_id: &str) -> Result<Vec<StoredPollVote>> {
        Ok(self
            .event_responses_for_messages(chat, &[event_id.to_owned()])
            .await?
            .remove(event_id)
            .unwrap_or_default())
    }

    pub async fn event_responses_for_messages(
        &self,
        chat: &Jid,
        event_ids: &[String],
    ) -> Result<HashMap<String, Vec<StoredPollVote>>> {
        if event_ids.is_empty() {
            return Ok(HashMap::new());
        }
        use schema::event_responses::dsl;
        let device_id = self.device_id();
        let chat_key = chat.to_non_ad_string();
        let ids: Vec<String> = event_ids.to_vec();
        let (rows, own_jid, keys): (Vec<PollVoteRow>, Option<String>, Vec<String>) = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_key).map_err(db_err)?;
                let own_jid =
                    crate::store::message_identity::own_jid_for_chat(conn, device_id, &chat_key)
                        .map_err(db_err)?;
                let rows = dsl::event_responses
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(&keys))
                            .and(dsl::event_id.eq_any(&ids)),
                    )
                    .select((
                        dsl::event_id,
                        dsl::responder_jid,
                        dsl::enc_payload,
                        dsl::enc_iv,
                        dsl::sender_ts_ms,
                    ))
                    .order(dsl::sender_ts_ms.asc())
                    .load(conn)
                    .map_err(db_err)?;
                Ok((rows, own_jid, keys))
            })
            .await?;
        let mut grouped: HashMap<String, Vec<StoredPollVote>> = HashMap::new();
        for (event_id, vote) in stored_poll_votes(rows, own_jid.as_deref(), &keys) {
            grouped.entry(event_id).or_default().push(vote);
        }
        Ok(grouped)
    }

    pub async fn poll_secret(
        &self,
        chat: &Jid,
        sender: &Jid,
        msg_id: &str,
    ) -> Result<Option<Vec<u8>>> {
        let device_id = self.device_id();
        let chat_key = chat.to_non_ad_string();
        // Incoming direct messages use the peer; outgoing ones use our own
        // identity (and their history rows can have an empty sender). For
        // a direct-chat miss, look up by chat and message id without sender:
        // IDs are unique within that chat, while group chats must always
        // disambiguate by participant.
        let sender_key = if sender.is_same_chat_as(chat) {
            chat_key.clone()
        } else {
            sender.to_non_ad_string()
        };
        let direct = !chat.is_group();
        let msg_id = msg_id.to_owned();
        let secret = self
            .db()
            .read(move |conn| {
                #[derive(diesel::QueryableByName)]
                struct SecretRow {
                    #[diesel(sql_type = diesel::sql_types::Binary)]
                    secret: Vec<u8>,
                }
                // The message lookup accepts mapped PN/LID chat keys. The
                // library may have captured the secret before that mapping
                // was learned, so try those same keys here too.
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_key).map_err(db_err)?;
                for key in keys {
                    let row: Option<SecretRow> = diesel::sql_query(
                        "SELECT secret FROM msg_secrets WHERE device_id = ? AND chat = ? \
                         AND (sender = ? OR ?) AND msg_id = ? LIMIT 1",
                    )
                    .bind::<diesel::sql_types::Integer, _>(device_id)
                    .bind::<diesel::sql_types::Text, _>(&key)
                    .bind::<diesel::sql_types::Text, _>(&sender_key)
                    .bind::<diesel::sql_types::Bool, _>(direct)
                    .bind::<diesel::sql_types::Text, _>(&msg_id)
                    .get_result(conn)
                    .optional()
                    .map_err(db_err)?;
                    if let Some(row) = row {
                        return Ok(Some(row.secret));
                    }
                }
                Ok(None)
            })
            .await?;
        Ok(secret)
    }

    /// Resolve the same stored target author as a durable group reaction.
    pub async fn reaction_target_author(
        &self,
        chat: &Jid,
        id: &str,
        author: Option<&str>,
        source: &wacore::types::message::MessageSource,
        removal: bool,
    ) -> Result<Option<String>> {
        let device = self.device_id();
        let chat = chat.to_string();
        let id = id.to_owned();
        let author = author.map(str::to_owned);
        let reactor = if source.is_from_me {
            String::new()
        } else {
            source.sender.to_non_ad_string()
        };
        self.db()
            .read(move |conn| {
                let key = crate::store::reaction::reaction_key(
                    conn,
                    device,
                    &chat,
                    &id,
                    author.as_deref(),
                    &reactor,
                    removal,
                )
                .map_err(db_err)?;
                Ok(key.and_then(crate::store::reaction::ReactionKey::visible_author))
            })
            .await
            .map_err(Into::into)
    }

    /// The committed value for one reactor, including an empty withdrawal.
    /// A replay must not publish the stale payload the writer rejected.
    pub async fn stored_reaction(
        &self,
        chat: &Jid,
        id: &str,
        target_author: Option<&str>,
        source: &wacore::types::message::MessageSource,
    ) -> Result<Option<String>> {
        use schema::reactions::dsl as r;
        let device = self.device_id();
        let chat = chat.to_string();
        let id = id.to_owned();
        let author = target_author.map(str::to_owned);
        let sender = if source.is_from_me {
            String::new()
        } else {
            source.sender.to_non_ad_string()
        };
        Ok(self
            .db()
            .read(move |conn| {
                let keys = crate::lid::chat_key_candidates(conn, device, &chat).map_err(db_err)?;
                let author = crate::store::reaction::target_author(
                    conn,
                    device,
                    &chat,
                    &id,
                    author.as_deref(),
                )
                .map_err(db_err)?;
                let senders =
                    crate::lid::chat_key_candidates(conn, device, &sender).map_err(db_err)?;
                let rows = r::reactions
                    .filter(r::device_id.eq(device))
                    .filter(r::chat_jid.eq_any(keys))
                    .filter(r::msg_id.eq(id))
                    .filter(r::target_author.eq(author))
                    .filter(
                        r::sender_jid
                            .eq_any(&senders)
                            .or(r::sender_jid.like("%:%@%")),
                    )
                    .order((r::ts_ms.desc(), r::emoji.eq("").desc(), r::sender_jid.asc()))
                    .select((r::sender_jid, r::emoji))
                    .load_iter::<(String, String), diesel::connection::DefaultLoadingMode>(conn)
                    .map_err(db_err)?;
                for row in rows {
                    let (reactor, emoji) = row.map_err(db_err)?;
                    if senders.contains(&reactor)
                        || senders.contains(&crate::store::message_identity::stored_sender(
                            &reactor, false,
                        ))
                    {
                        return Ok(Some(emoji));
                    }
                }
                Ok(None)
            })
            .await?)
    }

    /// Every reaction on one message.
    ///
    /// The page query with a page of one, so there is a single statement to
    /// keep right: the identity keys a chat's rows may live under, and the
    /// ordering a repeated reaction from the same sender is resolved by.
    pub async fn reactions(&self, chat: &Jid, msg_id: &str) -> Result<Vec<ReactionEntry>> {
        Ok(self
            .reactions_for(chat, vec![msg_id.to_owned()])
            .await?
            .remove(msg_id)
            .unwrap_or_default())
    }

    /// Every reaction on a page of messages, keyed by message id.
    ///
    /// One query for the page rather than one per message. The per-message
    /// call is what a history load used to multiply out: a front end
    /// attaching asks for a hundred chats of fifty messages each, and each of
    /// those five thousand reads is a permit, a blocking task, a transaction
    /// and its own identity lookup — spent, for most rows, learning that a
    /// message has no reactions.
    ///
    /// Chunked, because the ids go in as bind parameters and SQLite has a
    /// ceiling on how many a statement may carry.
    pub async fn reactions_for(
        &self,
        chat: &Jid,
        msg_ids: Vec<String>,
    ) -> Result<HashMap<String, Vec<ReactionEntry>>> {
        use schema::reactions::dsl;
        if msg_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let device_id = self.device_id();
        let chat = chat.to_string();
        type ReactionRow = (String, String, String, i64, String, Option<Vec<u8>>);
        let rows: Vec<ReactionRow> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                let mut rows = Vec::new();
                for page in msg_ids.chunks(BIND_CHUNK) {
                    rows.extend(
                        dsl::reactions
                            .filter(diesel::dsl::sql::<diesel::sql_types::Bool>(
                                crate::store::reaction::UNAMBIGUOUS,
                            ))
                            .filter(
                                dsl::device_id
                                    .eq(device_id)
                                    .and(dsl::chat_jid.eq_any(keys.clone()))
                                    .and(dsl::msg_id.eq_any(page))
                                    .and(dsl::emoji.ne("")),
                            )
                            .select((
                                dsl::msg_id,
                                dsl::sender_jid,
                                dsl::emoji,
                                dsl::ts_ms,
                                dsl::target_author,
                                dsl::sticker_proto,
                            ))
                            .order(dsl::ts_ms.asc())
                            .load::<ReactionRow>(conn)
                            .map_err(db_err)?,
                    );
                }
                Ok(rows)
            })
            .await?;

        // Grouped here rather than by the query, because the order that
        // matters is the one within a message — the newest reaction from a
        // sender wins — and a chunked read cannot express it across pages.
        // Keyed by sender as well as by message, because the union covers
        // both halves of a PN/LID pair: until a split is merged the same
        // person's reaction can exist under either key, and one reactor would
        // otherwise be drawn twice. The rule is the writer's own — the newest
        // per sender wins.
        type ByReactor = HashMap<(String, String), (i64, ReactionEntry)>;
        let mut by_message: HashMap<String, ByReactor> = HashMap::new();
        for (msg_id, sender, emoji, ts, author, sticker_proto) in rows {
            let (sender_jid, count) = if let Some(rest) = sender.strip_prefix("count:") {
                let n_str = rest.split(':').next().unwrap_or("");
                let parsed = n_str.parse::<u64>().ok();
                (Jid::default(), parsed)
            } else {
                (parse_jid(&sender), None)
            };
            let entry = ReactionEntry {
                sticker_proto,
                target_author: (author != crate::store::reaction::UNSCOPED).then(|| author.clone()),
                sender_jid,
                emoji,
                timestamp: ms_to_utc(ts).unwrap_or_default(),
                count,
            };
            match by_message
                .entry(msg_id)
                .or_default()
                .entry((sender, author))
            {
                std::collections::hash_map::Entry::Occupied(mut held) => {
                    if held.get().0 <= ts {
                        held.insert((ts, entry));
                    }
                }
                std::collections::hash_map::Entry::Vacant(slot) => {
                    slot.insert((ts, entry));
                }
            }
        }
        Ok(by_message
            .into_iter()
            .map(|(msg_id, senders)| {
                let mut entries: Vec<ReactionEntry> =
                    senders.into_values().map(|(_, entry)| entry).collect();
                entries.sort_by_key(|entry| entry.timestamp);
                (msg_id, entries)
            })
            .collect())
    }

    /// Per-user receipts of one message (group "delivered to"/"read by").
    pub async fn receipts(&self, chat: &Jid, msg_id: &str) -> Result<Vec<ReceiptEntry>> {
        use schema::message_receipts::dsl;
        let device_id = self.device_id();
        let chat = chat.to_string();
        let msg_id = msg_id.to_owned();
        let rows: Vec<(String, i32, i64)> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat).map_err(db_err)?;
                dsl::message_receipts
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(keys))
                            .and(dsl::msg_id.eq(&msg_id)),
                    )
                    .select((dsl::user_jid, dsl::receipt_type, dsl::ts_ms))
                    .order(dsl::ts_ms.asc())
                    .load(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|(user, status, ts)| ReceiptEntry {
                user_jid: parse_jid(&user),
                status: MessageStatus::from_raw(status),
                timestamp: ms_to_utc(ts).unwrap_or_default(),
            })
            .collect())
    }

    /// Every durable avatar descriptor this account has, in one read.
    ///
    /// Read whole at startup rather than per chat: a page of a hundred chats
    /// asking per JID is a hundred permits and blocking tasks to learn which
    /// of them are showing the picture they had before the process restarted.
    /// The table holds one small row per chat at most.
    pub async fn avatar_descriptors(&self) -> Result<Vec<AvatarDescriptor>> {
        use schema::avatar_descriptors::dsl;
        let device_id = self.device_id();
        let rows: Vec<(String, String, String, i64)> = self
            .db()
            .read(move |conn| {
                dsl::avatar_descriptors
                    .filter(dsl::device_id.eq(device_id).and(dsl::picture_id.ne("")))
                    .select((
                        dsl::jid,
                        dsl::picture_id,
                        dsl::cache_key,
                        dsl::updated_at_ms,
                    ))
                    .load(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(jid, picture_id, cache_key, updated_at_ms)| AvatarDescriptor {
                    jid: parse_jid(&jid),
                    picture_id,
                    cache_key,
                    updated_at: ms_to_utc(updated_at_ms).unwrap_or_default(),
                },
            )
            .collect())
    }

    /// The durable avatar descriptors for these chats, in one read.
    ///
    /// The narrowed sibling of [`avatar_descriptors`](Self::avatar_descriptors),
    /// for the case that actually happens: a scoped reload is a receipt or an
    /// ack about one chat, and reading the whole account's descriptors to look
    /// up one row is a full scan and a hash map per acknowledgement. Batched
    /// the way every other keyed read here is, so the parameter ceiling is the
    /// same one.
    ///
    /// Resolve PN/LID aliases in a batch. The newest selection wins, including
    /// removal, while its original cache key keeps existing bytes addressable.
    pub async fn avatar_descriptors_for(&self, jids: &[String]) -> Result<Vec<AvatarDescriptor>> {
        use schema::avatar_descriptors::dsl;
        let device_id = self.device_id();
        let keys = jids.to_vec();
        let rows: Vec<(String, String, String, i64)> = self
            .db()
            .read(move |conn| {
                let aliases = crate::lid::chat_key_candidates_batch(conn, device_id, &keys)
                    .map_err(db_err)?;
                let mut candidates: Vec<String> = aliases.values().flatten().cloned().collect();
                candidates.sort();
                candidates.dedup();
                let mut by_jid: HashMap<String, (String, String, i64, i64)> = HashMap::new();
                for page in candidates.chunks(BIND_CHUNK) {
                    let rows: Vec<(String, String, String, i64, i64)> = dsl::avatar_descriptors
                        .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq_any(page)))
                        .select((
                            dsl::jid,
                            dsl::picture_id,
                            dsl::cache_key,
                            dsl::updated_at_ms,
                            dsl::seq,
                        ))
                        .load(conn)
                        .map_err(db_err)?;
                    for (jid, picture, cache, updated, seq) in rows {
                        by_jid.insert(jid, (picture, cache, updated, seq));
                    }
                }
                let rows = keys
                    .iter()
                    .filter_map(|key| {
                        let descriptor = aliases
                            .get(key)?
                            .iter()
                            .filter_map(|alias| {
                                by_jid
                                    .get(alias)
                                    .map(|descriptor| (descriptor, alias == key))
                            })
                            .max_by_key(|((picture, _, updated, seq), canonical)| {
                                (*seq, picture.is_empty(), *updated, *canonical)
                            })?
                            .0;
                        // Tombstones participate in ordering across aliases, then
                        // disappear from the public descriptor API.
                        (!descriptor.0.is_empty()).then(|| {
                            (
                                key.clone(),
                                descriptor.0.clone(),
                                descriptor.1.clone(),
                                descriptor.2,
                            )
                        })
                    })
                    .collect();
                Ok(rows)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(
                |(jid, picture_id, cache_key, updated_at_ms)| AvatarDescriptor {
                    jid: parse_jid(&jid),
                    picture_id,
                    cache_key,
                    updated_at: ms_to_utc(updated_at_ms).unwrap_or_default(),
                },
            )
            .collect())
    }

    pub async fn contact(&self, jid: &Jid) -> Result<Option<ContactEntry>> {
        use schema::contacts::dsl;
        let device_id = self.device_id();
        // Bare key, matching how the writers file contacts: a caller holding a
        // message's `sender` has the device on it.
        let jid_str = jid.to_non_ad_string();
        let row: Option<(ContactRow, Option<ContactLabels>)> = self
            .db()
            .read(move |conn| {
                let row: Option<ContactRow> = crate::point_lookup::First(
                    dsl::contacts
                        .filter(dsl::device_id.eq(device_id).and(dsl::jid.eq(&jid_str)))
                        .select((
                            dsl::jid,
                            dsl::push_name,
                            dsl::full_name,
                            dsl::first_name,
                            dsl::business_name,
                        )),
                )
                .get_result(conn)
                .optional()
                .map_err(db_err)?;
                let labels = match &row {
                    Some((jid, _, _, _, _)) => {
                        labels_for(conn, device_id, std::slice::from_ref(jid))?.remove(jid)
                    }
                    None => None,
                };
                Ok(row.map(|row| (row, labels)))
            })
            .await?;
        Ok(row.map(
            |((jid, push_name, full_name, first_name, business_name), labels)| {
                let (alias, tags) = labels.unwrap_or((None, Vec::new()));
                ContactEntry {
                    jid: parse_jid(&jid),
                    push_name,
                    full_name,
                    first_name,
                    business_name,
                    alias,
                    tags,
                }
            },
        ))
    }

    pub async fn contacts(&self, query: Option<String>, limit: i64) -> Result<Vec<ContactEntry>> {
        use schema::contacts::dsl;
        let device_id = self.device_id();
        let rows: (Vec<ContactRow>, HashMap<String, ContactLabels>) = self
            .db()
            .read(move |conn| {
                let mut q = dsl::contacts
                    .filter(dsl::device_id.eq(device_id))
                    .into_boxed();
                if let Some(search) = query {
                    let pattern = format!("%{search}%");
                    q = q.filter(
                        dsl::jid
                            .like(pattern.clone())
                            .or(dsl::full_name.like(pattern.clone()))
                            .or(dsl::push_name.like(pattern.clone()))
                            .or(dsl::first_name.like(pattern.clone()))
                            .or(dsl::business_name.like(pattern.clone()))
                            .or(dsl::jid.eq_any(
                                schema::contact_labels::table
                                    .filter(
                                        schema::contact_labels::device_id
                                            .eq(device_id)
                                            .and(schema::contact_labels::alias.like(pattern)),
                                    )
                                    .select(schema::contact_labels::jid),
                            )),
                    );
                }
                let rows: Vec<ContactRow> = q
                    .select((
                        dsl::jid,
                        dsl::push_name,
                        dsl::full_name,
                        dsl::first_name,
                        dsl::business_name,
                    ))
                    .limit(limit)
                    .load(conn)
                    .map_err(db_err)?;
                let keys: Vec<String> = rows.iter().map(|(jid, _, _, _, _)| jid.clone()).collect();
                let labels = labels_for(conn, device_id, &keys)?;
                Ok((rows, labels))
            })
            .await?;
        let (rows, labels) = rows;
        Ok(rows
            .into_iter()
            .map(|(jid, push_name, full_name, first_name, business_name)| {
                let (alias, tags) = labels.get(&jid).cloned().unwrap_or((None, Vec::new()));
                ContactEntry {
                    jid: parse_jid(&jid),
                    push_name,
                    full_name,
                    first_name,
                    business_name,
                    alias,
                    tags,
                }
            })
            .collect())
    }

    /// Set (or clear, with `None`) a contact's device-local alias.
    pub async fn set_contact_alias(&self, jid: &Jid, alias: Option<String>) -> Result<()> {
        use schema::contact_labels::dsl;
        let device_id = self.device_id();
        let jid = jid.to_non_ad_string();
        self.db()
            .run(move |conn| {
                diesel::insert_into(dsl::contact_labels)
                    .values((
                        dsl::device_id.eq(device_id),
                        dsl::jid.eq(&jid),
                        dsl::alias.eq(&alias),
                        dsl::tags.eq("[]"),
                    ))
                    .on_conflict((dsl::device_id, dsl::jid))
                    .do_update()
                    .set(dsl::alias.eq(&alias))
                    .execute(conn)
                    .map(|_| ())
                    .map_err(db_err)
            })
            .await?;
        Ok(())
    }

    /// Add a device-local tag to a contact. Idempotent.
    pub async fn tag_contact(&self, jid: &Jid, tag: String) -> Result<()> {
        let device_id = self.device_id();
        let jid = jid.to_non_ad_string();
        self.db()
            .run(move |conn| {
                let mut labels = read_labels(conn, device_id, &jid)?;
                if !labels.1.contains(&tag) {
                    labels.1.push(tag);
                }
                write_labels(conn, device_id, &jid, &labels)
            })
            .await?;
        Ok(())
    }

    /// Remove a device-local tag from a contact. Idempotent.
    pub async fn untag_contact(&self, jid: &Jid, tag: &str) -> Result<()> {
        let device_id = self.device_id();
        let jid = jid.to_non_ad_string();
        let tag = tag.to_string();
        self.db()
            .run(move |conn| {
                let mut labels = read_labels(conn, device_id, &jid)?;
                labels.1.retain(|t| *t != tag);
                write_labels(conn, device_id, &jid, &labels)
            })
            .await?;
        Ok(())
    }

    /// Sum of positive unread counters (ignores "marked unread" sentinels).
    pub async fn unread_total(&self) -> Result<i64> {
        use schema::chats::dsl;
        let device_id = self.device_id();
        let total: Option<i64> = self
            .db()
            .read(move |conn| {
                dsl::chats
                    .filter(dsl::device_id.eq(device_id).and(dsl::unread_count.gt(0)))
                    .select(diesel::dsl::sum(dsl::unread_count))
                    .first(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(total.unwrap_or(0))
    }

    /// Record where a downloaded media blob lives locally, keyed by content
    /// hash so identical files are stored once.
    pub async fn put_media_ref(
        &self,
        file_sha256: Vec<u8>,
        file_path: String,
        mime_type: Option<String>,
        size_bytes: Option<i64>,
    ) -> Result<()> {
        use schema::media_refs::dsl;
        let device_id = self.device_id();
        let now_ms = wacore::time::now_millis();
        self.db()
            .run(move |conn| {
                diesel::insert_into(dsl::media_refs)
                    .values((
                        dsl::device_id.eq(device_id),
                        dsl::file_sha256.eq(&file_sha256),
                        dsl::file_path.eq(&file_path),
                        dsl::mime_type.eq(&mime_type),
                        dsl::size_bytes.eq(size_bytes),
                        dsl::downloaded_at_ms.eq(now_ms),
                    ))
                    .on_conflict((dsl::device_id, dsl::file_sha256))
                    .do_update()
                    .set((
                        dsl::file_path.eq(&file_path),
                        dsl::mime_type.eq(&mime_type),
                        dsl::size_bytes.eq(size_bytes),
                        dsl::downloaded_at_ms.eq(now_ms),
                    ))
                    .execute(conn)
                    .map(|_| ())
                    .map_err(db_err)
            })
            .await?;
        Ok(())
    }

    pub async fn media_ref(&self, file_sha256: &[u8]) -> Result<Option<MediaRef>> {
        use schema::media_refs::dsl;
        let device_id = self.device_id();
        let sha = file_sha256.to_vec();
        let row: Option<MediaRefRow> = self
            .db()
            .read(move |conn| {
                dsl::media_refs
                    .filter(dsl::device_id.eq(device_id).and(dsl::file_sha256.eq(&sha)))
                    .select((
                        dsl::file_sha256,
                        dsl::file_path,
                        dsl::mime_type,
                        dsl::size_bytes,
                        dsl::downloaded_at_ms,
                    ))
                    .first(conn)
                    .optional()
                    .map_err(db_err)
            })
            .await?;
        Ok(row.map(
            |(file_sha256, file_path, mime_type, size_bytes, downloaded_at_ms)| MediaRef {
                file_sha256,
                file_path,
                mime_type,
                size_bytes,
                downloaded_at: ms_to_utc(downloaded_at_ms).unwrap_or_default(),
            },
        ))
    }

    /// The media copies of one message, scoped to its chat, direction and
    /// author. The parent need not be stored yet. Orphans also remain
    /// discoverable through `pending_media_messages` and by their own id.
    pub async fn media_renditions(
        &self,
        chat: &Jid,
        parent_id: &str,
        sender: &Jid,
        from_me: bool,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device = self.device_id();
        let (chat, id, sender) = (chat.to_string(), parent_id.to_owned(), sender.to_string());
        Ok(self
            .db()
            .read(move |conn| {
                let (partition, parents) = if chat != STATUS_BROADCAST_JID {
                    (chat.as_str(), vec![id])
                } else if let Some(key) = StatusPostKey::from_feed_id(&id) {
                    let ids = crate::store::status_posts::candidate_ids(conn, device, key)
                        .map_err(db_err)?;
                    (POSTS, ids)
                } else {
                    (
                        chat.as_str(),
                        vec![StatusPostKey::broadcast_wire_id(&id).to_owned()],
                    )
                };
                let keys =
                    crate::lid::chat_key_candidates(conn, device, partition).map_err(db_err)?;
                let rows = dsl::messages
                    .filter(dsl::device_id.eq(device))
                    .filter(dsl::chat_jid.eq_any(keys))
                    .filter(dsl::rendition_parent_id.eq_any(parents))
                    .filter(dsl::from_me.eq(from_me))
                    .filter(dsl::revoked.eq(false))
                    .order(dsl::id)
                    .load::<MessageRow>(conn)
                    .map_err(db_err)?;
                let mut unique = Vec::new();
                let mut edit_sources = HashMap::new();
                for row in rows {
                    if crate::store::message_identity::authors_match(
                        conn,
                        device,
                        from_me,
                        &sender,
                        row.from_me,
                        &row.sender_jid,
                    )
                    .map_err(db_err)?
                    {
                        let edit_source = row.edited_at_ms.map(|_| row.id);
                        push_unique_message(
                            conn,
                            device,
                            &mut unique,
                            &mut edit_sources,
                            row,
                            edit_source,
                        )?;
                    }
                }
                finalize_messages(conn, device, unique)
            })
            .await?)
    }

    /// Starred messages across every chat, newest first, paging before
    /// an exact `(timestamp, seq)` cursor — the page order's own
    /// tiebreak, so a boundary inside a same-second run neither skips
    /// nor repeats a row, and deleting the boundary row between pages
    /// cannot skip what shared its timestamp.
    pub async fn starred_messages(
        &self,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let limit = limit.max(0);
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let query = dsl::messages
                    .filter(dsl::rendition_parent_id.is_null())
                    .filter(dsl::device_id.eq(device_id).and(dsl::starred.eq(true)))
                    .into_boxed();
                let query = match before {
                    Some(cursor) => query.filter(
                        dsl::timestamp_ms
                            .lt(cursor.timestamp_ms)
                            .or(dsl::timestamp_ms
                                .eq(cursor.timestamp_ms)
                                .and(dsl::id.lt(cursor.seq))),
                    ),
                    None => query,
                };
                let rows: Vec<MessageRow> = query
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(limit)
                    .load(conn)
                    .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(rows)
    }

    /// Starred messages within a single chat (resolving PN/LID aliases),
    /// newest first, paging before the same exact cursor as
    /// [`Self::starred_messages`].
    pub async fn starred_messages_in_chat(
        &self,
        chat_jid: &str,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat_jid = chat_jid.to_owned();
        let limit = limit.max(0);
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_jid).map_err(db_err)?;
                let query = dsl::messages
                    .filter(dsl::rendition_parent_id.is_null())
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq_any(keys))
                            .and(dsl::starred.eq(true)),
                    )
                    .into_boxed();
                let query = match before {
                    Some(cursor) => query.filter(
                        dsl::timestamp_ms
                            .lt(cursor.timestamp_ms)
                            .or(dsl::timestamp_ms
                                .eq(cursor.timestamp_ms)
                                .and(dsl::id.lt(cursor.seq))),
                    ),
                    None => query,
                };
                let rows: Vec<MessageRow> = query
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(limit)
                    .load(conn)
                    .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(rows)
    }

    /// Active (non-expired, `pinned = 1`) pinned messages in a chat, newest pin first.
    pub async fn pinned_messages(&self, chat_jid: &str, now_ms: i64) -> Result<Vec<PinnedMessage>> {
        let device_id = self.device_id();
        let chat_jid = chat_jid.to_owned();
        let pins = self
            .db()
            .read(move |conn| {
                let entry_jids = vec![chat_jid.clone()];
                let aliases = crate::lid::chat_key_candidates_batch(conn, device_id, &entry_jids)
                    .map_err(db_err)?;
                let mut map =
                    load_pinned_messages_batch(conn, device_id, &entry_jids, &aliases, now_ms)
                        .map_err(db_err)?;
                Ok(map.remove(&chat_jid).unwrap_or_default())
            })
            .await?;
        Ok(pins)
    }

    /// Shared media, documents, or link messages in a chat, newest first,
    /// paging before an exact `(timestamp, seq)` cursor.
    ///
    /// The cursor carries the boundary row's arrival sequence, so deleting
    /// the boundary message between pages cannot skip the remaining
    /// attachments that share its timestamp — the failure of naming the
    /// boundary by message id and looking its row back up. Build it from
    /// the last item of the previous page (`MessageCursor::from`).
    ///
    /// For `SharedMediaFilter::Links`, candidate rows are verified with
    /// `oxidezap_core::find_message_links` so false-positive `www.` substrings
    /// never pollute the gallery.
    pub async fn shared_media_before(
        &self,
        chat_jid: &str,
        tab: SharedMediaFilter,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat_jid = chat_jid.to_owned();
        let limit = limit.max(0);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_jid).map_err(db_err)?;
                let feed_keys = super::store::status_posts::page_keys(&keys);
                let keys = feed_keys.as_deref().unwrap_or(&keys);
                let selected: Vec<MessageRow> = match tab {
                    SharedMediaFilter::Media | SharedMediaFilter::Docs => {
                        let kinds: &[&str] = match tab {
                            SharedMediaFilter::Media => &["image", "video", "ptv"],
                            _ => &["document"],
                        };
                        let q = dsl::messages
                            .filter(dsl::rendition_parent_id.is_null())
                            .filter(dsl::revoked.eq(false))
                            .filter(
                                dsl::device_id
                                    .eq(device_id)
                                    .and(dsl::chat_jid.eq_any(keys.to_vec()))
                                    .and(dsl::kind.eq_any(kinds)),
                            )
                            .into_boxed();
                        // Strictly before the cursor in the page order
                        // `(timestamp_ms, id)`, on every tab.
                        let q = match before {
                            Some(cursor) => q.filter(
                                dsl::timestamp_ms
                                    .lt(cursor.timestamp_ms)
                                    .or(dsl::timestamp_ms
                                        .eq(cursor.timestamp_ms)
                                        .and(dsl::id.lt(cursor.seq))),
                            ),
                            None => q,
                        };
                        q.order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                            .limit(limit)
                            .load(conn)
                            .map_err(db_err)?
                    }
                    SharedMediaFilter::Links => {
                        let mut kept: Vec<MessageRow> = Vec::new();
                        let mut cursor: Option<MessageCursor> = before;
                        while (kept.len() as i64) < limit {
                            let batch_size = (limit - kept.len() as i64).max(16);
                            let q = dsl::messages
                                .filter(dsl::rendition_parent_id.is_null())
                                .filter(dsl::revoked.eq(false))
                                .filter(
                                    dsl::device_id
                                        .eq(device_id)
                                        .and(dsl::chat_jid.eq_any(keys.to_vec()))
                                        .and(
                                            dsl::kind
                                                .ne("scheduled_message")
                                                .and(dsl::text_content.is_not_null()),
                                        )
                                        .and(
                                            dsl::text_content
                                                .like("%http://%")
                                                .or(dsl::text_content.like("%https://%"))
                                                .or(dsl::text_content.like("%www.%")),
                                        ),
                                )
                                .into_boxed();
                            let q = match &cursor {
                                Some(cursor) => q.filter(
                                    dsl::timestamp_ms
                                        .lt(cursor.timestamp_ms)
                                        .or(dsl::timestamp_ms
                                            .eq(cursor.timestamp_ms)
                                            .and(dsl::id.lt(cursor.seq))),
                                ),
                                None => q,
                            };
                            let batch: Vec<MessageRow> = q
                                .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                                .limit(batch_size)
                                .load(conn)
                                .map_err(db_err)?;
                            let exhausted = (batch.len() as i64) < batch_size;
                            if let Some(last) = batch.last() {
                                cursor = Some(MessageCursor {
                                    timestamp_ms: last.timestamp_ms,
                                    seq: last.id,
                                });
                            }
                            for row in batch {
                                let has_links = row.text_content.as_deref().is_some_and(|t| {
                                    !oxidezap_core::find_message_links(t).is_empty()
                                });
                                if has_links {
                                    kept.push(row);
                                    if (kept.len() as i64) >= limit {
                                        break;
                                    }
                                }
                            }
                            if exhausted {
                                break;
                            }
                        }
                        kept
                    }
                };
                finalize_messages(conn, device_id, selected)
            })
            .await?;
        Ok(rows)
    }

    /// [`shared_media_before`](Self::shared_media_before) for callers that
    /// still name the boundary by `(before_ms, before_id)`.
    ///
    /// When the boundary row still exists this is exact. When it was
    /// deleted between pages its sequence is unrecoverable from the id, so
    /// the page re-includes that timestamp's remaining rows — a caller
    /// deduping by message id sees repeats, never the silent skip of every
    /// same-timestamp attachment the old `timestamp_ms < before_ms`
    /// fallback produced. Prefer the cursor form.
    pub async fn shared_media(
        &self,
        chat_jid: &str,
        tab: SharedMediaFilter,
        before_ms: Option<i64>,
        before_id: Option<&str>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let before = match (before_ms, before_id) {
            (Some(ts), Some(mid)) => {
                let device_id = self.device_id();
                let chat_jid_owned = chat_jid.to_owned();
                let mid = mid.to_owned();
                let row_id: Option<i64> = self
                    .db()
                    .read(move |conn| {
                        let keys =
                            crate::lid::chat_key_candidates(conn, device_id, &chat_jid_owned)
                                .map_err(db_err)?;
                        let feed_keys = super::store::status_posts::page_keys(&keys);
                        let keys = feed_keys.as_deref().unwrap_or(&keys);
                        dsl::messages
                            .filter(dsl::rendition_parent_id.is_null())
                            .filter(
                                dsl::device_id
                                    .eq(device_id)
                                    .and(dsl::chat_jid.eq_any(keys.to_vec()))
                                    .and(dsl::timestamp_ms.eq(ts))
                                    .and(dsl::msg_id.eq(&mid)),
                            )
                            .select(dsl::id)
                            .order(dsl::id.asc())
                            .first(conn)
                            .optional()
                            .map_err(db_err)
                    })
                    .await?;
                Some(MessageCursor {
                    timestamp_ms: ts,
                    // Deleted boundary: include the whole timestamp rather
                    // than skipping its unseen remainder.
                    seq: row_id.unwrap_or(i64::MAX),
                })
            }
            (Some(ts), None) => Some(MessageCursor {
                timestamp_ms: ts,
                seq: i64::MIN,
            }),
            _ => None,
        };
        self.shared_media_before(chat_jid, tab, before, limit).await
    }

    /// Cross-chat shared media, docs, or links across all 1:1 and group chats
    /// (including archived chats), strictly excluding Status (`status@broadcast`),
    /// Channels (`@newsletter`), and Broadcast lists (`@broadcast`).
    pub async fn shared_media_all_before(
        &self,
        tab: SharedMediaFilter,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let limit = limit.max(0);
        if limit == 0 {
            return Ok(Vec::new());
        }
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let selected: Vec<MessageRow> = match tab {
                    SharedMediaFilter::Media | SharedMediaFilter::Docs => {
                        let kinds: &[&str] = match tab {
                            SharedMediaFilter::Media => &["image", "video", "ptv"],
                            _ => &["document"],
                        };
                        let q = dsl::messages
                            .filter(dsl::rendition_parent_id.is_null())
                            .filter(dsl::revoked.eq(false))
                            .filter(dsl::device_id.eq(device_id))
                            .filter(
                                dsl::chat_jid
                                    .like("%@s.whatsapp.net")
                                    .or(dsl::chat_jid.like("%@lid"))
                                    .or(dsl::chat_jid.like("%@g.us")),
                            )
                            .filter(dsl::kind.eq_any(kinds))
                            .into_boxed();
                        let q = match before {
                            Some(cursor) => q.filter(
                                dsl::timestamp_ms
                                    .lt(cursor.timestamp_ms)
                                    .or(dsl::timestamp_ms
                                        .eq(cursor.timestamp_ms)
                                        .and(dsl::id.lt(cursor.seq))),
                            ),
                            None => q,
                        };
                        q.order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                            .limit(limit)
                            .load(conn)
                            .map_err(db_err)?
                    }
                    SharedMediaFilter::Links => {
                        let mut kept: Vec<MessageRow> = Vec::new();
                        let mut cursor: Option<MessageCursor> = before;
                        while (kept.len() as i64) < limit {
                            let batch_size = (limit - kept.len() as i64).max(16);
                            let q = dsl::messages
                                .filter(dsl::rendition_parent_id.is_null())
                                .filter(dsl::revoked.eq(false))
                                .filter(dsl::device_id.eq(device_id))
                                .filter(
                                    dsl::chat_jid
                                        .like("%@s.whatsapp.net")
                                        .or(dsl::chat_jid.like("%@lid"))
                                        .or(dsl::chat_jid.like("%@g.us")),
                                )
                                .filter(dsl::kind.ne("scheduled_message"))
                                .filter(dsl::text_content.is_not_null())
                                .filter(
                                    dsl::text_content
                                        .like("%http://%")
                                        .or(dsl::text_content.like("%https://%"))
                                        .or(dsl::text_content.like("%www.%")),
                                )
                                .into_boxed();
                            let q = match &cursor {
                                Some(cursor) => q.filter(
                                    dsl::timestamp_ms
                                        .lt(cursor.timestamp_ms)
                                        .or(dsl::timestamp_ms
                                            .eq(cursor.timestamp_ms)
                                            .and(dsl::id.lt(cursor.seq))),
                                ),
                                None => q,
                            };
                            let batch: Vec<MessageRow> = q
                                .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                                .limit(batch_size)
                                .load(conn)
                                .map_err(db_err)?;
                            let exhausted = (batch.len() as i64) < batch_size;
                            if let Some(last) = batch.last() {
                                cursor = Some(MessageCursor {
                                    timestamp_ms: last.timestamp_ms,
                                    seq: last.id,
                                });
                            }
                            for row in batch {
                                let has_links = row.text_content.as_deref().is_some_and(|t| {
                                    !oxidezap_core::find_message_links(t).is_empty()
                                });
                                if has_links {
                                    kept.push(row);
                                    if (kept.len() as i64) >= limit {
                                        break;
                                    }
                                }
                            }
                            if exhausted {
                                break;
                            }
                        }
                        kept
                    }
                };
                finalize_messages(conn, device_id, selected)
            })
            .await?;
        Ok(rows)
    }

    /// Group chats that `contact_jid` (or its PN/LID aliases) has participated in.
    pub async fn common_groups(&self, contact_jid: &str) -> Result<Vec<ChatEntry>> {
        use schema::chats::dsl as c;
        use schema::messages::dsl as m;
        let device_id = self.device_id();
        let contact_jid = contact_jid.to_owned();
        let rows: Vec<ChatRow> = self
            .db()
            .read(move |conn| {
                let contact_keys = crate::lid::chat_key_candidates(conn, device_id, &contact_jid)
                    .map_err(db_err)?;
                if contact_keys.is_empty() {
                    return Ok(Vec::new());
                }
                c::chats
                    .filter(c::device_id.eq(device_id))
                    .filter(c::jid.like("%@g.us"))
                    .filter(diesel::dsl::exists(
                        m::messages.filter(
                            m::device_id
                                .eq(device_id)
                                .and(m::chat_jid.eq(c::jid))
                                .and(m::from_me.eq(false))
                                .and(m::sender_jid.eq_any(contact_keys)),
                        ),
                    ))
                    .order((c::last_message_ts.desc(), c::jid.desc()))
                    .limit(100)
                    .load(conn)
                    .map_err(db_err)
            })
            .await?;
        let mut entries: Vec<ChatEntry> = rows.into_iter().map(Into::into).collect();
        self.hydrate_chat_entries(&mut entries).await?;
        entries.retain(|e| !e.channel_info.as_ref().is_some_and(|info| !info.following));
        Ok(entries)
    }

    /// Ordered list of favorite chat JIDs from App State.
    pub async fn favorites(&self) -> Result<Vec<String>> {
        use schema::app_favorites::dsl;
        let device_id = self.device_id();
        Ok(self
            .db()
            .read(move |conn| {
                dsl::app_favorites
                    .filter(dsl::device_id.eq(device_id))
                    .order(dsl::position.asc())
                    .select(dsl::chat_jid)
                    .load(conn)
                    .map_err(db_err)
            })
            .await?)
    }

    /// All active (non-deleted) App State labels.
    pub async fn all_labels(&self) -> Result<Vec<LabelEntry>> {
        use schema::app_labels::dsl;
        let device_id = self.device_id();
        let rows: Vec<(String, String, i32, Option<i32>)> = self
            .db()
            .read(move |conn| {
                dsl::app_labels
                    .filter(dsl::device_id.eq(device_id).and(dsl::deleted.eq(0)))
                    .select((dsl::label_id, dsl::name, dsl::color, dsl::predefined_id))
                    .order((dsl::name.asc(), dsl::label_id.asc()))
                    .load(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(rows
            .into_iter()
            .map(|(id, name, color, predefined_id)| LabelEntry {
                id,
                name,
                color: color.max(0) as u32,
                predefined_id,
            })
            .collect())
    }

    /// Synced App State label IDs associated with a chat (excluding deleted labels).
    pub async fn chat_label_ids(&self, chat_jid: &str) -> Result<Vec<String>> {
        use schema::chat_label_associations::dsl;
        let device_id = self.device_id();
        let chat_jid = chat_jid.to_owned();
        let rows: Vec<String> = self
            .db()
            .read(move |conn| {
                let keys =
                    crate::lid::chat_key_candidates(conn, device_id, &chat_jid).map_err(db_err)?;
                let deleted: std::collections::HashSet<String> =
                    schema::app_labels::dsl::app_labels
                        .filter(
                            schema::app_labels::dsl::device_id
                                .eq(device_id)
                                .and(schema::app_labels::dsl::deleted.ne(0)),
                        )
                        .select(schema::app_labels::dsl::label_id)
                        .load::<String>(conn)
                        .map_err(db_err)?
                        .into_iter()
                        .collect();
                let raw: Vec<String> = dsl::chat_label_associations
                    .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq_any(keys)))
                    .order((dsl::updated_ms.asc(), dsl::label_id.asc()))
                    .select(dsl::label_id)
                    .load(conn)
                    .map_err(db_err)?;
                let mut out = Vec::new();
                for id in raw {
                    if !deleted.contains(&id) && !out.contains(&id) {
                        out.push(id);
                    }
                }
                Ok(out)
            })
            .await?;
        Ok(rows)
    }

    /// Poll creation messages, optionally scoped to one chat, newest first.
    ///
    /// The rows carry the creation proto votes were cast against; tallies
    /// live in the vote messages, not here.
    pub async fn poll_messages(
        &self,
        chat: Option<&Jid>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        self.poll_messages_page(chat, None, limit).await
    }

    /// One page of poll creations, newest first. The cursor is the oldest
    /// row already scanned, allowing callers to skip unsupported poll variants
    /// without letting them consume a supported-results limit.
    pub async fn poll_messages_page(
        &self,
        chat: Option<&Jid>,
        before: Option<MessageCursor>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.map(ToString::to_string);
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let mut query = dsl::messages
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::kind.eq(MessageKind::Poll.as_str())),
                    )
                    .into_boxed();
                if let Some(chat) = &chat {
                    let keys =
                        crate::lid::chat_key_candidates(conn, device_id, chat).map_err(db_err)?;
                    query = query.filter(dsl::chat_jid.eq_any(keys));
                }
                if let Some(cursor) = before {
                    query = query.filter(
                        dsl::timestamp_ms
                            .lt(cursor.timestamp_ms)
                            .or(dsl::timestamp_ms
                                .eq(cursor.timestamp_ms)
                                .and(dsl::id.lt(cursor.seq))),
                    );
                }
                let rows: Vec<MessageRow> = query
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(limit.max(0))
                    .load(conn)
                    .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(rows)
    }

    /// How much history the store holds, per chat or account-wide.
    pub async fn message_coverage(&self, chat: Option<&Jid>) -> Result<MessageCoverage> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.map(ToString::to_string);
        let (count, oldest, newest): (i64, Option<i64>, Option<i64>) = self
            .db()
            .read(move |conn| {
                let mut query = dsl::messages
                    .filter(dsl::rendition_parent_id.is_null())
                    .filter(dsl::device_id.eq(device_id))
                    .into_boxed();
                if let Some(chat) = &chat {
                    let keys =
                        crate::lid::chat_key_candidates(conn, device_id, chat).map_err(db_err)?;
                    query = query.filter(dsl::chat_jid.eq_any(keys));
                }
                query
                    .select((
                        diesel::dsl::count_star(),
                        diesel::dsl::min(dsl::timestamp_ms),
                        diesel::dsl::max(dsl::timestamp_ms),
                    ))
                    .first(conn)
                    .map_err(db_err)
            })
            .await?;
        Ok(MessageCoverage {
            stored_count: count.max(0) as u64,
            oldest_ms: oldest,
            newest_ms: newest,
        })
    }

    /// Drop the stored payload of revoked messages, keeping the tombstone row.
    ///
    /// The row stays so the timeline keeps its "message deleted" marker; only
    /// the proto blob — the bytes nobody can render anymore — is released.
    /// Returns how many rows were emptied.
    pub async fn purge_revoked_payload(&self, chat: Option<&Jid>) -> Result<u64> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.map(ToString::to_string);
        let purged = self
            .db()
            .run(move |conn| {
                let mut query = diesel::update(
                    dsl::messages.filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::revoked.eq(true))
                            .and(dsl::proto.is_not_null()),
                    ),
                )
                .into_boxed();
                if let Some(chat) = &chat {
                    let keys =
                        crate::lid::chat_key_candidates(conn, device_id, chat).map_err(db_err)?;
                    query = query.filter(dsl::chat_jid.eq_any(keys));
                }
                let purged = query
                    .set(dsl::proto.eq(None::<Vec<u8>>))
                    .execute(conn)
                    .map(|n| n as u64)
                    .map_err(db_err)?;
                Ok(purged)
            })
            .await?;
        Ok(purged)
    }

    /// Messages carrying media, optionally scoped to one chat, newest first.
    ///
    /// Whether the bytes are already on disk is the media cache's to say, not
    /// the row's: this names the candidates a backfill downloads.
    pub async fn pending_media_messages(
        &self,
        chat: Option<&Jid>,
        limit: i64,
    ) -> Result<Vec<StoredMessage>> {
        use schema::messages::dsl;
        let device_id = self.device_id();
        let chat = chat.map(ToString::to_string);
        let kinds = [
            MessageKind::Image.as_str(),
            MessageKind::Video.as_str(),
            MessageKind::VideoNote.as_str(),
            MessageKind::Audio.as_str(),
            MessageKind::VoiceNote.as_str(),
            MessageKind::Document.as_str(),
            MessageKind::Sticker.as_str(),
        ];
        let rows: Vec<StoredMessage> = self
            .db()
            .read(move |conn| {
                let mut query = dsl::messages
                    .filter(dsl::device_id.eq(device_id).and(dsl::kind.eq_any(kinds)))
                    .into_boxed();
                if let Some(chat) = &chat {
                    let keys =
                        crate::lid::chat_key_candidates(conn, device_id, chat).map_err(db_err)?;
                    let keys = crate::store::status_posts::page_keys(&keys).unwrap_or(keys);
                    query = query.filter(dsl::chat_jid.eq_any(keys));
                }
                let rows: Vec<MessageRow> = query
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(limit.max(0))
                    .load(conn)
                    .map_err(db_err)?;
                finalize_messages(conn, device_id, rows)
            })
            .await?;
        Ok(rows)
    }

    /// Delete chat rows that hold no messages. Returns how many were removed.
    ///
    /// Empty rows accumulate from notifications about chats whose history
    /// never materialized; dropping them is what `chats cleanup` and group
    /// pruning both mean on this side.
    pub async fn cleanup_empty_chats(&self) -> Result<u64> {
        use schema::chats::dsl as chats;
        use schema::messages::dsl as messages;
        let device_id = self.device_id();
        let removed = self
            .db()
            .run(move |conn| {
                let removed = diesel::delete(
                    chats::chats.filter(
                        chats::device_id
                            .eq(device_id)
                            .and(diesel::dsl::not(diesel::dsl::exists(
                                messages::messages.filter(
                                    messages::device_id.eq(device_id).and(
                                        messages::chat_jid.eq(chats::jid).or(chats::jid
                                            .eq(STATUS_BROADCAST_JID)
                                            .and(messages::chat_jid.eq(POSTS))),
                                    ),
                                ),
                            ))),
                    ),
                )
                .execute(conn)
                .map(|n| n as u64)
                .map_err(db_err)?;
                Ok(removed)
            })
            .await?;
        Ok(removed)
    }
}

/// Media, document, link, audio and starred counts for one chat.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ChatMediaStats {
    pub media: u32,
    pub docs: u32,
    pub links: u32,
    pub audio: u32,
    pub starred: u32,
}

#[cfg(test)]
mod tests {
    use super::{ArrivalCursor, arrival_page_query};
    use diesel::prelude::*;
    use diesel::query_builder::{AstPass, Query, QueryFragment, QueryId};
    use diesel::sqlite::Sqlite;
    use diesel_migrations::{EmbeddedMigrations, MigrationHarness, embed_migrations};

    const MIGRATIONS: EmbeddedMigrations = embed_migrations!("migrations");

    #[test]
    fn page_limit_preserves_integer_domain_and_one_sql_shape() {
        use crate::schema::messages::dsl;
        use diesel::connection::SimpleConnection;
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        conn.batch_execute(
            "CREATE TABLE messages(id INTEGER PRIMARY KEY, device_id INTEGER NOT NULL, \
             chat_jid TEXT NOT NULL, timestamp_ms BIGINT NOT NULL, rendition_parent_id TEXT); \
             CREATE INDEX idx_messages_chat_time ON messages(device_id,chat_jid,timestamp_ms); \
             INSERT INTO messages(id,device_id,chat_jid,timestamp_ms) VALUES \
             (-9223372036854775808,1,'primary',-9223372036854775808), \
             (1,1,'primary',10),(2,1,'alias',10),(3,2,'primary',10), \
             (9223372036854775807,1,'primary',9223372036854775807)",
        )
        .unwrap();
        let cursor = super::MessageCursor {
            timestamp_ms: 10,
            seq: 2,
        };
        let keys = vec![
            "primary".to_string(),
            "alias".to_string(),
            "x'); DROP TABLE messages; --".to_string(),
        ];
        for forward in [false, true] {
            let query = || {
                if forward {
                    super::page_query_after(1, &keys, &cursor)
                        .order((dsl::timestamp_ms.asc(), dsl::id.asc()))
                        .select(dsl::id)
                } else {
                    super::page_query(1, &keys, Some(&cursor))
                        .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                        .select(dsl::id)
                }
            };
            let mut sql_shape = None;
            for limit in [
                i64::MIN,
                -1,
                0,
                1,
                8,
                50,
                400,
                i32::MAX as i64,
                i32::MAX as i64 + 1,
                i64::MAX,
            ] {
                let expected: Vec<i64> = query().limit(limit).load(&mut conn).unwrap();
                let limited = super::PageLimit {
                    query: query(),
                    limit,
                };
                let sql = rendered(&limited);
                assert!(sql.ends_with(" LIMIT CAST(? AS INTEGER)"), "{sql}");
                assert_eq!(sql_shape.get_or_insert_with(|| sql.clone()), &sql);
                let actual: Vec<i64> = limited.load(&mut conn).unwrap();
                assert_eq!(actual, expected, "forward={forward}, limit={limit}");
            }
        }
    }

    #[derive(diesel::QueryableByName)]
    struct PlanRow {
        #[diesel(sql_type = diesel::sql_types::Text)]
        detail: String,
    }

    /// Production SQL and row decoding, without async pool/alias lookup or proto
    /// hydration. Setup is outside the timed interval. All data are synthetic.
    #[test]
    #[ignore = "release cursor-seek measurement"]
    fn cursor_seek_workload() {
        use crate::schema::messages::dsl;
        use diesel::sql_types::Text;
        let size: i64 = std::env::var("PAGING_ROWS")
            .unwrap_or_else(|_| "200000".into())
            .parse()
            .unwrap();
        let case = std::env::var("PAGING_CASE").unwrap_or_else(|_| "deep".into());
        let direction = std::env::var("PAGING_DIRECTION").unwrap_or_else(|_| "backward".into());
        let iterations: usize = std::env::var("PAGING_ITERATIONS")
            .unwrap_or_else(|_| "128".into())
            .parse()
            .unwrap();
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        diesel::sql_query("CREATE TABLE device (id INTEGER PRIMARY KEY)")
            .execute(&mut conn)
            .unwrap();
        diesel::sql_query("CREATE TABLE lid_pn_mapping (device_id INTEGER NOT NULL, lid TEXT NOT NULL, phone_number TEXT NOT NULL)")
            .execute(&mut conn)
            .unwrap();
        conn.run_pending_migrations(MIGRATIONS).unwrap();
        diesel::sql_query("INSERT INTO device VALUES (1), (2)")
            .execute(&mut conn)
            .unwrap();
        let time_expr = if case == "ties" {
            "1700000000000"
        } else {
            "1700000000000 + (i / 20) * 1000"
        };
        let chat_expr = if case == "aliases" {
            "CASE WHEN i % 2 = 0 THEN 'primary' ELSE 'alias' END"
        } else {
            "'primary'"
        };
        diesel::sql_query(format!(
            "WITH RECURSIVE n(i) AS (SELECT 1 UNION ALL SELECT i+1 FROM n WHERE i < {size}) \
             INSERT INTO messages(device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind, text_content, proto) \
             SELECT 1, {chat_expr}, printf('SYN-%d', i), 'synthetic', {time_expr}, 'text', \
             printf('Synthetic message %d', i), zeroblob(128) FROM n"
        )).execute(&mut conn).unwrap();
        diesel::sql_query("INSERT INTO messages(device_id, chat_jid, msg_id, sender_jid, timestamp_ms, kind, text_content, proto) \
             SELECT 2, chat_jid, msg_id, sender_jid, timestamp_ms, kind, text_content, proto FROM messages WHERE device_id=1")
            .execute(&mut conn).unwrap();
        let position = match case.as_str() {
            "head" => size - 100,
            "middle" => size / 2,
            _ => 100,
        };
        let cursor = super::MessageCursor {
            timestamp_ms: if case == "ties" {
                1_700_000_000_000
            } else {
                1_700_000_000_000 + (position / 20) * 1000
            },
            seq: position,
        };
        let keys = if case == "aliases" {
            vec!["primary".into(), "alias".into()]
        } else {
            vec!["primary".into()]
        };
        let read = |conn: &mut SqliteConnection| -> Vec<super::MessageRow> {
            if direction == "forward" {
                super::page_query_after(1, &keys, &cursor)
                    .order((dsl::timestamp_ms.asc(), dsl::id.asc()))
                    .limit(50)
                    .load(conn)
                    .unwrap()
            } else {
                super::page_query(1, &keys, Some(&cursor))
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(50)
                    .load(conn)
                    .unwrap()
            }
        };
        let first = read(&mut conn);
        let expected: Vec<i64> = if direction == "forward" {
            (position + 1..=position + 50).collect()
        } else {
            (position - 50..position).rev().collect()
        };
        assert_eq!(first.iter().map(|row| row.id).collect::<Vec<_>>(), expected);
        let ticks = || {
            std::fs::read_to_string("/proc/self/stat")
                .ok()
                .and_then(|s| {
                    let fields: Vec<_> = s.rsplit_once(')')?.1.split_whitespace().collect();
                    Some(
                        fields.get(11)?.parse::<u64>().ok()?
                            + fields.get(12)?.parse::<u64>().ok()?,
                    )
                })
        };
        let cpu_before = ticks();
        let start = wacore::time::Instant::now();
        for _ in 0..iterations {
            let rows = read(&mut conn);
            assert_eq!(rows.iter().map(|row| row.id).collect::<Vec<_>>(), expected);
            std::hint::black_box(rows);
        }
        let elapsed_ns = start.elapsed().as_nanos();
        let cpu_ticks = ticks()
            .zip(cpu_before)
            .map(|(after, before)| after - before);
        println!(
            "cursor workload rows={size} case={case} direction={direction} iterations={iterations} elapsed_ns={elapsed_ns} cpu_ticks={cpu_ticks:?}"
        );
        #[derive(QueryableByName)]
        struct Version {
            #[diesel(sql_type = Text)]
            version: String,
        }
        let version: Version = diesel::sql_query("SELECT sqlite_version() AS version")
            .get_result(&mut conn)
            .unwrap();
        println!("sqlite_version={}", version.version);
    }

    #[derive(QueryId)]
    struct Explain<Q>(Q);

    impl<Q> Query for Explain<Q> {
        type SqlType = diesel::sql_types::Untyped;
    }

    impl<Q: QueryFragment<Sqlite>> QueryFragment<Sqlite> for Explain<Q> {
        fn walk_ast<'b>(&'b self, mut out: AstPass<'_, 'b, Sqlite>) -> QueryResult<()> {
            out.push_sql("EXPLAIN QUERY PLAN ");
            self.0.walk_ast(out)
        }
    }

    impl<Q> RunQueryDsl<SqliteConnection> for Explain<Q> {}

    /// Explain the Diesel query with the same SQL and bindings it uses at runtime.
    fn plan(query: impl QueryFragment<Sqlite> + QueryId) -> String {
        let mut conn = SqliteConnection::establish(":memory:").expect("in-memory sqlite");
        // Production opens this parent through whatsapp-rust before the chat
        // store runs. This planner test uses Diesel directly, so provide the
        // smallest equivalent parent schema instead of weakening the FK
        // migration just for a query-plan fixture.
        diesel::sql_query("CREATE TABLE device (id INTEGER PRIMARY KEY)")
            .execute(&mut conn)
            .expect("device parent");
        diesel::sql_query("CREATE TABLE lid_pn_mapping (device_id INTEGER NOT NULL, lid TEXT NOT NULL, phone_number TEXT NOT NULL)")
            .execute(&mut conn)
            .expect("mapping parent for the repair-generation triggers");
        conn.run_pending_migrations(MIGRATIONS).expect("migrate");
        let rows: Vec<PlanRow> = Explain(query).load(&mut conn).expect("explain");
        rows.into_iter()
            .map(|row| row.detail)
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn rendered(
        query: &impl diesel::query_builder::QueryFragment<diesel::sqlite::Sqlite>,
    ) -> String {
        let debug = diesel::debug_query::<diesel::sqlite::Sqlite, _>(query).to_string();
        // `debug_query` appends the bind list after the statement.
        match debug.split_once(" -- binds") {
            Some((sql, _)) => sql.to_string(),
            None => debug,
        }
    }

    #[test]
    fn message_cursors_seek_into_the_time_index_in_both_directions() {
        use crate::schema::messages::dsl;
        let cursor = super::MessageCursor {
            timestamp_ms: 42,
            seq: 17,
        };
        let keys = vec!["synthetic".to_string()];
        for details in [
            plan(
                super::page_query(1, &keys, Some(&cursor))
                    .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                    .limit(50),
            ),
            plan(
                super::page_query_after(1, &keys, &cursor)
                    .order((dsl::timestamp_ms.asc(), dsl::id.asc()))
                    .limit(50),
            ),
        ] {
            assert!(details.contains("idx_messages_chat_time"), "{details}");
            assert!(
                details.contains("timestamp_ms"),
                "cursor must constrain the time index, got {details}"
            );
            assert!(
                !details.contains("TEMP B-TREE"),
                "single-key pages must not sort: {details}"
            );
        }
    }

    #[test]
    fn cursor_bounds_match_lexicographic_order_and_account_scope() {
        use crate::schema::messages::dsl;
        use diesel::sql_types::{BigInt, Integer, Text};
        let mut conn = SqliteConnection::establish(":memory:").unwrap();
        diesel::sql_query("CREATE TABLE messages(id INTEGER PRIMARY KEY, device_id INTEGER NOT NULL, chat_jid TEXT NOT NULL, timestamp_ms BIGINT NOT NULL, rendition_parent_id TEXT)")
            .execute(&mut conn).unwrap();
        let mut rows = Vec::new();
        for (i, id) in [
            i64::MIN,
            -10,
            -1,
            0,
            1,
            2,
            3,
            4,
            5,
            6,
            7,
            8,
            9,
            10,
            11,
            i64::MAX,
        ]
        .into_iter()
        .enumerate()
        {
            let timestamp = [i64::MIN, -1, 0, 1, i64::MAX][i % 5];
            let device = if i % 4 == 0 { 2 } else { 1 };
            let chat = if i % 3 == 0 { "alias" } else { "primary" };
            diesel::sql_query(
                "INSERT INTO messages(id,device_id,chat_jid,timestamp_ms) VALUES (?, ?, ?, ?)",
            )
            .bind::<BigInt, _>(id)
            .bind::<Integer, _>(device)
            .bind::<Text, _>(chat)
            .bind::<BigInt, _>(timestamp)
            .execute(&mut conn)
            .unwrap();
            rows.push((timestamp, id, device, chat));
        }
        for keys in [
            vec!["primary".to_string()],
            vec!["primary".to_string(), "alias".to_string()],
        ] {
            for timestamp in [i64::MIN, -1, 0, 1, i64::MAX] {
                for seq in [i64::MIN, -1, 0, 2, i64::MAX] {
                    let cursor = super::MessageCursor {
                        timestamp_ms: timestamp,
                        seq,
                    };
                    for forward in [false, true] {
                        let mut expected: Vec<_> = rows
                            .iter()
                            .filter(|row| {
                                row.2 == 1
                                    && keys.iter().any(|key| key == row.3)
                                    && if forward {
                                        (row.0, row.1) > (timestamp, seq)
                                    } else {
                                        (row.0, row.1) < (timestamp, seq)
                                    }
                            })
                            .map(|row| (row.0, row.1))
                            .collect();
                        expected.sort();
                        if !forward {
                            expected.reverse();
                        }
                        expected.truncate(3);
                        let actual: Vec<i64> = if forward {
                            super::page_query_after(1, &keys, &cursor)
                                .order((dsl::timestamp_ms.asc(), dsl::id.asc()))
                                .select(dsl::id)
                                .limit(3)
                                .load(&mut conn)
                                .unwrap()
                        } else {
                            super::page_query(1, &keys, Some(&cursor))
                                .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
                                .select(dsl::id)
                                .limit(3)
                                .load(&mut conn)
                                .unwrap()
                        };
                        assert_eq!(
                            actual,
                            expected.into_iter().map(|(_, id)| id).collect::<Vec<_>>()
                        );
                    }
                }
            }
        }
    }

    /// The chatless server-ack lookup keeps its index after the index goes
    /// partial (`WHERE from_me = TRUE`).
    ///
    /// Same shape as the chatless branch of `resolve_server_ack_message`
    /// (`store/ack.rs`): device-wide, outbound only. The partial index only
    /// shrinks the ack path if the planner actually enters it for the bound
    /// `from_me = ?` diesel emits — this is the test that notices if it
    /// stops. (Every other `msg_id` lookup is chat-scoped and served by the
    /// identity UNIQUE autoindex, which is why narrowing this one is safe.)
    #[test]
    fn chatless_ack_uses_the_partial_by_id_index() {
        use crate::schema::messages::dsl;
        let query = dsl::messages
            .filter(
                dsl::device_id
                    .eq(1)
                    .and(dsl::msg_id.eq("m"))
                    .and(dsl::from_me.eq(true)),
            )
            .select((dsl::chat_jid, dsl::timestamp_ms))
            .limit(2);
        let plan = plan(query);
        assert!(
            plan.contains("USING INDEX idx_messages_by_id")
                || plan.contains("USING COVERING INDEX idx_messages_by_id"),
            "chatless ack must enter the partial index, got:\n{plan}"
        );
        assert!(
            !plan.contains("TEMP B-TREE"),
            "chatless ack must not sort, got:\n{plan}"
        );
    }

    /// The whole point of ordering the feed by arrival: SQLite answers it by
    /// walking the `messages` B-tree backwards — a plain reverse `SCAN`, or a
    /// `SEARCH ... USING INTEGER PRIMARY KEY` that seeks to the cursor first —
    /// so a page costs no index and no sort.
    ///
    /// Left to itself the planner does the opposite: the identity UNIQUE
    /// autoindex leads with `device_id`, so it enters there and pays a temp
    /// B-tree to recover arrival order, turning every page into a full sort
    /// of the device's messages. That is what the `+device_id` in the query
    /// prevents, and this is the test that notices if it stops working.
    /// (The partial `idx_messages_by_id` is not a candidate here — it needs
    /// a `from_me` predicate — but the autoindex is, so the guard stays.)
    #[test]
    fn arrival_page_reads_the_table_in_arrival_order_without_sorting() {
        for (label, cursor, since_ms) in [
            ("first page", None, None),
            ("resumed page", Some(ArrivalCursor { seq: 4_096 }), None),
            ("windowed page", None, Some(1_700_000_000_000)),
        ] {
            let plan = plan(arrival_page_query(1, cursor, since_ms, None, 50));
            assert!(
                // Any `INDEX`, not just `USING INDEX`: SQLite also spells the
                // regressed plans `USING COVERING INDEX` and `USING AUTOMATIC
                // COVERING INDEX`, and the plans this test wants name neither
                // (`INTEGER PRIMARY KEY` is the table).
                plan.contains("messages") && !plan.contains("INDEX"),
                "{label}: expected the table itself, got:\n{plan}"
            );
            assert!(
                !plan.contains("TEMP B-TREE"),
                "{label}: ordering must stream from the table, got:\n{plan}"
            );
        }
    }
}
