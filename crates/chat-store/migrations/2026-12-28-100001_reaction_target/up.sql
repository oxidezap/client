CREATE TABLE reactions_scoped (
    device_id INTEGER NOT NULL REFERENCES device(id) ON DELETE CASCADE,
    chat_jid TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    sender_jid TEXT NOT NULL,
    emoji TEXT NOT NULL,
    ts_ms BIGINT NOT NULL,
    target_author TEXT NOT NULL DEFAULT '*',
    PRIMARY KEY (device_id, chat_jid, msg_id, sender_jid, target_author)
);
INSERT INTO reactions_scoped (device_id, chat_jid, msg_id, sender_jid, emoji, ts_ms)
SELECT device_id, chat_jid, msg_id, sender_jid, emoji, ts_ms FROM reactions;
DROP TABLE reactions;
ALTER TABLE reactions_scoped RENAME TO reactions;
CREATE INDEX reaction_preview_order ON reactions (device_id, chat_jid, ts_ms DESC, sender_jid DESC, msg_id DESC);
