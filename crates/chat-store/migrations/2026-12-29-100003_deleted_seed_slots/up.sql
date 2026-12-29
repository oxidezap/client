-- An explicit delete removes the message. Only its provisional position
-- can still affect a phone count while more history is arriving.
CREATE TABLE deleted_seed_slots (
    device_id INTEGER NOT NULL,
    chat_jid TEXT NOT NULL,
    msg_id TEXT NOT NULL,
    sender_jid TEXT NOT NULL,
    timestamp_ms BIGINT NOT NULL,
    seq BIGINT NOT NULL,
    revoke_ms BIGINT NOT NULL,
    PRIMARY KEY (device_id, chat_jid, msg_id, sender_jid),
    FOREIGN KEY (device_id, chat_jid) REFERENCES chats(device_id, jid) ON DELETE CASCADE
);

CREATE TRIGGER retire_deleted_seed_slots AFTER UPDATE OF unread_seed_ms, read_boundary_ms ON chats
WHEN OLD.unread_seed_ms <> NEW.unread_seed_ms
  OR (OLD.read_boundary_ms < OLD.unread_seed_ms AND NEW.read_boundary_ms >= OLD.unread_seed_ms)
BEGIN
    DELETE FROM deleted_seed_slots WHERE device_id = OLD.device_id AND chat_jid = OLD.jid;
END;
