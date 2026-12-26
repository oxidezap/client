CREATE TABLE channel_metadata (
    device_id        INTEGER NOT NULL,
    jid              TEXT NOT NULL,
    role             TEXT NOT NULL DEFAULT 'subscriber',
    verified         INTEGER NOT NULL DEFAULT 0,
    subscriber_count BIGINT NOT NULL DEFAULT 0,
    description      TEXT,
    invite_code      TEXT,
    picture_url      TEXT,
    following        INTEGER NOT NULL DEFAULT 1,
    category         TEXT,
    updated_at       BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (device_id, jid),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE TABLE channel_post_meta (
    device_id    INTEGER NOT NULL,
    chat_jid     TEXT NOT NULL,
    message_id   TEXT NOT NULL,
    server_id    BIGINT NOT NULL,
    views_count  BIGINT,
    PRIMARY KEY (device_id, chat_jid, message_id),
    FOREIGN KEY (device_id) REFERENCES device(id) ON DELETE CASCADE
);

CREATE INDEX idx_channel_post_meta_server
    ON channel_post_meta (device_id, chat_jid, server_id DESC);
