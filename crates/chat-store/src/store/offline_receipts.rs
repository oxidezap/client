//! Receipts drained before their phone-sent messages. Evidence stays private
//! until an outgoing row owns it, and survives writer batches and restarts.
use diesel::prelude::*;
use diesel::sql_types::{BigInt, Integer};

use super::writer::ChangeSet;
use crate::schema::{messages, offline_receipts as pending};

const RETENTION_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// Check for deferred evidence before scanning affected chat components.
pub(super) fn has_pending(conn: &mut SqliteConnection, device: i32) -> QueryResult<bool> {
    diesel::select(diesel::dsl::exists(
        pending::table.filter(pending::device_id.eq(device)),
    ))
    .get_result(conn)
}

/// Retain one offline observation without publishing it; the batch prunes once.
#[allow(clippy::too_many_arguments)]
pub(super) fn retain(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    id: &str,
    user: &str,
    status: i32,
    timestamp: i64,
) -> QueryResult<()> {
    use diesel::query_dsl::methods::FilterDsl;
    let now = wacore::time::now_millis();
    diesel::insert_into(pending::table)
        .values((
            pending::device_id.eq(device),
            pending::chat_jid.eq(chat),
            pending::msg_id.eq(id),
            pending::user_jid.eq(user),
            pending::receipt_type.eq(status),
            pending::ts_ms.eq(timestamp),
            pending::received_at_ms.eq(now),
        ))
        .on_conflict((
            pending::device_id,
            pending::chat_jid,
            pending::msg_id,
            pending::user_jid,
            pending::receipt_type,
        ))
        .do_update()
        .set(pending::ts_ms.eq(timestamp))
        .filter(pending::ts_ms.gt(timestamp))
        .execute(conn)?;
    Ok(())
}

/// Enforce retention once per batch, after matching available outgoing rows.
/// Age is the only bound: a count cap evicts the oldest evidence first,
/// which is exactly the long-offline backlog whose ticks have no other
/// record, and it did so silently.
pub(super) fn prune(conn: &mut SqliteConnection, device: i32) -> QueryResult<()> {
    let now = wacore::time::now_millis();
    diesel::sql_query("DELETE FROM offline_receipts WHERE device_id = ? AND received_at_ms < ?")
        .bind::<Integer, _>(device)
        .bind::<BigInt, _>(now - RETENTION_MS)
        .execute(conn)?;
    Ok(())
}

/// Apply every retained observation whose owner is now materialized, then
/// prune expired evidence. The per-batch path only visits chats the batch
/// touched; the end of the offline drain is where owners that arrived
/// under an alias no batch named get their ticks.
pub(super) fn apply_all(
    conn: &mut SqliteConnection,
    device: i32,
    changes: &mut ChangeSet,
) -> QueryResult<()> {
    let chats: Vec<String> = pending::table
        .filter(pending::device_id.eq(device))
        .select(pending::chat_jid)
        .distinct()
        .load(conn)?;
    for chat in chats {
        apply(conn, device, &chat, changes)?;
    }
    prune(conn, device)
}

/// Match outgoing owners across known aliases and invalidate both chat keys.
/// Applied evidence is consumed in the same transaction as the message update.
pub(super) fn apply(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    changes: &mut ChangeSet,
) -> QueryResult<()> {
    let keys = receipt_keys(conn, device, chat)?;
    let rows = pending::table
        .filter(pending::device_id.eq(device))
        .filter(pending::chat_jid.eq_any(&keys))
        .select((
            pending::chat_jid,
            pending::msg_id,
            pending::user_jid,
            pending::receipt_type,
            pending::ts_ms,
            pending::received_at_ms,
        ))
        .load::<(String, String, String, i32, i64, i64)>(conn)?;
    if rows.is_empty() {
        return Ok(());
    }
    // One owner lookup for the whole backlog, restricted to the pending
    // ids: unowned evidence is retained by age only, so a per-receipt
    // query would repeat against every still-unmatched row on each batch
    // that touches the chat, and an unrestricted one would load the
    // chat's entire outgoing history to match a handful of receipts.
    let pending_ids: Vec<&str> = rows.iter().map(|row| row.1.as_str()).collect();
    let mut owners: std::collections::HashMap<String, (String, bool)> =
        std::collections::HashMap::new();
    // Chunked below SQLite's bound-variable limit: the backlog this
    // matches can itself run to thousands after a long offline drain.
    for chunk in pending_ids.chunks(500) {
        owners.extend(
            messages::table
                .filter(messages::device_id.eq(device))
                .filter(messages::chat_jid.eq_any(&keys))
                .filter(messages::msg_id.eq_any(chunk))
                .filter(messages::from_me.eq(true))
                .select((messages::msg_id, messages::chat_jid, messages::revoked))
                .load::<(String, String, bool)>(conn)?
                .into_iter()
                .map(|(id, key, revoked)| (id, (key, revoked))),
        );
    }
    let cutoff = wacore::time::now_millis() - RETENTION_MS;
    for (wire_chat, id, user, status, timestamp, received) in rows {
        let owner = owners.get(&id).cloned();
        if received >= cutoff {
            let Some((key, revoked)) = owner else {
                continue;
            };
            if !revoked {
                let advanced = super::receipt::advance_status(conn, device, &key, &id, status)?;
                let recorded = super::receipt::record_receipt(
                    conn, device, &key, &id, &user, status, timestamp,
                )?;
                if advanced || recorded {
                    changes.message_chats.insert(wire_chat.clone());
                    changes.message_chats.insert(key);
                }
            }
        }
        diesel::delete(
            pending::table
                .filter(pending::device_id.eq(device))
                .filter(pending::chat_jid.eq(&wire_chat))
                .filter(pending::msg_id.eq(&id))
                .filter(pending::user_jid.eq(&user))
                .filter(pending::receipt_type.eq(status)),
        )
        .execute(conn)?;
    }
    Ok(())
}

/// Discard unowned evidence after deletion, preserving receipts for survivors.
pub(super) fn forget_unowned(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
) -> QueryResult<()> {
    let keys = receipt_keys(conn, device, chat)?;
    let surviving = messages::table
        .filter(messages::device_id.eq(device))
        .filter(messages::chat_jid.eq_any(&keys))
        .filter(messages::msg_id.eq(pending::msg_id))
        .filter(messages::from_me.eq(true));
    diesel::delete(
        pending::table
            .filter(pending::device_id.eq(device))
            .filter(pending::chat_jid.eq_any(&keys))
            .filter(diesel::dsl::not(diesel::dsl::exists(surviving))),
    )
    .execute(conn)?;
    Ok(())
}

// Older stores kept unowned receipts under the original delivery address.
fn receipt_keys(conn: &mut SqliteConnection, device: i32, chat: &str) -> QueryResult<Vec<String>> {
    let mut keys = crate::lid::chat_key_candidates(conn, device, chat)?;
    if keys.iter().any(|key| key == oxidezap_core::META_AI_CHAT) {
        keys.extend(oxidezap_core::META_AI_ALIASES.map(str::to_owned));
    }
    Ok(keys)
}
