CREATE INDEX reaction_preview_order ON reactions (device_id, chat_jid, ts_ms DESC, sender_jid DESC, msg_id DESC);
