-- A coarse withdrawal is an event, independent of which copy of
-- the target survives a later identity merge.
CREATE TABLE reaction_withdrawals (
    device_id INTEGER NOT NULL REFERENCES device(id) ON DELETE CASCADE,
    chat_jid TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    second_ms BIGINT NOT NULL,
    event_id TEXT NOT NULL,
    sender_jid TEXT NOT NULL,
    PRIMARY KEY (device_id, chat_jid, msg_id, second_ms, event_id, sender_jid)
) WITHOUT ROWID;

INSERT OR IGNORE INTO reaction_withdrawals
SELECT device_id, chat_jid, msg_id, ts_ms - ts_ms % 1000, withdrawal_id, sender_jid
FROM reactions WHERE withdrawal_id IS NOT NULL;

ALTER TABLE reactions DROP COLUMN withdrawal_id;

CREATE TRIGGER expire_reaction_withdrawals AFTER UPDATE OF ts_ms ON reactions
WHEN NEW.ts_ms / 1000 > OLD.ts_ms / 1000
BEGIN
    DELETE FROM reaction_withdrawals WHERE device_id = NEW.device_id
        AND chat_jid = NEW.chat_jid AND msg_id = NEW.msg_id
        AND second_ms < (SELECT MIN(ts_ms / 1000) * 1000 FROM reactions
            WHERE device_id = NEW.device_id AND chat_jid = NEW.chat_jid AND msg_id = NEW.msg_id);
END;
