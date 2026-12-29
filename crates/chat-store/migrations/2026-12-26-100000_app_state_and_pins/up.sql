CREATE TABLE pin_in_chat_message (
    device_id       INTEGER NOT NULL,
    chat_jid        TEXT NOT NULL,
    target_msg_id   TEXT NOT NULL,
    pin_msg_id      TEXT NOT NULL,
    sender_jid      TEXT NOT NULL,
    pinned          INTEGER NOT NULL DEFAULT 1, -- 1 = PinForAll, 0 = UnpinForAll
    pinned_at_ms    BIGINT NOT NULL,
    expires_at_ms   BIGINT,                     -- NULL = PinDuration::Always
    PRIMARY KEY (device_id, chat_jid, target_msg_id),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE INDEX idx_pin_in_chat_active
    ON pin_in_chat_message (device_id, chat_jid, pinned, pinned_at_ms DESC);

CREATE TABLE app_favorites (
    device_id   INTEGER NOT NULL,
    chat_jid    TEXT NOT NULL,
    position    INTEGER NOT NULL,
    updated_ms  BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, chat_jid),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE TABLE app_labels (
    device_id     INTEGER NOT NULL,
    label_id      TEXT NOT NULL,
    name          TEXT NOT NULL,
    color         INTEGER NOT NULL DEFAULT 0,
    predefined_id INTEGER,
    deleted       INTEGER NOT NULL DEFAULT 0,
    updated_ms    BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, label_id),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE TABLE chat_label_associations (
    device_id   INTEGER NOT NULL,
    label_id    TEXT NOT NULL,
    chat_jid    TEXT NOT NULL,
    updated_ms  BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, label_id, chat_jid),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE INDEX idx_chat_label_assoc_chat
    ON chat_label_associations (device_id, chat_jid);
