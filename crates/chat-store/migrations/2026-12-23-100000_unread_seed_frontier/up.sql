ALTER TABLE chats ADD COLUMN unread_seed_ms BIGINT NOT NULL DEFAULT 0;
-- Existing positive badges may be history seeds for rows that never
-- materialized; until a read frontier passes the chat head, the post-sync
-- recount must not replace them with a local row count.
UPDATE chats SET unread_seed_ms = last_message_ts WHERE unread_count > 0;
