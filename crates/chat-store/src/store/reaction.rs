//! Reactions: one row per (message, sender), the latest wins, and a removal is
//! a tombstone rather than a deletion.

use diesel::prelude::*;

use crate::schema;

/// Empty names this account, as in messages.sender_jid. A missing author
/// is distinct from that account, including on pre-migration rows.
pub(crate) const UNSCOPED: &str = "*";

pub(super) struct ReactionWrite<'a> {
    pub target_id: &'a str,
    pub target_author: Option<&'a str>,
    pub sender: &'a str,
    pub emoji: &'a str,
    pub time: ReactionTime,
    pub sticker_fallback: bool,
}

pub(super) enum ReactionTime {
    Exact(i64),
    WithdrawalSecond(i64),
}

impl ReactionTime {
    pub(super) fn incoming(sender_ms: Option<i64>, stanza_ms: i64, removal: bool) -> Self {
        match sender_ms.filter(|&ms| ms > 0) {
            Some(ms) => Self::Exact(crate::types::clamp_ms(ms)),
            None if removal && stanza_ms.rem_euclid(1000) == 0 => Self::WithdrawalSecond(stanza_ms),
            None => Self::Exact(stanza_ms),
        }
    }

    fn resolve(self, previous: Option<i64>) -> i64 {
        match self {
            Self::Exact(ms) => ms,
            // An imprecise removal covers the last known add, leaving room
            // for a later timestamped add in the same second.
            Self::WithdrawalSecond(ms) => previous
                .filter(|at| at.div_euclid(1000) == ms.div_euclid(1000))
                .unwrap_or(ms),
        }
    }
}

impl<'a> ReactionWrite<'a> {
    pub(super) fn incoming(
        message: &'a waproto::whatsapp::Message,
        target_id: &'a str,
        sender: &'a str,
        from_me: bool,
        emoji: &'a str,
        ts_ms: i64,
    ) -> Self {
        let base = crate::normalized_message(message);
        let reaction = base.reaction_message.as_option();
        let key = reaction.and_then(|r| r.key.as_option()).or_else(|| {
            crate::materialize::message_association(message)?
                .parent_message_key
                .as_option()
        });
        let sender = if from_me { "" } else { sender };
        let target_author = key.and_then(|key| {
            if key.from_me == Some(true) {
                Some(sender)
            } else {
                key.participant.as_deref()
            }
        });
        Self {
            target_id,
            target_author,
            sender,
            emoji,
            time: ReactionTime::incoming(
                reaction.and_then(|r| r.sender_timestamp_ms),
                ts_ms,
                emoji.is_empty(),
            ),
            sticker_fallback: reaction.is_none(),
        }
    }
}

pub(crate) fn target_author(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    id: &str,
    author: Option<&str>,
) -> QueryResult<String> {
    use super::message_identity::{matching_rows, stored_sender};
    if !chat.ends_with("@g.us") {
        return Ok(UNSCOPED.to_owned());
    }
    let Some(author) = author else {
        let mut candidates = super::message_rows::message_row(device, chat, id)
            .select(schema::messages::sender_jid)
            .limit(2)
            .load::<String>(conn)?;
        return Ok(if candidates.len() == 1 {
            candidates.remove(0)
        } else {
            UNSCOPED.to_owned()
        });
    };
    if author.is_empty() {
        return Ok(String::new());
    }
    let bare = stored_sender(author, false);
    if let Some(row) = matching_rows(conn, device, chat, id, false, &bare)?
        .into_iter()
        .next()
    {
        return Ok(row.sender_jid);
    }
    if super::message_identity::own_participant_jids(conn, device)?.contains(&bare) {
        return Ok(String::new());
    }
    Ok(bare)
}

pub(crate) struct ReactionKey {
    pub(crate) target: String,
    pub(super) sender: String,
    duplicates: bool,
}

/// The writer and the live event must select the same row. An authorless
/// removal can use a reactor's sole target, but a new reaction cannot guess
/// between colliding messages. Before either message arrives it can wait.
pub(crate) fn reaction_key(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    id: &str,
    author: Option<&str>,
    reactor: &str,
    removal: bool,
) -> QueryResult<Option<ReactionKey>> {
    use schema::reactions::dsl as r;
    let mut target = target_author(conn, device, chat, id, author)?;
    let mut sender = super::message_identity::stored_sender(reactor, reactor.is_empty());
    let group = chat.ends_with("@g.us");
    if !group && !chat.ends_with("@lid") && !chat.ends_with("@s.whatsapp.net") {
        return Ok(Some(ReactionKey {
            target,
            sender,
            duplicates: false,
        }));
    }
    let keys = crate::lid::chat_key_candidates(conn, device, &sender)?;
    let mut existing = r::reactions
        .filter(r::device_id.eq(device))
        .filter(r::chat_jid.eq(chat))
        .filter(r::msg_id.eq(id))
        .filter(r::sender_jid.eq_any(&keys).or(r::sender_jid.like("%:%@%")))
        .select((r::target_author, r::sender_jid))
        .order((r::ts_ms.desc(), r::emoji.eq("").desc(), r::sender_jid.asc()))
        .load::<(String, String)>(conn)?;
    // Pre-upgrade keys can include a companion device suffix.
    existing.retain(|(_, held)| {
        keys.contains(held) || keys.contains(&super::message_identity::stored_sender(held, false))
    });
    if group && target == UNSCOPED {
        let mut scoped = existing.iter().filter(|(a, _)| a != UNSCOPED);
        if removal
            && let Some((only, _)) = scoped.next()
            && scoped.all(|(a, _)| a == only)
        {
            target.clone_from(only);
        } else if existing.iter().any(|(a, _)| a != UNSCOPED)
            && super::message_rows::message_row(device, chat, id)
                .select(schema::messages::id)
                .first::<i64>(conn)
                .optional()?
                .is_some()
        {
            return Ok(None);
        }
    }
    if let Some((_, held)) = existing
        .iter()
        .find(|(a, _)| *a == target)
        .or_else(|| existing.iter().find(|(a, _)| a == UNSCOPED))
    {
        sender.clone_from(held);
    }
    let duplicates = existing
        .iter()
        .filter(|(author, _)| *author == target)
        .nth(1)
        .is_some();
    Ok(Some(ReactionKey {
        target,
        sender,
        duplicates,
    }))
}

/// Rebind early reactions once the target or its PN/LID mapping arrives.
/// Keep the latest event per reactor, including removal tombstones.
pub(super) fn bind_pending(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    id: &str,
) -> QueryResult<bool> {
    use diesel::sql_types::{Integer, Text};
    use schema::reactions::dsl as r;
    if !chat.ends_with("@g.us") {
        return Ok(false);
    }
    let authors = r::reactions
        .filter(r::device_id.eq(device))
        .filter(r::chat_jid.eq(chat))
        .filter(r::msg_id.eq(id))
        .group_by(r::target_author)
        .select((r::target_author, diesel::dsl::count_star()))
        .load::<(String, i64)>(conn)?;
    let multiple = authors.len() > 1 || authors.first().is_some_and(|(_, n)| *n > 1);
    let mut changed = false;
    for (old, _) in authors {
        let resolved = target_author(
            conn,
            device,
            chat,
            id,
            (old != UNSCOPED).then_some(old.as_str()),
        )?;
        if old == resolved || resolved == UNSCOPED {
            continue;
        }
        diesel::sql_query("INSERT INTO reactions (device_id,chat_jid,msg_id,sender_jid,emoji,ts_ms,target_author)
            SELECT device_id,chat_jid,msg_id,sender_jid,emoji,ts_ms,? FROM reactions
            WHERE device_id=? AND chat_jid=? AND msg_id=? AND target_author=?
            ON CONFLICT(device_id,chat_jid,msg_id,sender_jid,target_author) DO UPDATE
            SET emoji=excluded.emoji, ts_ms=excluded.ts_ms
            WHERE excluded.ts_ms>reactions.ts_ms OR (excluded.ts_ms=reactions.ts_ms AND excluded.emoji='')")
            .bind::<Text,_>(&resolved).bind::<Integer,_>(device)
            .bind::<Text,_>(chat).bind::<Text,_>(id).bind::<Text,_>(&old).execute(conn)?;
        diesel::delete(
            r::reactions
                .filter(r::device_id.eq(device))
                .filter(r::chat_jid.eq(chat))
                .filter(r::msg_id.eq(id))
                .filter(r::target_author.eq(&old)),
        )
        .execute(conn)?;
        changed = true;
    }
    if multiple {
        changed |= merge_reactors(conn, device, chat, id)?;
    }
    Ok(changed)
}

// Mappings can arrive after both the reaction and its withdrawal. Keep
// the newest row for each (target, reactor), preferring a removal on ties.
fn merge_reactors(
    conn: &mut SqliteConnection,
    device: i32,
    chat: &str,
    id: &str,
) -> QueryResult<bool> {
    use schema::reactions::dsl as r;
    let rows = r::reactions
        .filter(r::device_id.eq(device))
        .filter(r::chat_jid.eq(chat))
        .filter(r::msg_id.eq(id))
        .order((r::ts_ms.desc(), r::emoji.eq("").desc(), r::sender_jid.asc()))
        .select((r::target_author, r::sender_jid))
        .load::<(String, String)>(conn)?;
    let bare: Vec<_> = rows
        .iter()
        .map(|(_, sender)| super::message_identity::stored_sender(sender, sender.is_empty()))
        .collect();
    let aliases = crate::lid::chat_key_candidates_batch(conn, device, &bare)?;
    let mut seen = std::collections::HashSet::new();
    let mut changed = false;
    for ((target, sender), key) in rows.iter().zip(&bare) {
        let canonical = aliases
            .get(key)
            .and_then(|keys| keys.iter().min())
            .unwrap_or(key);
        if !seen.insert((target, canonical)) {
            diesel::delete(
                r::reactions
                    .filter(r::device_id.eq(device))
                    .filter(r::chat_jid.eq(chat))
                    .filter(r::msg_id.eq(id))
                    .filter(r::sender_jid.eq(sender))
                    .filter(r::target_author.eq(target)),
            )
            .execute(conn)?;
            changed = true;
        }
    }
    Ok(changed)
}

pub(super) fn reconcile_targets(
    conn: &mut SqliteConnection,
    device: i32,
    chat: Option<&str>,
    senders: Option<&[String]>,
    changes: &mut super::writer::ChangeSet,
) -> QueryResult<()> {
    use schema::reactions::dsl as r;
    let mut changed = std::collections::HashSet::new();
    let mut reconcile = |authors: Option<&[String]>| -> QueryResult<()> {
        let mut query = r::reactions.filter(r::device_id.eq(device))
            .filter(r::chat_jid.like("%@g.us"))
            .filter(diesel::dsl::sql::<diesel::sql_types::Bool>(
                "(EXISTS (SELECT 1 FROM messages m WHERE m.device_id=reactions.device_id AND m.chat_jid=reactions.chat_jid AND m.msg_id=reactions.msg_id AND m.sender_jid <> reactions.target_author)
                 OR EXISTS (SELECT 1 FROM reactions other WHERE other.device_id=reactions.device_id
                     AND other.chat_jid=reactions.chat_jid AND other.msg_id=reactions.msg_id
                     AND other.sender_jid <> reactions.sender_jid AND other.target_author=reactions.target_author))"))
            .into_boxed();
        if let Some(chat) = chat {
            query = query.filter(r::chat_jid.eq(chat));
        }
        if let Some(authors) = authors {
            query = query.filter(
                r::target_author
                    .eq_any(authors)
                    .or(r::sender_jid.eq_any(authors)),
            );
        }
        let targets = query
            .select((r::chat_jid, r::msg_id))
            .distinct()
            .load::<(String, String)>(conn)?;
        for (chat, id) in targets {
            if bind_pending(conn, device, &chat, &id)? {
                changed.insert(chat);
            }
        }
        Ok(())
    };
    if let Some(senders) = senders {
        for chunk in senders.chunks(crate::queries::BIND_CHUNK) {
            reconcile(Some(chunk))?;
        }
    } else {
        reconcile(None)?;
    }
    for chat in changed {
        super::chat_rows::recompute_chat_preview(conn, device, &chat)?;
        changes.chats = true;
        changes.message_chats.insert(chat);
    }
    Ok(())
}

pub(super) fn apply_reaction(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    write: ReactionWrite<'_>,
) -> QueryResult<bool> {
    use schema::reactions::dsl;
    let ReactionWrite {
        target_id,
        target_author: author,
        sender,
        emoji,
        time,
        sticker_fallback,
    } = write;
    let Some(ReactionKey {
        target: author,
        sender,
        duplicates,
    }) = reaction_key(
        conn,
        device_id,
        chat,
        target_id,
        author,
        sender,
        emoji.is_empty(),
    )?
    else {
        return Ok(false);
    };
    let collapsed = duplicates && merge_reactors(conn, device_id, chat, target_id)?;
    let sender = sender.as_str();
    // A reaction can predate both the message and its participant. Once
    // there is a single possible owner, replacements use that same row.
    if author != UNSCOPED {
        diesel::sql_query("UPDATE OR IGNORE reactions SET target_author = ?1 WHERE device_id = ?2 AND chat_jid = ?3 \
            AND msg_id = ?4 AND sender_jid = ?5 AND target_author = '*' AND NOT EXISTS \
            (SELECT 1 FROM messages WHERE device_id = ?2 AND chat_jid = ?3 AND msg_id = ?4 AND sender_jid <> ?1)")
            .bind::<diesel::sql_types::Text,_>(&author).bind::<diesel::sql_types::Integer,_>(device_id)
            .bind::<diesel::sql_types::Text,_>(chat).bind::<diesel::sql_types::Text,_>(target_id)
            .bind::<diesel::sql_types::Text,_>(sender).execute(conn)?;
    }
    // What this sender already holds, so a redelivery says so rather than
    // buying a reload: an invalidation is a claim that something changed, and
    // the server repeats app-state mutations on every resync.
    let held: Option<(String, i64)> = dsl::reactions
        .filter(
            dsl::device_id
                .eq(device_id)
                .and(dsl::chat_jid.eq(chat))
                .and(dsl::msg_id.eq(target_id))
                .and(dsl::sender_jid.eq(sender))
                .and(dsl::target_author.eq(&author)),
        )
        .select((dsl::emoji, dsl::ts_ms))
        .first(conn)
        .optional()?;
    let ts_ms = time.resolve(held.as_ref().map(|(_, ts)| *ts));
    if held.as_ref().is_some_and(|(held, held_ts)| {
        *held_ts == ts_ms
            && (held == emoji || (sticker_fallback && held.starts_with("webp:")) || held.is_empty())
    }) {
        if collapsed {
            super::chat_rows::recompute_chat_preview(conn, device_id, chat)?;
        }
        return Ok(collapsed);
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
            dsl::target_author.eq(&author),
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
                .and(dsl::target_author.eq(&author))
                .and(dsl::ts_ms.le(ts_ms)),
        ),
    )
    .set((dsl::emoji.eq(emoji), dsl::ts_ms.eq(ts_ms)))
    .execute(conn)?;
    let changed = collapsed || inserted > 0 || updated > 0;
    if changed {
        use schema::chats::dsl as chats;
        let current: Option<(i64, Option<String>)> = super::chat_rows::chat_row(device_id, chat)
            .select((chats::last_message_ts, chats::last_message_kind))
            .first(conn)
            .optional()?;
        if let Some((activity, kind)) = current
            && (kind.as_deref() == Some("reaction") || (!emoji.is_empty() && ts_ms >= activity))
        {
            super::chat_rows::recompute_chat_preview(conn, device_id, chat)?;
        }
    }
    Ok(changed)
}

/// Pending rows stay hidden while multiple senders remain possible.
/// A later PN/LID merge can bind them to a single surviving author.
pub(crate) const UNAMBIGUOUS: &str =
    "(reactions.target_author <> '*' OR reactions.chat_jid NOT LIKE '%@g.us'
    OR NOT EXISTS (SELECT 1 FROM messages m WHERE m.device_id=reactions.device_id
        AND m.chat_jid=reactions.chat_jid AND m.msg_id=reactions.msg_id LIMIT 1 OFFSET 1))";

/// Missing targets can still arrive after an offline reaction. A known
/// tombstone may only suppress a reaction to its own author.
const VISIBLE_TARGET: &str = "NOT EXISTS (SELECT 1 FROM messages m WHERE m.device_id = reactions.device_id \
     AND m.chat_jid = reactions.chat_jid AND m.msg_id = reactions.msg_id AND m.revoked \
     AND (reactions.target_author = '*' OR m.sender_jid = reactions.target_author))";

pub(super) fn latest_preview(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    since: i64,
) -> QueryResult<Option<String>> {
    use schema::reactions::dsl as reactions;
    // Aggregate channel counts (`count:<N>:<emoji>`) are post metadata, not
    // a person's reaction, and never owned the preview.
    let newest: Option<(String, String, String, String)> = reactions::reactions
        .filter(diesel::dsl::sql::<diesel::sql_types::Bool>(UNAMBIGUOUS))
        .filter(diesel::dsl::sql::<diesel::sql_types::Bool>(VISIBLE_TARGET))
        .filter(
            reactions::device_id
                .eq(device_id)
                .and(reactions::chat_jid.eq(chat))
                .and(reactions::ts_ms.ge(since))
                .and(reactions::emoji.ne(""))
                .and(reactions::sender_jid.not_like("count:%")),
        )
        .order((
            reactions::ts_ms.desc(),
            reactions::sender_jid.desc(),
            reactions::msg_id.desc(),
        ))
        .select((
            reactions::msg_id,
            reactions::sender_jid,
            reactions::emoji,
            reactions::target_author,
        ))
        .first(conn)
        .optional()?;

    newest
        .map(|(target, sender, emoji, author)| {
            reaction_preview_text(conn, device_id, chat, &target, &author, &sender, &emoji)
        })
        .transpose()
}

fn reaction_preview_text(
    conn: &mut SqliteConnection,
    device_id: i32,
    chat: &str,
    target_id: &str,
    author: &str,
    sender: &str,
    emoji: &str,
) -> QueryResult<String> {
    use schema::contacts::dsl as contacts;
    use schema::messages::dsl as msgs;

    let candidates = msgs::messages
        .filter(
            msgs::device_id
                .eq(device_id)
                .and(msgs::chat_jid.eq(chat))
                .and(msgs::msg_id.eq(target_id))
                .and(msgs::revoked.eq(false)),
        )
        .order(msgs::id.asc())
        .select((msgs::text_content, msgs::kind));
    let target: Option<(Option<String>, String)> = if author == UNSCOPED {
        candidates.first(conn)
    } else {
        candidates.filter(msgs::sender_jid.eq(author)).first(conn)
    }
    .optional()?;

    let snippet = target
        .map(|(text, kind)| snippet_for_target(text.as_deref(), &kind))
        .unwrap_or_default();

    let canonical_sender = strip_device_suffix(sender);
    let actor = if sender.is_empty() {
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
    Ok(if snippet.is_empty() {
        format!("{actor} reacted {display_emoji}")
    } else {
        format!("{actor} reacted {display_emoji} to: \"{snippet}\"")
    })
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
