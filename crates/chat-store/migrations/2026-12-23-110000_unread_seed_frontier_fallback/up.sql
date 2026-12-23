-- A legacy positive badge with no chat timestamp got seed frontier 0 from
-- the previous migration, which reads as "no seed" and leaves the badge
-- unprotected against recounts. Migration time is the same frontier the
-- history path uses when a snapshot carries no timestamp of its own.
UPDATE chats
SET unread_seed_ms = CAST(strftime('%s', 'now') AS INTEGER) * 1000
WHERE unread_count > 0 AND unread_seed_ms = 0 AND last_message_ts = 0;
