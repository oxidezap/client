UPDATE chats
SET unread_seed_ms = 0
WHERE unread_count > 0 AND last_message_ts = 0;
