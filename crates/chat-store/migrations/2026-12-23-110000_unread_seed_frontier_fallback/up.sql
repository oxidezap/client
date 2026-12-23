-- A legacy positive badge with no chat timestamp got seed frontier 0 from
-- the previous migration, which reads as "no seed" and leaves the badge
-- unprotected against recounts. The seeded rows' own frontier is only
-- known when the materialized unread rows account for the whole badge:
-- older backfill stored beside a snapshot whose rows never arrived is
-- not that frontier, and a zero snapshot covering only the backfill must
-- not clear the badge. When the rows do account for it, their newest
-- timestamp is the frontier, capped at migration time so a future-dated
-- row cannot outrun the clock-capped read frontier forever. Otherwise
-- the snapshot arrived sometime before this migration, so migration
-- time is the frontier, matching the arrival-time fallback the history
-- path uses when a snapshot carries no timestamp of its own.
UPDATE chats
SET unread_seed_ms = CASE
    WHEN (
        SELECT COUNT(*)
        FROM messages
        WHERE device_id = chats.device_id
          AND chat_jid = chats.jid
          AND from_me = 0
          AND local_revoke_placeholder = 0
          AND received_as_shared_history = 0
          AND rendition_parent_id IS NULL
          AND kind NOT IN ('history_notice', 'group_membership', 'scheduled_message')
          AND timestamp_ms > chats.read_boundary_ms
          AND NOT (
              chats.read_boundary_ids IS NOT NULL
              AND instr(chats.read_boundary_ids, '"' || msg_id || '"') > 0
          )
    ) >= chats.unread_count
    THEN MIN(
        (
            SELECT MAX(timestamp_ms)
            FROM messages
            WHERE device_id = chats.device_id
              AND chat_jid = chats.jid
              AND from_me = 0
              AND local_revoke_placeholder = 0
              AND received_as_shared_history = 0
              AND rendition_parent_id IS NULL
              AND kind NOT IN ('history_notice', 'group_membership', 'scheduled_message')
              AND timestamp_ms > chats.read_boundary_ms
              AND NOT (
                  chats.read_boundary_ids IS NOT NULL
                  AND instr(chats.read_boundary_ids, '"' || msg_id || '"') > 0
              )
        ),
        CAST(strftime('%s', 'now') AS INTEGER) * 1000
    )
    ELSE CAST(strftime('%s', 'now') AS INTEGER) * 1000
END
WHERE unread_count > 0 AND unread_seed_ms = 0 AND last_message_ts = 0;
