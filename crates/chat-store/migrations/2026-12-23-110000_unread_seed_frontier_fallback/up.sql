-- A legacy positive badge with no chat timestamp got seed frontier 0 from
-- the previous migration, which reads as "no seed" and leaves the badge
-- unprotected against recounts. The newest stored message is the frontier
-- the history path derives in this shape; migration time is its fallback
-- when no message materialized, matching the arrival-time frontier.
UPDATE chats
SET unread_seed_ms = COALESCE(
    NULLIF(
        (
            SELECT MAX(timestamp_ms)
            FROM messages
            WHERE device_id = chats.device_id AND chat_jid = chats.jid
        ),
        0
    ),
    CAST(strftime('%s', 'now') AS INTEGER) * 1000
)
WHERE unread_count > 0 AND unread_seed_ms = 0 AND last_message_ts = 0;
