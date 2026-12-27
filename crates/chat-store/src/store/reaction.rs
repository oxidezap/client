//! Reactions: one row per (message, sender), the latest wins, and a removal is
//! a tombstone rather than a deletion.

use diesel::prelude::*;

use crate::schema;

pub(super) fn apply_reaction(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    emoji: &str,
    ts_ms: i64,
) -> QueryResult<bool> {
    apply_reaction_with_origin(
        conn,
        device_id,
        chat,
        target_id,
        sender,
        sender.is_empty(),
        emoji,
        ts_ms,
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) fn apply_reaction_with_origin(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    from_me: bool,
    emoji: &str,
    ts_ms: i64,
) -> QueryResult<bool> {
    use schema::reactions::dsl;
    // What this sender already holds, so a redelivery says so rather than
    // buying a reload: an invalidation is a claim that something changed, and
    // the server repeats app-state mutations on every resync.
    let held: Option<(String, i64)> = dsl::reactions
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(chat))
                .and(dsl::msg_id.eq(target_id))
                .and(dsl::sender_jid.eq(sender)),
        )
        .select((dsl::emoji, dsl::ts_ms))
        .first(conn)
        .optional()?;
    if held
        .as_ref()
        .is_some_and(|(held, held_ts)| held == emoji && *held_ts == ts_ms)
    {
        return Ok(false);
    }
    // Empty emoji is a removal tombstone, not a deletion: retaining its
    // timestamp prevents an older history chunk from resurrecting the prior
    // reaction. The read API hides these rows.
    let inserted = diesel::insert_into(dsl::reactions)
        .values((
            dsl::device_id.eq(device_id),
            dsl::chat_jid.eq(chat),
            dsl::msg_id.eq(target_id),
            dsl::sender_jid.eq(sender),
            dsl::emoji.eq(emoji),
            dsl::ts_ms.eq(ts_ms),
        ))
        .on_conflict_do_nothing()
        .execute(conn)?;
    // Latest reaction per sender wins; a stale copy (e.g. from a history
    // chunk) must not replace either a newer live reaction or its tombstone.
    let updated = diesel::update(
        dsl::reactions.filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(chat))
                .and(dsl::msg_id.eq(target_id))
                .and(dsl::sender_jid.eq(sender))
                .and(dsl::ts_ms.le(ts_ms)),
        ),
    )
    .set((dsl::emoji.eq(emoji), dsl::ts_ms.eq(ts_ms)))
    .execute(conn)?;
    let changed = inserted > 0 || updated > 0;
    if changed {
        update_chat_preview_for_reaction(
            conn, device_id, chat, target_id, sender, from_me, emoji, ts_ms,
        )?;
    }
    Ok(changed)
}

#[allow(clippy::too_many_arguments)]
fn update_chat_preview_for_reaction(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    sender: &str,
    from_me: bool,
    emoji: &str,
    ts_ms: i64,
) -> QueryResult<()> {
    use schema::chats::dsl as chats;
    use schema::contacts::dsl as contacts;
    use schema::messages::dsl as msgs;

    let current: Option<(i64, Option<String>)> = chats::chats
        .filter(chats::device_id.eq(device_id).and(chats::jid.eq(chat)))
        .select((chats::last_message_ts, chats::last_message_kind))
        .first(conn)
        .optional()?;

    let Some((current_ts, current_kind)) = current else {
        return Ok(());
    };

    if emoji.is_empty() {
        // Reaction removed: if the chat preview was showing a reaction, restore it
        // from the latest non-revoked message row.
        if current_kind.as_deref() == Some("reaction") {
            let latest: Option<(Option<String>, String)> = msgs::messages
                .filter(msgs::device_id.eq(device_id).and(msgs::chat_jid.eq(chat)))
                .order((msgs::timestamp_ms.desc(), msgs::id.desc()))
                .select((msgs::text_content, msgs::kind))
                .first(conn)
                .optional()?;
            let (preview, kind) = match latest {
                Some((text, k)) => {
                    let p = snippet_for_target(text.as_deref(), &k);
                    (Some(p), Some(k))
                }
                None => (None, None),
            };
            diesel::update(
                chats::chats.filter(chats::device_id.eq(device_id).and(chats::jid.eq(chat))),
            )
            .set((
                chats::last_message_preview.eq(preview),
                chats::last_message_kind.eq(kind),
            ))
            .execute(conn)?;
        }
        return Ok(());
    }

    if ts_ms < current_ts {
        return Ok(());
    }

    let target: Option<(Option<String>, String)> = msgs::messages
        .filter(
            msgs::device_id
                .eq(device_id)
                .and(msgs::chat_jid.eq(chat))
                .and(msgs::msg_id.eq(target_id)),
        )
        .select((msgs::text_content, msgs::kind))
        .first(conn)
        .optional()?;

    let snippet = target
        .map(|(text, kind)| snippet_for_target(text.as_deref(), &kind))
        .unwrap_or_default();

    let canonical_sender = strip_device_suffix(sender);
    let actor = if from_me || sender.is_empty() {
        "You".to_string()
    } else {
        contacts::contacts
            .filter(
                contacts::device_id
                    .eq(device_id)
                    .and(contacts::jid.eq(canonical_sender.as_str())),
            )
            .select((
                contacts::full_name,
                contacts::push_name,
                contacts::business_name,
            ))
            .first::<(Option<String>, Option<String>, Option<String>)>(conn)
            .optional()?
            .and_then(|(full, push, biz)| full.or(push).or(biz))
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| "Someone".to_string())
    };

    let display_emoji = if emoji.starts_with("webp:") || emoji == "[sticker]" {
        "🎭"
    } else {
        emoji
    };
    let preview = if snippet.is_empty() {
        format!("{actor} reacted {display_emoji}")
    } else {
        format!("{actor} reacted {display_emoji} to: \"{snippet}\"")
    };

    diesel::update(chats::chats.filter(chats::device_id.eq(device_id).and(chats::jid.eq(chat))))
        .set((
            chats::last_message_ts.eq(ts_ms),
            chats::last_message_preview.eq(Some(preview)),
            chats::last_message_kind.eq(Some("reaction")),
        ))
        .execute(conn)?;
    Ok(())
}

fn snippet_for_target(text: Option<&str>, kind: &str) -> String {
    if let Some(t) = text.map(str::trim).filter(|s| !s.is_empty()) {
        return t.to_string();
    }
    match kind {
        "audio" | "ptt" => "🎤 Voice message".to_string(),
        "image" => "📷 Photo".to_string(),
        "video" => "🎥 Video".to_string(),
        "sticker" => "🎭 Sticker".to_string(),
        "document" => "📄 Document".to_string(),
        "contact" => "👤 Contact".to_string(),
        "location" => "📍 Location".to_string(),
        "poll" => "📊 Poll".to_string(),
        _ => String::new(),
    }
}

fn strip_device_suffix(jid: &str) -> String {
    let Some((user_part, server)) = jid.split_once('@') else {
        return jid.to_string();
    };
    let user = user_part.split(':').next().unwrap_or(user_part);
    format!("{user}@{server}")
}
