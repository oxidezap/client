//! The `chats` row: the denormalized activity/preview head a chat list reads,
//! plus the deletions and the alias merge that reshape it. Nothing here decides
//! what a message means — it is the bookkeeping every kind of event ends up
//! doing.

use diesel::prelude::*;

use crate::schema;
use crate::store::read_state::{
    RangeBound, ReadState, UNREAD_MARKER, count_unread, encode_read_ids, read_state,
};

/// When `msg_id` is the chat's most recent message, replace the denormalized
/// chat-list preview (an edit/revoke of an older message leaves it alone).
/// "Most recent" uses the same total order as `messages()` — `(timestamp_ms,
/// id)` — so a same-second sibling can't hijack the preview.
pub(super) fn refresh_preview_if_latest(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    msg_id: &str,
    preview: Option<&str>,
    kind: Option<&str>,
) -> QueryResult<bool> {
    refresh_preview(
        conn,
        device_id,
        chat,
        LatestTarget::MessageId(msg_id),
        preview,
        kind,
    )
}

enum LatestTarget<'a> {
    MessageId(&'a str),
    RowId(i64),
}

fn refresh_preview(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target: LatestTarget<'_>,
    preview: Option<&str>,
    kind: Option<&str>,
) -> QueryResult<bool> {
    use schema::messages::dsl;
    let keys = crate::lid::chat_key_candidates(conn, device_id, chat)?;
    let newest: Option<(i64, String, i64)> = dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(&keys)),
        )
        .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
        .select((dsl::id, dsl::msg_id, dsl::timestamp_ms))
        .first(conn)
        .optional()?;
    let Some((row_id, msg_id, ts)) = newest else {
        return Ok(false);
    };
    let matches = match target {
        LatestTarget::MessageId(id) => msg_id == id,
        LatestTarget::RowId(id) => row_id == id,
    };
    if !matches {
        // An older target can supply a missing snippet for a newer reaction.
        let id = match target {
            LatestTarget::MessageId(id) => id,
            LatestTarget::RowId(_) => return Ok(false),
        };
        use schema::reactions::dsl as r;
        if r::reactions
            .filter(r::device_id.eq(device_id))
            .filter(r::chat_jid.eq(chat))
            .filter(r::msg_id.eq(id))
            .filter(r::emoji.ne(""))
            .select(r::ts_ms)
            .first::<i64>(conn)
            .optional()?
            .is_some()
        {
            recompute_chat_preview(conn, device_id, chat)?;
            return Ok(true);
        }
        return Ok(false);
    }
    let since = message_activity(conn, device_id, chat, kind, ts)?.unwrap_or(i64::MIN);
    let reaction = super::reaction::latest_preview(conn, device_id, chat, since)?;
    // A pending scheduled row's text is the sender's projection of a
    // message that has not posted; the list preview must not quote it.
    let preview = if kind == Some(crate::materialize::KIND_SCHEDULED_MESSAGE) {
        None
    } else {
        preview
    };
    let (preview, kind) = match reaction.as_deref() {
        Some(text) => (Some(text), Some("reaction")),
        None => (preview, kind),
    };
    diesel::update(chat_row(device_id, chat))
        .set((
            schema::chats::last_message_preview.eq(preview),
            schema::chats::last_message_kind.eq(kind),
        ))
        .execute(conn)?;
    Ok(true)
}

struct ChatHead {
    activity: Option<i64>,
    preview: Option<String>,
    kind: Option<String>,
}

fn newest_chat_head(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<Option<ChatHead>> {
    use schema::messages::dsl;
    // Both halves of the pair: the same rows `messages()` draws the
    // conversation from.
    let keys = crate::lid::chat_key_candidates(conn, device_id, chat)?;
    type HeadRow = (i64, Option<String>, String, bool, Option<String>);
    let newest: Option<HeadRow> = dsl::messages
        .filter(dsl::rendition_parent_id.is_null())
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq_any(&keys)),
        )
        .order((dsl::timestamp_ms.desc(), dsl::id.desc()))
        .select((
            dsl::timestamp_ms,
            dsl::text_content,
            dsl::kind,
            dsl::revoked,
            dsl::group_membership,
        ))
        .first(conn)
        .optional()?;
    let Some((timestamp_ms, text, kind, revoked, membership)) = newest else {
        return Ok(None);
    };
    let activity = message_activity(conn, device_id, chat, Some(&kind), timestamp_ms)?;
    let (preview, kind) = if let Some(text) =
        super::reaction::latest_preview(conn, device_id, chat, activity.unwrap_or(i64::MIN))?
    {
        (Some(text), Some("reaction".into()))
    } else if revoked {
        (None, None)
    } else if kind == crate::materialize::KIND_SCHEDULED_MESSAGE {
        (None, Some(kind))
    } else if kind == "group_membership" {
        let preview = membership
            .as_deref()
            .and_then(|raw| serde_json::from_str::<oxidezap_core::GroupMembership>(raw).ok())
            .map(|event| event.summary())
            .unwrap_or_else(|| "Group membership changed".to_owned());
        (Some(preview), Some(kind))
    } else {
        (text, Some(kind))
    };
    Ok(Some(ChatHead {
        activity,
        preview,
        kind,
    }))
}

/// A notice can supply the fallback text but never sets the activity cutoff.
fn message_activity(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    kind: Option<&str>,
    timestamp_ms: i64,
) -> QueryResult<Option<i64>> {
    if kind.is_some_and(|kind| NOTICES.contains(&kind)) {
        newest_activity(conn, device_id, chat)
    } else {
        Ok(Some(timestamp_ms))
    }
}

/// Re-derive the chat-list preview from the newest remaining message (used
/// after deletions, where the previewed row may be gone).
///
/// `last_message_ts` is deliberately NOT recomputed: it models the chat's
/// activity (list position), which WhatsApp keeps in place when the latest
/// message is deleted-for-me. Newest-row time is derivable via
/// `messages(chat, None, 1)` if a consumer ever needs it.
pub(super) fn recompute_chat_preview(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<()> {
    let (preview, kind) = match newest_chat_head(conn, device_id, chat)? {
        Some(head) => (head.preview, head.kind),
        None => match super::reaction::latest_preview(conn, device_id, chat, i64::MIN)? {
            Some(preview) => (Some(preview), Some("reaction".to_owned())),
            None => (None, None),
        },
    };
    diesel::update(chat_row(device_id, chat))
        .set((
            schema::chats::last_message_preview.eq(preview),
            schema::chats::last_message_kind.eq(kind),
        ))
        .execute(conn)?;
    Ok(())
}

const NOTICES: [&str; 2] = ["group_membership", "history_notice"];

fn newest_activity(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<Option<i64>> {
    use schema::messages::dsl;
    let keys = crate::lid::chat_key_candidates(conn, device_id, chat)?;
    dsl::messages
        .filter(dsl::device_id.eq(device_id))
        .filter(dsl::chat_jid.eq_any(keys))
        .filter(dsl::rendition_parent_id.is_null())
        .filter(dsl::kind.ne_all(NOTICES))
        .order(dsl::timestamp_ms.desc())
        .select(dsl::timestamp_ms)
        .first(conn)
        .optional()
}

/// Advance the activity timestamp to the newest stored message, never back.
///
/// Backfill paths that insert rows without a live `bump_chat` (channel posts,
/// synced call logs) leave a preference-only chat row at `last_message_ts = 0`:
/// the preview shows, but the chat sorts as if it never had activity and
/// displays no time. Deletions deliberately do NOT call this — they keep the
/// activity position WhatsApp keeps — so it only ever raises the timestamp.
pub(super) fn advance_chat_activity_to_newest(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<bool> {
    let Some(activity) = newest_activity(conn, device_id, chat)? else {
        return Ok(false);
    };
    let updated = diesel::update(
        chat_row(device_id, chat).filter(schema::chats::last_message_ts.lt(activity)),
    )
    .set(schema::chats::last_message_ts.eq(activity))
    .execute(conn)?;
    Ok(updated > 0)
}

/// Re-derive the chat head when the server replaces an optimistic outgoing
/// timestamp. A deleted newer message deliberately keeps its activity time,
/// while the preview always follows the newest surviving row.
pub(super) fn reconcile_chat_head_after_timestamp_change(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    old_timestamp_ms: i64,
    new_timestamp_ms: i64,
) -> QueryResult<bool> {
    use schema::chats::dsl as chats;
    let current_head: Option<i64> = chat_row(device_id, chat)
        .select(chats::last_message_ts)
        .first(conn)
        .optional()?;
    let Some(current_head) = current_head else {
        return Ok(false);
    };
    let Some(head) = newest_chat_head(conn, device_id, chat)? else {
        return Ok(false);
    };
    let updated = if current_head != old_timestamp_ms && new_timestamp_ms < current_head {
        diesel::update(chat_row(device_id, chat))
            .set((
                chats::last_message_preview.eq(head.preview),
                chats::last_message_kind.eq(head.kind),
            ))
            .execute(conn)?
    } else {
        let activity = head.activity.unwrap_or(current_head);
        diesel::update(chat_row(device_id, chat))
            .set((
                chats::last_message_ts.eq(activity),
                chats::last_message_preview.eq(head.preview),
                chats::last_message_kind.eq(head.kind),
            ))
            .execute(conn)?
    };
    Ok(updated > 0)
}

/// Refresh a chat's activity row for a message at `ts_ms`: creates the row if
/// missing, advances ordering/preview only for newer messages, and bumps the
/// unread counter by `unread_delta` (unless manually marked unread).
/// One message's contribution to its chat's denormalized row.
pub(super) struct ChatBump<'a> {
    pub(super) msg_id: &'a str,
    pub(super) ts_ms: i64,
    pub(super) preview: Option<&'a str>,
    pub(super) kind: Option<&'a str>,
    pub(super) unread_delta: i32,
}

pub(super) fn bump_chat(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    bump: ChatBump<'_>,
) -> QueryResult<()> {
    let target = LatestTarget::MessageId(bump.msg_id);
    bump_chat_target(conn, device_id, chat, bump, target)
}

pub(super) fn bump_chat_row(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    bump: ChatBump<'_>,
    row_id: i64,
) -> QueryResult<()> {
    bump_chat_target(conn, device_id, chat, bump, LatestTarget::RowId(row_id))
}

fn bump_chat_target(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    bump: ChatBump<'_>,
    target: LatestTarget<'_>,
) -> QueryResult<()> {
    use schema::chats::dsl;
    // Preview-only updates do not establish the account's unread count.
    ensure_preference_chat(conn, device_id, chat)?;
    // Ordering timestamp is monotonic on its own, except stub/system notices
    // (`group_membership`, `history_notice`) must not lift a chat above other
    // conversations in the chat list.
    let bumps_order = !bump.kind.is_some_and(|kind| NOTICES.contains(&kind));
    let advanced = bumps_order
        && diesel::update(chat_row(device_id, chat).filter(dsl::last_message_ts.lt(bump.ts_ms)))
            .set(dsl::last_message_ts.eq(bump.ts_ms))
            .execute(conn)?
            > 0;
    // A later notice may own the timeline head even when this message
    // advances activity past the reaction shown in the sidebar.
    if !refresh_preview(conn, device_id, chat, target, bump.preview, bump.kind)? && advanced {
        recompute_chat_preview(conn, device_id, chat)?;
    }
    if bump.unread_delta != 0 {
        // An old row materialized late (offline drain) that a read already
        // covered must not badge.
        let state = read_state(conn, device_id, chat)?;
        if !state.covers(bump.ts_ms, bump.msg_id) {
            diesel::update(chat_row(device_id, chat).filter(dsl::unread_count.ge(0)))
                .set((
                    dsl::unread_count.eq(dsl::unread_count + bump.unread_delta),
                    dsl::unread_initialized.eq(true),
                ))
                .execute(conn)?;
        }
    }
    Ok(())
}

pub(super) fn ensure_chat(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<()> {
    use schema::chats::dsl;
    diesel::insert_into(dsl::chats)
        .values((dsl::device_id.eq(device_id), dsl::jid.eq(chat)))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(())
}

/// Preferences can arrive before the initial unread/history snapshot.
/// Existing rows retain their established unread ownership.
pub(super) fn ensure_preference_chat(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<()> {
    use schema::chats::dsl;
    diesel::insert_into(dsl::chats)
        .values((
            dsl::device_id.eq(device_id),
            dsl::jid.eq(chat),
            dsl::unread_initialized.eq(false),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?;
    Ok(())
}

/// Union a split pair's chat rows into `dest` and drop `src` (the message
/// rows have already moved). Activity and preview re-derive from the merged
/// messages; the self-read state is the union of both sides so neither
/// side's covered messages re-badge; sticky user prefs (pin/mute/archive,
/// name, ephemeral) keep dest's value and fall back to src's. For mute and
/// archive, an explicit app-state answer (including unmute/unarchive) beats a
/// history-only value from the other alias. A manual-unread marker on either
/// side survives; otherwise the badge is recounted.
pub(crate) fn merge_chat_metadata(
    conn: &mut SqliteConnection,
    device_id: i32,
    src: &str,
    dest: &str,
) -> QueryResult<()> {
    use schema::chats::dsl;
    type PrefRow = (
        i64,
        i32,
        Option<i64>,
        Option<i64>,
        bool,
        Option<i32>,
        Option<String>,
        bool,
        bool,
        bool,
        Option<String>,
        i64,
        bool,
    );
    let prefs = |conn: &mut SqliteConnection, key: &str| -> QueryResult<Option<PrefRow>> {
        chat_row(device_id, key)
            .select((
                dsl::last_message_ts,
                dsl::unread_count,
                dsl::pinned_at,
                dsl::muted_until,
                dsl::archived,
                dsl::ephemeral_expiration,
                dsl::name,
                dsl::mute_appstate_seen,
                dsl::archive_appstate_seen,
                dsl::name_from_address_book,
                dsl::address_book_fallback,
                dsl::mute_revision,
                dsl::unread_initialized,
            ))
            .first(conn)
            .optional()
    };
    let Some(src_row) = prefs(conn, src)? else {
        return Ok(());
    };
    let dest_before = prefs(conn, dest)?;
    if dest_before.is_some() && oxidezap_core::META_AI_ALIASES.contains(&src) {
        advance_chat_activity_to_newest(conn, device_id, dest)?;
        recompute_chat_preview(conn, device_id, dest)?;
        diesel::delete(chat_row(device_id, src)).execute(conn)?;
        return Ok(());
    }
    let src_state = read_state(conn, device_id, src)?;
    ensure_chat(conn, device_id, dest)?;
    let dest_row = dest_before.unwrap_or((
        0, 0, None, None, false, None, None, false, false, false, None, 0, false,
    ));
    let dest_state = read_state(conn, device_id, dest)?;

    let mut merged = ReadState {
        watermark_ms: src_state.watermark_ms.max(dest_state.watermark_ms),
        extra_ids: dest_state.extra_ids,
    };
    for id in src_state.extra_ids {
        if !merged.extra_ids.contains(&id) {
            merged.extra_ids.push(id);
        }
    }
    let ids_json = encode_read_ids(&merged.extra_ids);

    let unread = if src_row.1 == UNREAD_MARKER || dest_row.1 == UNREAD_MARKER {
        UNREAD_MARKER
    } else {
        count_unread(conn, device_id, dest, &merged)?
    };
    // A split pair may have received an app-state action on only one side.
    // Preserve that explicit answer even when it is false/NULL; otherwise
    // keep the established sticky fallback between history-only rows. If
    // both sides have explicit answers, the surviving (more active) row wins
    // as it did before this provenance was tracked.
    let muted_until = if dest_row.7 {
        dest_row.3
    } else if src_row.7 {
        src_row.3
    } else {
        dest_row.3.or(src_row.3)
    };
    let archived = if dest_row.8 {
        dest_row.4
    } else if src_row.8 {
        src_row.4
    } else {
        dest_row.4 || src_row.4
    };
    let (name, name_from_address_book, address_book_fallback) = if dest_row.6.is_some() {
        (dest_row.6.clone(), dest_row.9, dest_row.10.clone())
    } else {
        (src_row.6.clone(), src_row.9, src_row.10.clone())
    };
    diesel::update(chat_row(device_id, dest))
        .set((
            dsl::last_message_ts.eq(src_row.0.max(dest_row.0)),
            dsl::unread_count.eq(unread),
            dsl::unread_initialized.eq(src_row.12 || dest_row.12),
            dsl::pinned_at.eq(dest_row.2.or(src_row.2)),
            dsl::muted_until.eq(muted_until),
            dsl::archived.eq(archived),
            dsl::ephemeral_expiration.eq(dest_row.5.or(src_row.5)),
            dsl::name.eq(name),
            dsl::name_from_address_book.eq(name_from_address_book),
            dsl::address_book_fallback.eq(address_book_fallback),
            dsl::mute_appstate_seen.eq(dest_row.7 || src_row.7),
            dsl::mute_revision.eq(src_row.11.max(dest_row.11).saturating_add(1)),
            dsl::archive_appstate_seen.eq(dest_row.8 || src_row.8),
            dsl::read_boundary_ms.eq(merged.watermark_ms),
            dsl::read_boundary_ids.eq(ids_json),
        ))
        .execute(conn)?;
    recompute_chat_preview(conn, device_id, dest)?;
    diesel::delete(chat_row(device_id, src)).execute(conn)?;
    Ok(())
}

/// Delete a chat's message rows (and their reactions/receipts). With
/// `delete_starred = false`, starred messages and their satellites survive.
pub(super) fn delete_chat_rows(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    delete_starred: bool,
    bound: Option<&RangeBound>,
) -> QueryResult<()> {
    use schema::messages::dsl as m;
    super::shared_history::retire_for_deletion(conn, device_id, chat, delete_starred, bound)?;
    // A keyed boundary covers only selected rows in its final second.
    let through = match bound {
        None => i64::MAX,
        Some(range) if range.keys.is_some() => range.second_start_ms.saturating_sub(1),
        Some(range) => range.second_end_ms,
    };
    if bound.is_some() {
        // Only the scalar prefix remains read for future arrivals. The
        // clear's keys apply to its boundary second, unlike ReadSelf IDs.
        super::read_state::advance_read_state(
            conn,
            device_id,
            chat,
            through.min(wacore::time::now_millis()),
            &[],
        )?;
    }
    diesel::update(
        chat_row(device_id, chat).filter(schema::chats::unread_seed_ms.between(1, through)),
    )
    .set(schema::chats::unread_seed_ms.eq(0))
    .execute(conn)?;
    // Every branch below deletes from the same set — this chat's rows, minus
    // the starred ones when they are spared — and differs only in the time
    // window it adds. A boxed statement is consumed by `execute`, and the
    // keyed branch needs two, so the set is built per statement rather than
    // shared: same SQL, written once.
    let victims = || {
        let query = diesel::delete(
            m::messages.filter(m::device_id.eq(device_id).and(m::chat_jid.eq(chat))),
        )
        .into_boxed();
        match delete_starred {
            true => query,
            false => query.filter(m::starred.eq(false)),
        }
    };
    // The ids this action actually deletes, captured first: satellite rows
    // (reactions, receipts, pins, votes, channel post meta) are cleaned up
    // for exactly these messages. A satellite whose message is merely
    // absent is not proof the message was cleared — pins and votes sync
    // ahead of the message body — so an orphan outside the action's range
    // survives for the message that has not loaded yet.
    let victim_ids: Vec<String> = {
        let query = m::messages
            .filter(m::device_id.eq(device_id).and(m::chat_jid.eq(chat)))
            .into_boxed();
        let query = match delete_starred {
            true => query,
            false => query.filter(m::starred.eq(false)),
        };
        let query = match bound {
            None => query,
            Some(bound) => match &bound.keys {
                None => query.filter(m::timestamp_ms.le(bound.second_end_ms)),
                Some(keys) => query.filter(
                    m::timestamp_ms.lt(bound.second_start_ms).or(m::timestamp_ms
                        .le(bound.second_end_ms)
                        .and(m::msg_id.eq_any(keys.clone()))),
                ),
            },
        };
        if chat.ends_with("@g.us") && (bound.is_some() || !delete_starred) {
            use diesel::sql_types::{Integer, Text};
            // Clearing a sibling cannot establish the author of a pending reaction.
            let victims = query
                .select((m::msg_id, m::sender_jid))
                .load::<(String, String)>(conn)?;
            for chunk in victims.chunks(400) {
                let ids: Vec<_> = chunk.iter().map(|(id, _)| id.as_str()).collect();
                super::reaction::preserve_unscoped_withdrawals(conn, device_id, chat, &ids)?;
                let pairs = vec!["(?, ?)"; chunk.len()].join(",");
                let mut remove = diesel::sql_query(format!(
                    "DELETE FROM reactions WHERE device_id = ? AND chat_jid = ?
                     AND (target_author <> '*' OR emoji <> '')
                     AND (msg_id,target_author) IN (
                         WITH victims(id,author) AS (VALUES {pairs})
                         SELECT id,author FROM victims UNION ALL SELECT id,'*' FROM victims
                     )"
                ))
                .bind::<Integer, _>(device_id)
                .bind::<Text, _>(chat)
                .into_boxed();
                for (id, author) in chunk {
                    remove = remove.bind::<Text, _>(id).bind::<Text, _>(author);
                }
                remove.execute(conn)?;
            }
            victims.into_iter().map(|(id, _)| id).collect()
        } else {
            query.select(m::msg_id).load(conn)?
        }
    };
    // A ranged action only covers messages up to its boundary; rows we
    // materialized after it (live/offline traffic) survive. With a keyed
    // boundary, same-second siblings the action does not name survive too.
    match bound {
        None => {
            victims().execute(conn)?;
        }
        Some(bound) => match &bound.keys {
            None => {
                victims()
                    .filter(m::timestamp_ms.le(bound.second_end_ms))
                    .execute(conn)?;
            }
            Some(keys) => {
                // Everything strictly before the boundary second...
                victims()
                    .filter(m::timestamp_ms.lt(bound.second_start_ms))
                    .execute(conn)?;
                // ...plus the boundary rows the action names explicitly.
                victims()
                    .filter(m::timestamp_ms.le(bound.second_end_ms))
                    .filter(m::msg_id.eq_any(keys))
                    .execute(conn)?;
            }
        },
    }
    // Keep evidence for newer/starred outgoing rows that survived this action.
    // Unowned observations must not attach to a later redelivery of deleted rows.
    super::offline_receipts::forget_unowned(conn, device_id, chat)?;
    delete_message_satellites(conn, device_id, chat, &victim_ids, bound)?;
    Ok(())
}

/// Satellite cleanup for [`delete_chat_rows`]: rows naming a deleted message
/// go with it; orphan rows (message never materialized) go only when the
/// action covers them — an unranged clear covers everything, a ranged one
/// covers orphans timestamped inside its range or named by its boundary
/// keys. Every branch is guarded by the same survivor check: a satellite
/// whose message row is still in the chat — a starred row the clear spared,
/// named at the range boundary or sharing an id with a deleted twin — keeps
/// its reactions, receipts, pin and votes. Table and column names are
/// static literals from this list.
fn delete_message_satellites(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    victim_ids: &[String],
    bound: Option<&RangeBound>,
) -> QueryResult<()> {
    use diesel::sql_types::{BigInt, Integer, Text};
    // (table, target column, satellite timestamp column if it has one)
    const SATELLITES: &[(&str, &str, Option<&str>)] = &[
        ("reactions", "msg_id", Some("ts_ms")),
        ("reaction_withdrawals", "msg_id", Some("second_ms")),
        ("message_receipts", "msg_id", Some("ts_ms")),
        ("pin_in_chat_message", "target_msg_id", Some("pinned_at_ms")),
        ("poll_votes", "poll_msg_id", Some("sender_ts_ms")),
        ("event_responses", "event_id", Some("sender_ts_ms")),
        ("channel_post_meta", "message_id", None),
    ];
    for (table, target, ts_col) in SATELLITES {
        for chunk in victim_ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut query = diesel::sql_query(format!(
                "DELETE FROM {table} WHERE device_id = ? AND chat_jid = ? \
                 AND {target} IN ({placeholders}) AND {target} NOT IN \
                 (SELECT msg_id FROM messages WHERE device_id = ? AND chat_jid = ?)"
            ))
            .bind::<Integer, _>(device_id)
            .bind::<Text, _>(chat)
            .into_boxed();
            for id in chunk {
                query = query.bind::<Text, _>(id);
            }
            query
                .bind::<Integer, _>(device_id)
                .bind::<Text, _>(chat)
                .execute(conn)?;
        }
        // Orphans: the message row is absent, so only the action's own
        // coverage can condemn the satellite.
        let orphan = format!(
            "DELETE FROM {table} WHERE device_id = ? AND chat_jid = ? AND {target} NOT IN \
             (SELECT msg_id FROM messages WHERE device_id = ? AND chat_jid = ?)"
        );
        match bound {
            None => {
                diesel::sql_query(orphan)
                    .bind::<Integer, _>(device_id)
                    .bind::<Text, _>(chat)
                    .bind::<Integer, _>(device_id)
                    .bind::<Text, _>(chat)
                    .execute(conn)?;
            }
            Some(bound) => {
                let Some(ts_col) = ts_col else {
                    // No timestamp to place the orphan inside the range;
                    // keep it for a message that may still load.
                    continue;
                };
                match &bound.keys {
                    None => {
                        diesel::sql_query(format!("{orphan} AND {ts_col} <= ?"))
                            .bind::<Integer, _>(device_id)
                            .bind::<Text, _>(chat)
                            .bind::<Integer, _>(device_id)
                            .bind::<Text, _>(chat)
                            .bind::<BigInt, _>(bound.second_end_ms)
                            .execute(conn)?;
                    }
                    Some(keys) => {
                        diesel::sql_query(format!("{orphan} AND {ts_col} < ?"))
                            .bind::<Integer, _>(device_id)
                            .bind::<Text, _>(chat)
                            .bind::<Integer, _>(device_id)
                            .bind::<Text, _>(chat)
                            .bind::<BigInt, _>(bound.second_start_ms)
                            .execute(conn)?;
                        // Orphans the boundary names explicitly are covered
                        // whatever their own timestamp says; the survivor
                        // guard keeps a spared starred row named there.
                        for chunk in keys.chunks(500) {
                            let placeholders = vec!["?"; chunk.len()].join(",");
                            let mut query = diesel::sql_query(format!(
                                "DELETE FROM {table} WHERE device_id = ? AND chat_jid = ? \
                                 AND {target} IN ({placeholders}) AND {target} NOT IN \
                                 (SELECT msg_id FROM messages WHERE device_id = ? AND chat_jid = ?)"
                            ))
                            .bind::<Integer, _>(device_id)
                            .bind::<Text, _>(chat)
                            .into_boxed();
                            for id in chunk {
                                query = query.bind::<Text, _>(id);
                            }
                            query
                                .bind::<Integer, _>(device_id)
                                .bind::<Text, _>(chat)
                                .execute(conn)?;
                        }
                    }
                }
            }
        }
    }
    for alias in crate::lid::chat_key_candidates(conn, device_id, chat)? {
        delete_msg_secrets(conn, device_id, &alias, chat, victim_ids, bound)?;
    }
    Ok(())
}

/// Remove orphaned `msg_secrets` rows for messages deleted from `chat`.
/// Separate from `SATELLITES` because `msg_secrets` names its chat column
/// `chat` (not `chat_jid`) and stores `message_ts` in Unix seconds.
fn delete_msg_secrets(
    conn: &mut SqliteConnection,
    device_id: i32,
    alias: &str,
    chat: &str,
    victim_ids: &[String],
    bound: Option<&RangeBound>,
) -> QueryResult<()> {
    use diesel::sql_types::{BigInt, Integer, Text};
    let orphan = "DELETE FROM msg_secrets WHERE device_id = ? AND chat = ? AND msg_id NOT IN \
                  (SELECT msg_id FROM messages WHERE device_id = ? AND chat_jid = ?)";
    let query = |sql: String| {
        diesel::sql_query(sql)
            .bind::<Integer, _>(device_id)
            .bind::<Text, _>(alias)
            .bind::<Integer, _>(device_id)
            .bind::<Text, _>(chat)
    };
    let Some(bound) = bound else {
        query(orphan.to_owned()).execute(conn)?;
        return Ok(());
    };
    let (op, timestamp) = if bound.keys.is_some() {
        ("<", bound.second_start_ms)
    } else {
        ("<=", bound.second_end_ms)
    };
    query(format!("{orphan} AND message_ts {op} ?"))
        .bind::<BigInt, _>(timestamp / 1000)
        .execute(conn)?;
    for ids in [victim_ids, bound.keys.as_deref().unwrap_or_default()] {
        for chunk in ids.chunks(500) {
            let placeholders = vec!["?"; chunk.len()].join(",");
            let mut delete = query(format!("{orphan} AND msg_id IN ({placeholders})")).into_boxed();
            for id in chunk {
                delete = delete.bind::<Text, _>(id);
            }
            delete.execute(conn)?;
        }
    }
    Ok(())
}

pub(super) fn remaining_messages(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
) -> QueryResult<i64> {
    use schema::messages::dsl;
    dsl::messages
        .filter(dsl::device_id.eq(device_id).and(dsl::chat_jid.eq(chat)))
        .count()
        .get_result(conn)
}

type ChatRowFilter<'a> = diesel::dsl::Filter<
    schema::chats::table,
    diesel::dsl::And<
        diesel::dsl::Eq<schema::chats::device_id, i32>,
        diesel::dsl::Eq<schema::chats::jid, &'a str>,
    >,
>;

pub(super) fn chat_row(device_id: i32, chat: &str) -> ChatRowFilter<'_> {
    schema::chats::table.filter(
        schema::chats::device_id
            .eq(device_id)
            .and(schema::chats::jid.eq(chat)),
    )
}
