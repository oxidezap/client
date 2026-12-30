//! The chat's self-read state and the unread badge derived from it.
//!
//! Everything here answers one question — which incoming rows the user has
//! already seen — for the paths that fold a read into it (the app-state
//! `MarkChatAsRead` action, self receipts) and the paths that recount the badge
//! after rows appear or disappear.

use diesel::prelude::*;
use diesel::sql_types::{BigInt, Integer, Text};
use waproto::whatsapp as wa;

use crate::schema;
use crate::schema::messages as m;
use crate::store::chat_rows::chat_row;
use crate::store::writer::ChangeSet;

/// Manually-marked-unread sentinel for `chats.unread_count` (WA Web convention).
pub(super) const UNREAD_MARKER: i32 = -1;

/// A sync action's message range. The wire boundary is unix SECONDS while
/// rows store milliseconds, so the boundary covers its WHOLE second; when the
/// action lists explicit boundary messages (WA Web fills `messages` exactly to
/// disambiguate same-second siblings), only the listed ids inside the boundary
/// second count as covered.
pub(super) struct RangeBound {
    /// First ms of the boundary second.
    pub(super) second_start_ms: i64,
    /// Last ms of the boundary second.
    pub(super) second_end_ms: i64,
    /// Ids the action explicitly covers at the boundary; `None` = the whole
    /// boundary second is covered (sender did not enumerate).
    pub(super) keys: Option<Vec<String>>,
}

pub(super) fn range_bound(
    range: &waproto::protobuf::MessageField<wa::sync_action_value::SyncActionMessageRange>,
) -> Option<RangeBound> {
    let range = range.as_option()?;
    let ts_secs = range.last_message_timestamp.filter(|&ts| ts > 0)?;
    let second_start_ms = crate::types::secs_to_ms(ts_secs);
    let mut keys: Vec<String> = Vec::new();
    for key in range
        .messages
        .iter()
        .filter_map(|m| m.key.as_option().and_then(|k| k.id.clone()))
    {
        if !keys.contains(&key) {
            keys.push(key);
        }
    }
    Some(RangeBound {
        second_start_ms,
        second_end_ms: second_start_ms.saturating_add(999),
        keys: (!keys.is_empty()).then_some(keys),
    })
}

const NON_CONTENT: &[&str] = &[
    "history_notice",
    "group_membership",
    "system",
    "call",
    crate::materialize::KIND_SCHEDULED_MESSAGE,
];

pub(crate) fn counts_incoming(kind: &str) -> bool {
    !NON_CONTENT.contains(&kind)
}

/// A row can occupy a slot in the unread tail only while it represents
/// incoming content. The cursor and explicitly covered ids apply separately.
#[diesel::dsl::auto_type(no_type_alias)]
pub(crate) fn unread_candidate() -> _ {
    incoming_content()
        .and(m::revoked.eq(false))
        .and(m::unread_backfill.eq(false))
        .and(m::viewport_read.eq(false))
}

#[diesel::dsl::auto_type]
fn incoming_content() -> _ {
    let excluded: &'static [&'static str] = NON_CONTENT;
    m::from_me
        .eq(false)
        .and(m::local_revoke_placeholder.eq(false))
        .and(m::received_as_shared_history.eq(false))
        .and(m::rendition_parent_id.is_null())
        .and(m::kind.ne_all(excluded))
}

/// Distinct incoming ids timestamped above `frontier_ms`: rows a capped
/// scalar frontier cannot cover but an explicit read verdict still reaches.
/// Every one is retained: a read covering more ids than some fixed list
/// holds is exactly the long-offline case, and truncating the list badges
/// the dropped ids when they materialize.
pub(super) fn coverable_future_ids(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    frontier_ms: i64,
) -> QueryResult<Vec<String>> {
    use schema::messages::dsl as msgs;
    msgs::messages
        .filter(
            msgs::device_id
                .eq(device_id)
                .and(msgs::chat_jid.eq(chat))
                .and(incoming_content())
                .and(msgs::revoked.eq(false))
                .and(msgs::timestamp_ms.gt(frontier_ms)),
        )
        .select(msgs::msg_id)
        .distinct()
        .load(conn)
}

/// Ids per `IN (...)` query. Retained read evidence is unbounded, so every
/// query naming it chunks below SQLite's bound-variable limit.
pub(super) const ID_QUERY_CHUNK: usize = 500;

/// Encode the kept ids for `chats.read_boundary_ids`. An empty list — and a
/// list that somehow refuses to serialize — is stored as NULL, which
/// [`read_state`] reads back as no extra coverage.
///
pub(super) fn encode_read_ids(ids: &[String]) -> Option<String> {
    (!ids.is_empty())
        .then(|| serde_json::to_string(ids).ok())
        .flatten()
}

/// The chat's materialized self-read state: everything at or below the
/// watermark is read, plus the explicitly-named ids — boundary-instant/keyed
/// coverage that a scalar watermark cannot express (both directions of the
/// same-second ambiguity are lossy without them).
pub(crate) struct ReadState {
    pub(super) watermark_ms: i64,
    pub(super) extra_ids: Vec<String>,
}

impl ReadState {
    pub(crate) fn covers(&self, ts_ms: i64, msg_id: &str) -> bool {
        ts_ms <= self.watermark_ms || self.extra_ids.iter().any(|id| id == msg_id)
    }
}

pub(crate) fn read_state(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<ReadState> {
    let row: Option<(i64, Option<String>)> = chat_row(device_id, chat)
        .select((
            schema::chats::read_boundary_ms,
            schema::chats::read_boundary_ids,
        ))
        .first(conn)
        .optional()?;
    let (watermark_ms, ids_json) = row.unwrap_or((0, None));
    let extra_ids = ids_json
        .and_then(|json| serde_json::from_str(&json).ok())
        .unwrap_or_default();
    Ok(ReadState {
        watermark_ms,
        extra_ids,
    })
}

/// Fold a read event (watermark + explicitly covered ids) into the chat's
/// monotonic read state. Ids already implied by the watermark are pruned.
/// Returns the post-advance state, or `None` when the event brought nothing
/// new (a stale replay, which must not touch the unread badge).
pub(super) fn advance_read_state(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    watermark_ms: i64,
    covered_ids: &[String],
) -> QueryResult<Option<ReadState>> {
    use schema::messages::dsl;
    let mut state = read_state(conn, device_id, chat)?;
    let before = (state.watermark_ms, state.extra_ids.clone());
    if watermark_ms > state.watermark_ms {
        state.watermark_ms = watermark_ms;
    }
    {
        let known: std::collections::HashSet<&str> =
            state.extra_ids.iter().map(String::as_str).collect();
        let mut seen: std::collections::HashSet<&str> = std::collections::HashSet::new();
        let fresh: Vec<String> = covered_ids
            .iter()
            .filter(|id| !known.contains(id.as_str()) && seen.insert(id.as_str()))
            .cloned()
            .collect();
        state.extra_ids.extend(fresh);
    }
    if !state.extra_ids.is_empty() {
        // An id is implied only when every incoming row under it sits at or
        // below the watermark. Twins can straddle it — an older covered
        // copy must not drop the id a newer copy still needs — and outgoing
        // rows never badge, so only incoming rows decide either way.
        let mut below = std::collections::HashSet::new();
        for chunk in state.extra_ids.chunks(ID_QUERY_CHUNK) {
            below.extend(
                dsl::messages
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq(chat))
                            .and(dsl::msg_id.eq_any(chunk))
                            .and(dsl::from_me.eq(false))
                            .and(dsl::rendition_parent_id.is_null())
                            .and(dsl::timestamp_ms.le(state.watermark_ms)),
                    )
                    .select(dsl::msg_id)
                    .distinct()
                    .load::<String>(conn)?,
            );
        }
        if !below.is_empty() {
            let mut above = std::collections::HashSet::new();
            for chunk in state.extra_ids.chunks(ID_QUERY_CHUNK) {
                above.extend(
                    dsl::messages
                        .filter(
                            dsl::device_id
                                .eq(device_id)
                                .and(dsl::chat_jid.eq(chat))
                                .and(dsl::msg_id.eq_any(chunk))
                                .and(incoming_content())
                                .and(dsl::revoked.eq(false))
                                .and(dsl::timestamp_ms.gt(state.watermark_ms)),
                        )
                        .select(dsl::msg_id)
                        .distinct()
                        .load::<String>(conn)?,
                );
            }
            state
                .extra_ids
                .retain(|id| !below.contains(id) || above.contains(id));
        }
    }
    if (state.watermark_ms, &state.extra_ids) == (before.0, &before.1) {
        return Ok(None);
    }
    let ids_json = encode_read_ids(&state.extra_ids);
    diesel::update(chat_row(device_id, chat))
        .set((
            schema::chats::read_boundary_ms.eq(state.watermark_ms),
            schema::chats::read_boundary_ids.eq(ids_json),
        ))
        .execute(conn)?;
    Ok(Some(state))
}

/// Recount the badge and clear a manual-unread marker, if the chat carries
/// one. The write a read still owes when its cursor did not move.
///
/// A read that advanced the state recounts the badge outright; this is the
/// other case — the chat was already read to here (a replayed app-state
/// action, a re-read on another device) — where the only thing left to undo is
/// a marker the user set by hand. The filter is what keeps it honest both
/// ways: a chat without the marker is not written, and a chat with one is
/// recounted rather than zeroed, since rows may have arrived since the read
/// this replay is a copy of. Silent when nothing matched, because an
/// invalidation is a claim that something changed.
pub(super) fn clear_unread_marker(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    let state = read_state(conn, device_id, chat)?;
    let unread = count_unread(conn, device_id, chat, &state)?;
    let cleared = diesel::update(
        chat_row(device_id, chat).filter(schema::chats::unread_count.eq(UNREAD_MARKER)),
    )
    .set((
        schema::chats::unread_count.eq(unread),
        schema::chats::unread_initialized.eq(true),
    ))
    .execute(conn)?;
    if cleared > 0 {
        cs.chats = true;
    }
    Ok(())
}

pub(super) fn preserve_deleted_slot(conn: &mut SqliteConnection, row: i64) -> QueryResult<()> {
    diesel::sql_query(
        "INSERT OR IGNORE INTO deleted_seed_slots
        (device_id,chat_jid,msg_id,sender_jid,timestamp_ms,seq,revoke_ms)
        SELECT m.device_id,m.chat_jid,m.msg_id,m.sender_jid,m.timestamp_ms,m.id,m.seed_revoke_ms
        FROM messages m JOIN chats c ON c.device_id=m.device_id AND c.jid=m.chat_jid
        WHERE m.id=? AND m.revoked AND NOT m.from_me AND NOT m.unread_live
        AND NOT m.unread_backfill AND NOT m.received_as_shared_history
        AND c.unread_seed_ms>c.read_boundary_ms AND m.timestamp_ms>c.read_boundary_ms
        AND m.seed_revoke_ms>=c.unread_seed_ms",
    )
    .bind::<BigInt, _>(row)
    .execute(conn)?;
    Ok(())
}

#[derive(QueryableByName)]
struct DeletedSlot {
    #[diesel(sql_type = BigInt)]
    slot_id: i64,
    #[diesel(sql_type = Text)]
    msg_id: String,
    #[diesel(sql_type = BigInt)]
    timestamp_ms: i64,
    #[diesel(sql_type = BigInt)]
    seq: i64,
    #[diesel(sql_type = BigInt)]
    revoke_ms: i64,
}

/// The seed describes the phone's final snapshot, even if its rows arrive
/// across several chunks. Live arrivals already own their individual slots.
pub(super) fn assign_history_unread(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    frontier_ms: i64,
) -> QueryResult<()> {
    use schema::chats as c;
    let count: i32 = chat_row(device, chat).select(c::unread_count).first(conn)?;
    let state = read_state(conn, device, chat)?;
    if count < 0 || state.watermark_ms >= frontier_ms {
        return Ok(());
    }
    let covered: std::collections::HashSet<_> = state.extra_ids.into_iter().collect();
    // Merge sparse delete-for-me positions with the descending message
    // cursor. Keep ambiguous boundary deletions behind all surviving rows.
    let mut deleted_slots = diesel::sql_query(
        "SELECT rowid AS slot_id,msg_id,timestamp_ms,seq,revoke_ms
        FROM deleted_seed_slots WHERE device_id=? AND chat_jid=? AND timestamp_ms>?
        ORDER BY (revoke_ms=?) DESC,timestamp_ms,seq",
    )
    .bind::<Integer, _>(device)
    .bind::<Text, _>(chat)
    .bind::<BigInt, _>(state.watermark_ms)
    .bind::<BigInt, _>(frontier_ms)
    .load::<DeletedSlot>(conn)?;
    deleted_slots.retain(|slot| !covered.contains(&slot.msg_id));
    let mut budget = count.saturating_add(i32::try_from(deleted_slots.len()).unwrap_or(i32::MAX));
    let mut live_slots = 0_i32;
    let mut previous = std::collections::HashSet::new();
    let active = m::table
        .filter(m::device_id.eq(device))
        .filter(m::chat_jid.eq(chat))
        .filter(incoming_content())
        .filter(m::unread_backfill.eq(false))
        .filter(m::viewport_read.eq(false))
        .filter(m::revoked.eq(false).or(m::seed_revoke_ms.ge(frontier_ms)))
        .filter(m::timestamp_ms.gt(state.watermark_ms))
        .select((m::id, m::msg_id, m::unread_live, m::revoked))
        .load_iter::<(i64, String, bool, bool), diesel::connection::DefaultLoadingMode>(conn)?;
    for row in active {
        let (row, id, live, revoked) = row?;
        let unread = !covered.contains(&id);
        if live {
            live_slots = live_slots.saturating_add(i32::from(unread && !revoked));
        } else {
            // Rebuild the original slot budget, even when the last chunk
            // temporarily assigned every slot to a deleted message.
            budget = budget.saturating_add(i32::from(unread && revoked));
            // A keyed read must also lose its previous assignment so it
            // cannot displace a sibling during page hydration.
            previous.insert(row);
        }
    }

    // Walk the chat-time index only as far as the remaining phone count.
    // An older chunk usually leaves both sets of changes empty.
    let mut slots = budget.saturating_sub(live_slots);
    let mut promote = Vec::new();
    let mut boundary = Vec::new();
    let mut retired = 0;
    if slots > 0 {
        let history = m::table
            .filter(m::device_id.eq(device))
            .filter(m::chat_jid.eq(chat))
            .filter(incoming_content())
            .filter(m::unread_live.eq(false))
            .filter(m::viewport_read.eq(false))
            .filter(m::revoked.eq(false).or(m::seed_revoke_ms.ge(frontier_ms)))
            .filter(m::timestamp_ms.gt(state.watermark_ms))
            // Edit envelopes can carry millisecond precision inside a
            // WebMessageInfo whose frontier only identifies a second.
            .filter(
                m::timestamp_ms.le(frontier_ms.saturating_add(999 - frontier_ms.rem_euclid(1000))),
            )
            .order((m::timestamp_ms.desc(), m::id.desc()))
            .select((m::id, m::msg_id, m::timestamp_ms, m::seed_revoke_ms))
            .load_iter::<(i64, String, i64, Option<i64>), diesel::connection::DefaultLoadingMode>(
                conn,
            )?;
        for row in history {
            let (row, id, at, deleted) = row?;
            if covered.contains(&id) {
                continue;
            }
            if deleted == Some(frontier_ms) {
                // The clock cannot order two events in the same second.
                // Let surviving rows claim the phone's slots first.
                if at.div_euclid(1000) == frontier_ms.div_euclid(1000)
                    && boundary.len() < slots as usize
                {
                    boundary.push(row);
                }
                continue;
            }
            while slots > 0
                && deleted_slots.last().is_some_and(|slot| {
                    slot.revoke_ms > frontier_ms && (slot.timestamp_ms, slot.seq) > (at, row)
                })
            {
                deleted_slots.pop();
                slots -= 1;
                retired += 1;
            }
            if slots == 0 {
                break;
            }
            retired += i32::from(deleted.is_some());
            if !previous.remove(&row) {
                promote.push(row);
            }
            slots -= 1;
            if slots == 0 {
                break;
            }
        }
    }
    // Each displaced deletion has returned its slot exactly once.
    let keep = deleted_slots.len().min(slots.max(0) as usize);
    retired += keep as i32;
    slots -= keep as i32;
    for slot in &deleted_slots[..deleted_slots.len() - keep] {
        diesel::sql_query("DELETE FROM deleted_seed_slots WHERE rowid=?")
            .bind::<BigInt, _>(slot.slot_id)
            .execute(conn)?;
    }
    for row in boundary.into_iter().take(slots.max(0) as usize) {
        retired += 1;
        if !previous.remove(&row) {
            promote.push(row);
        }
    }
    if budget - retired != count {
        diesel::update(chat_row(device, chat))
            .set(c::unread_count.eq(budget - retired))
            .execute(conn)?;
    }
    for (ids, backfill) in [(promote, false), (previous.into_iter().collect(), true)] {
        for chunk in ids.chunks(ID_QUERY_CHUNK) {
            diesel::update(m::table.filter(m::id.eq_any(chunk)))
                .set(m::unread_backfill.eq(backfill))
                .execute(conn)?;
        }
    }
    Ok(())
}

pub(super) fn remove_row_badge(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    row: i64,
) -> QueryResult<bool> {
    Ok(remove_badge_before_revoke(conn, device, chat, row, None)?.is_some())
}

pub(super) enum RemovedBadge {
    Local,
    Seeded(i64),
}

/// A history revoke covered by the phone snapshot is already reflected
/// in its count. It can still retire a separately counted live message.
pub(super) fn remove_badge_before_revoke(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    row: i64,
    history_revoke: Option<(i64, i64)>,
) -> QueryResult<Option<RemovedBadge>> {
    use schema::chats as c;
    let Some((ts, id, live)) = m::table
        .filter(m::id.eq(row))
        .filter(unread_candidate())
        .select((m::timestamp_ms, m::msg_id, m::unread_live))
        .first::<(i64, String, bool)>(conn)
        .optional()?
    else {
        return Ok(None);
    };
    // Timestamps on the wire have second precision. A later chunk can
    // revoke a message that was itself counted in the boundary second.
    if let Some((revoke_ms, frontier_ms)) = history_revoke
        && !live
        && (revoke_ms < frontier_ms
            || (revoke_ms == frontier_ms && ts.div_euclid(1000) < frontier_ms.div_euclid(1000)))
    {
        return Ok(None);
    }
    let Some((count, seed)) = chat_row(device, chat)
        .filter(c::unread_count.gt(0))
        .select((c::unread_count, c::unread_seed_ms))
        .first::<(i32, i64)>(conn)
        .optional()?
    else {
        return Ok(None);
    };
    let state = read_state(conn, device, chat)?;
    if state.covers(ts, &id) {
        return Ok(None);
    }
    if !live {
        // Legacy rows have no reliable origin. Reserve the slots of proven
        // live arrivals and newer candidates, excluding keyed self-reads.
        let covered: std::collections::HashSet<_> = state.extra_ids.into_iter().collect();
        let others = m::table
            .filter(m::device_id.eq(device))
            .filter(m::chat_jid.eq(chat))
            .filter(unread_candidate())
            .filter(m::timestamp_ms.gt(state.watermark_ms))
            .filter(
                m::unread_live
                    .eq(true)
                    .or(m::timestamp_ms.gt(ts))
                    .or(m::timestamp_ms.eq(ts).and(m::id.gt(row))),
            )
            .select(m::msg_id)
            .load_iter::<String, diesel::connection::DefaultLoadingMode>(conn)?;
        let mut remaining = count;
        for other in others {
            if !covered.contains(&other?) {
                remaining -= 1;
                if remaining == 0 {
                    return Ok(None);
                }
            }
        }
    }
    diesel::update(chat_row(device, chat))
        .set(c::unread_count.eq(count - 1))
        .execute(conn)?;
    Ok(Some(if !live && seed > state.watermark_ms {
        RemovedBadge::Seeded(seed)
    } else {
        RemovedBadge::Local
    }))
}

pub(super) fn mark_visible_read(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    messages: &[oxidezap_core::VisibleMessage],
    syncable: bool,
) -> QueryResult<(crate::ViewportRead, Vec<String>)> {
    use schema::chats as c;
    let aliases = crate::lid::chat_key_candidates(conn, device, chat)?;
    let mut result = crate::ViewportRead::default();
    let mut changed = Vec::new();
    let mut changes = ChangeSet::default();
    let mut had_badge = false;
    let mut cleared_marker = false;
    for key in &aliases {
        let mut touched = false;
        let state = read_state(conn, device, key)?;
        let count = chat_row(device, key)
            .select(c::unread_count)
            .first::<i32>(conn)
            .optional()?
            .unwrap_or_default();
        had_badge |= count != 0;
        for target in messages {
            let mut was_unread = false;
            for row in super::message_identity::matching_rows(
                conn,
                device,
                key,
                &target.id,
                false,
                &target.sender,
            )? {
                let candidate = m::table.filter(m::id.eq(row.id)).filter(unread_candidate());
                let Some(timestamp) = candidate
                    .clone()
                    .select(m::timestamp_ms)
                    .first::<i64>(conn)
                    .optional()?
                else {
                    continue;
                };
                remove_row_badge(conn, device, key, row.id)?;
                touched |= diesel::update(candidate)
                    .set(m::viewport_read.eq(true))
                    .execute(conn)?
                    != 0;
                was_unread |= !state.covers(timestamp, &target.id);
            }
            if was_unread && !result.receipts.contains(target) {
                result.receipts.push(target.clone());
            }
        }
        changes.chats = false;
        if count == UNREAD_MARKER {
            clear_unread_marker(conn, device, key, &mut changes)?;
            cleared_marker |= changes.chats;
        }
        if touched || changes.chats {
            changed.push(key.clone());
        }
    }
    if syncable
        && had_badge
        && !changed.is_empty()
        && !diesel::select(diesel::dsl::exists(
            c::table
                .filter(c::device_id.eq(device))
                .filter(c::jid.eq_any(&aliases))
                .filter(c::unread_count.ne(0)),
        ))
        .get_result::<bool>(conn)?
    {
        result.sync_boundary = completed_viewport_boundary(conn, device, &aliases, cleared_marker)?;
    }
    Ok((result, changed))
}

fn completed_viewport_boundary(
    conn: &mut SqliteConnection,
    device: i32,
    chats: &[String],
    cleared_marker: bool,
) -> QueryResult<Option<crate::ReadBoundary>> {
    const MAX_SYNC_KEYS: i64 = 512;
    let now = wacore::time::now_millis();
    let rows = || {
        let rows = m::table
            .filter(m::device_id.eq(device))
            .filter(m::chat_jid.eq_any(chats))
            .filter(m::rendition_parent_id.is_null())
            .filter(m::received_as_shared_history.eq(false))
            .filter(m::local_revoke_placeholder.eq(false))
            .filter(crate::queries::phone_history_anchor())
            .filter(m::kind.ne("history_notice").and(m::kind.ne("system")))
            .filter(m::timestamp_ms.between(1000, now))
            .into_boxed();
        if cleared_marker {
            rows
        } else {
            rows.filter(m::viewport_read.eq(true))
        }
    };
    // The cutoff comes from this transaction. A later lookup could include
    // arrivals that were never part of the completed read.
    let Some(newest) = rows()
        .order(m::timestamp_ms.desc())
        .select(m::timestamp_ms)
        .first::<i64>(conn)
        .optional()?
    else {
        return Ok(None);
    };
    let second = newest / 1000;
    let start = second * 1000;
    let keys = rows()
        .filter(m::timestamp_ms.between(start, start.saturating_add(999)))
        .select((m::msg_id, m::from_me, m::sender_jid.nullable()))
        .distinct()
        .limit(MAX_SYNC_KEYS + 1)
        .load::<(String, bool, Option<String>)>(conn)?;
    Ok(((keys.len() as i64) <= MAX_SYNC_KEYS).then_some((second, keys)))
}

/// Incoming rows not covered by the read state.
pub(super) fn count_unread(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    state: &ReadState,
) -> QueryResult<i32> {
    use schema::messages::dsl;
    let candidates = |conn: &mut SqliteConnection, ids: Option<&[String]>| {
        let mut query = dsl::messages
            .filter(
                dsl::device_id
                    .eq(device_id)
                    .and(dsl::chat_jid.eq(chat))
                    .and(unread_candidate())
                    .and(dsl::timestamp_ms.gt(state.watermark_ms)),
            )
            .into_boxed();
        if let Some(ids) = ids {
            query = query.filter(dsl::msg_id.eq_any(ids));
        }
        query.count().get_result::<i64>(conn)
    };
    // Subtract covered rows chunk by chunk rather than naming every
    // retained id in one `NOT IN`, which SQLite's variable limit refuses
    // exactly when a long offline read retained thousands of ids.
    let mut unread = candidates(conn, None)?;
    for chunk in state.extra_ids.chunks(ID_QUERY_CHUNK) {
        unread -= candidates(conn, Some(chunk))?;
    }
    Ok(unread.clamp(0, i32::MAX as i64) as i32)
}

/// Incoming rows NOT covered by `bound`: strictly newer than the boundary
/// second, plus same-second rows the action's keyed list does not name.
/// Rows the read state already covers don't count — a stale ranged action
/// replaying after a newer self-read must not resurrect their badge.
pub(super) fn count_uncovered_incoming(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    bound: &RangeBound,
) -> QueryResult<i32> {
    use schema::messages::dsl;
    let state = read_state(conn, device_id, chat)?;
    let candidates = |conn: &mut SqliteConnection, ids: Option<&[String]>| {
        let mut base = dsl::messages
            .filter(
                dsl::device_id
                    .eq(device_id)
                    .and(dsl::chat_jid.eq(chat))
                    .and(unread_candidate())
                    .and(dsl::timestamp_ms.gt(state.watermark_ms)),
            )
            .into_boxed();
        if let Some(ids) = ids {
            base = base.filter(dsl::msg_id.eq_any(ids));
        }
        match &bound.keys {
            None => base
                .filter(dsl::timestamp_ms.gt(bound.second_end_ms))
                .count()
                .get_result::<i64>(conn),
            Some(keys) => {
                // Keyed boundary ids chunk the same way retained evidence
                // does: count the boundary second's rows, then subtract
                // the named ones a chunk at a time.
                let newer = base
                    .filter(dsl::timestamp_ms.gt(bound.second_end_ms))
                    .count()
                    .get_result::<i64>(conn)?;
                let mut boundary = 0_i64;
                for chunk in keys.chunks(ID_QUERY_CHUNK) {
                    let mut query = dsl::messages
                        .filter(
                            dsl::device_id
                                .eq(device_id)
                                .and(dsl::chat_jid.eq(chat))
                                .and(unread_candidate())
                                .and(dsl::timestamp_ms.gt(state.watermark_ms))
                                .and(dsl::timestamp_ms.gt(bound.second_start_ms - 1))
                                .and(dsl::timestamp_ms.le(bound.second_end_ms))
                                .and(dsl::msg_id.eq_any(chunk)),
                        )
                        .into_boxed();
                    if let Some(ids) = ids {
                        query = query.filter(dsl::msg_id.eq_any(ids));
                    }
                    boundary += query.count().get_result::<i64>(conn)?;
                }
                let mut second = dsl::messages
                    .filter(
                        dsl::device_id
                            .eq(device_id)
                            .and(dsl::chat_jid.eq(chat))
                            .and(unread_candidate())
                            .and(dsl::timestamp_ms.gt(state.watermark_ms))
                            .and(dsl::timestamp_ms.gt(bound.second_start_ms - 1))
                            .and(dsl::timestamp_ms.le(bound.second_end_ms)),
                    )
                    .into_boxed();
                if let Some(ids) = ids {
                    second = second.filter(dsl::msg_id.eq_any(ids));
                }
                Ok(newer + second.count().get_result::<i64>(conn)? - boundary)
            }
        }
    };
    let mut uncovered = candidates(conn, None)?;
    for chunk in state.extra_ids.chunks(ID_QUERY_CHUNK) {
        uncovered -= candidates(conn, Some(chunk))?;
    }
    Ok(uncovered.clamp(0, i32::MAX as i64) as i32)
}

/// Write a chat's unread count, and say so only when it moved.
///
/// The server redistributes app-state mutations on every resync, so a read
/// this chat already holds arrives again and again; claiming a change for one
/// buys a full chat-list reload, which is the only load allowed to prune.
pub(super) fn set_unread_count(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    unread: i32,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    let stored: Option<(i32, bool)> = chat_row(device_id, chat)
        .select((
            schema::chats::unread_count,
            schema::chats::unread_initialized,
        ))
        .first(conn)
        .optional()?;
    if stored == Some((unread, true)) {
        return Ok(());
    }
    diesel::update(chat_row(device_id, chat))
        .set((
            schema::chats::unread_count.eq(unread),
            schema::chats::unread_initialized.eq(true),
        ))
        .execute(conn)?;
    cs.chats |= stored.map(|(count, _)| count) != Some(unread);
    Ok(())
}

/// Older clients counted incoming tombstones. Only lower a local count
/// that exceeds the eligible rows. The phone may know about unsynced rows.
pub(super) fn repair_non_message_badges(conn: &mut SqliteConnection) -> QueryResult<()> {
    use schema::chats as c;
    conn.transaction(|conn| {
        let upgraded_seeds = diesel::sql_query(
            "DELETE FROM chat_store_meta WHERE key = 'before_unread_seed'",
        ).execute(conn)? > 0;
        if diesel::sql_query(
            "INSERT OR IGNORE INTO chat_store_meta(key,value) VALUES ('unread_non_messages','1')",
        )
        .execute(conn)?
            == 0
        {
            return Ok(());
        }
        // Pre-split missed-call stubs have no proto. Their labels were
        // written by format_stub_message. Synthetic call logs are read.
        diesel::sql_query("UPDATE messages SET kind='missed_call'
            WHERE kind='call' AND revoked=0 AND from_me=0
            AND text_content IN ('Missed voice call','Missed video call')
            AND NOT (msg_id LIKE 'call:%' AND status=?)")
            .bind::<diesel::sql_types::Integer,_>(wa::web_message_info::Status::READ as i32)
            .execute(conn)?;
        let mut affected = c::table.filter(c::unread_count.gt(0)).into_boxed();
        if !upgraded_seeds {
            affected = affected.filter(c::unread_seed_ms.eq(0)).filter(diesel::dsl::exists(
                m::table
                    .filter(m::device_id.eq(c::device_id))
                    .filter(m::chat_jid.eq(c::jid))
                    .filter(m::from_me.eq(false))
                    .filter(
                        m::revoked
                            .eq(true)
                            .or(m::kind.eq_any(["group_membership", "history_notice", "system", "call"])),
                    ),
            ));
        }
        let affected = affected.select((c::device_id, c::jid, c::unread_count))
            .load::<(i32, String, i32)>(conn)?;
        for (device, chat, count) in affected {
            let state = read_state(conn, device, &chat)?;
            // Old databases did not record ownership. Preserve surviving
            // candidates first. Neither a revoke placeholder nor a deleted
            // live row should transfer a badge to pending history.
            let covered: std::collections::HashSet<_> = state.extra_ids.into_iter().collect();
            let mut eligible = 0_i64;
            let mut removed = 0_i64;
            let mut newest_incoming = None;
            let mut delivered = 0_i64;
            let mut seen = 0_i64;
            let count = i64::from(count);
            let rows = m::table.filter(m::device_id.eq(device))
                .filter(m::chat_jid.eq(&chat))
                .filter(incoming_content().or(m::from_me.eq(false).and(m::kind.eq_any(["system","call"]))))
                .filter(m::timestamp_ms.gt(state.watermark_ms))
                .order((m::timestamp_ms.desc(), m::id.desc()))
                .select((m::msg_id,m::revoked,m::kind,m::status,m::unread_backfill,m::timestamp_ms))
                .load_iter::<(String,bool,String,i32,bool,i64),diesel::connection::DefaultLoadingMode>(conn)?;
            for row in rows {
                let (id, revoked, kind, status, backfill, at) = row?;
                if covered.contains(&id) || backfill
                    || (kind == "call" && status == wa::web_message_info::Status::READ as i32)
                {
                    continue;
                }
                let was_delivered = status == wa::web_message_info::Status::DELIVERY_ACK as i32;
                if !revoked && !matches!(kind.as_str(), "system" | "call") {
                    newest_incoming.get_or_insert(at);
                    eligible += 1;
                    delivered += i64::from(was_delivered);
                } else if seen < count && (kind == "unknown" || was_delivered) {
                    removed += 1;
                }
                seen += 1;
                if eligible == count && (removed == 0 || upgraded_seeds) { break; }
            }
            if upgraded_seeds && seen < count {
                continue;
            }
            if upgraded_seeds && let Some(newest) = newest_incoming {
                // The old migration used chat activity, which may belong to
                // an outgoing row later than the actual incoming snapshot.
                diesel::update(chat_row(device, &chat).filter(c::unread_seed_ms.gt(newest)))
                    .set(c::unread_seed_ms.eq(newest)).execute(conn)?;
            }
            if !upgraded_seeds && removed > 0 {
                eligible = eligible.min((count - removed).max(delivered));
            }
            if count > eligible {
                diesel::update(chat_row(device, &chat))
                    .set(c::unread_count.eq(eligible as i32))
                    .execute(conn)?;
            }
        }
        Ok(())
    })
}

/// Recount every badge the read evidence can settle. The offline drain's
/// end is the one point where all read evidence that survived is in: a
/// denormalized count that drifted from it (a read folded before its
/// messages materialized, a merge, a partial history seed) is repaired
/// here instead of waiting for the chat to be read again. Chats with no
/// read evidence keep their count — a history-seeded badge for rows that
/// never materialized is not this pass's to erase — and a manual-unread
/// marker is the user's, not drift.
pub(super) fn reconcile_unread_counts(
    conn: &mut SqliteConnection,
    device_id: i32,
    cs: &mut ChangeSet,
) -> QueryResult<()> {
    use schema::chats::dsl;
    let chats: Vec<(String, i64)> = dsl::chats
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::unread_count.gt(0))
                .and(
                    dsl::read_boundary_ms
                        .gt(0)
                        .or(dsl::read_boundary_ids.is_not_null()),
                ),
        )
        .select((dsl::jid, dsl::unread_seed_ms))
        .load(conn)?;
    for (chat, seed_ms) in chats {
        let state = read_state(conn, device_id, &chat)?;
        // A history-seeded badge for rows that never materialized stands
        // until read evidence reaches the seed's frontier; an older
        // frontier does not establish that every seeded row is present.
        if seed_ms > state.watermark_ms {
            continue;
        }
        if seed_ms > 0 {
            diesel::update(chat_row(device_id, &chat))
                .set(dsl::unread_seed_ms.eq(0))
                .execute(conn)?;
        }
        let unread = count_unread(conn, device_id, &chat, &state)?;
        set_unread_count(conn, device_id, &chat, unread, cs)?;
    }
    Ok(())
}

/// A legacy bot watermark covers only the bot rows. Raising the phone watermark
/// to it would also clear earlier, unread phone messages.
pub(crate) fn copy_bot_reads(
    conn: &mut SqliteConnection,
    device: i32,
    source: &str,
    phone: &str,
) -> QueryResult<()> {
    use schema::messages::dsl;
    if chat_row(device, phone)
        .select(schema::chats::jid)
        .first::<String>(conn)
        .optional()?
        .is_none()
    {
        return Ok(());
    }
    let state = read_state(conn, device, source)?;
    let mut ids = state.extra_ids;
    if state.watermark_ms > 0 {
        let phone_state = read_state(conn, device, phone)?;
        ids.extend(
            dsl::messages
                .filter(dsl::device_id.eq(device))
                .filter(dsl::chat_jid.eq(source))
                .filter(dsl::from_me.eq(false))
                .filter(dsl::timestamp_ms.gt(phone_state.watermark_ms))
                .filter(dsl::timestamp_ms.le(state.watermark_ms))
                .select(dsl::msg_id)
                .load::<String>(conn)?,
        );
    }
    if !ids.is_empty() {
        advance_read_state(conn, device, phone, 0, &ids)?;
    }
    Ok(())
}
