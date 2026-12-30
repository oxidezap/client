CREATE TABLE event_responses (
    device_id INTEGER NOT NULL REFERENCES device(id) ON DELETE CASCADE,
    chat_jid TEXT NOT NULL,
    event_id TEXT NOT NULL,
    responder_jid TEXT NOT NULL,
    enc_payload BLOB NOT NULL,
    enc_iv BLOB NOT NULL,
    sender_ts_ms BIGINT NOT NULL,
    PRIMARY KEY (device_id, chat_jid, event_id, responder_jid)
);
