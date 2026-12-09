CREATE INDEX idx_messages_scheduled_pending ON messages (device_id, chat_jid)
    WHERE kind = 'scheduled_message';
