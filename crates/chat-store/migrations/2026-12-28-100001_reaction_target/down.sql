CREATE TABLE reactions_legacy (
    device_id INTEGER NOT NULL REFERENCES device(id) ON DELETE CASCADE,
    chat_jid TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    sender_jid TEXT NOT NULL,
    emoji TEXT NOT NULL,
    ts_ms BIGINT NOT NULL,
    PRIMARY KEY (device_id, chat_jid, msg_id, sender_jid)
);
-- The old key has no author. Keep the newest change, preferring a removal on ties.
INSERT OR REPLACE INTO reactions_legacy
SELECT device_id, chat_jid, msg_id, sender_jid, emoji, ts_ms FROM reactions
ORDER BY ts_ms, (emoji = ''), target_author;
DROP TABLE reactions;
ALTER TABLE reactions_legacy RENAME TO reactions;
CREATE INDEX reaction_preview_order ON reactions (device_id, chat_jid, ts_ms DESC, sender_jid DESC, msg_id DESC);
