CREATE TABLE poll_votes (
    device_id     INTEGER NOT NULL,
    chat_jid      TEXT NOT NULL,
    poll_msg_id   TEXT NOT NULL,
    voter_jid     TEXT NOT NULL,
    enc_payload   BLOB NOT NULL,
    enc_iv        BLOB NOT NULL,
    sender_ts_ms  BIGINT NOT NULL,
    PRIMARY KEY (device_id, chat_jid, poll_msg_id, voter_jid),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE INDEX idx_poll_votes_lookup
    ON poll_votes (device_id, chat_jid, poll_msg_id);
