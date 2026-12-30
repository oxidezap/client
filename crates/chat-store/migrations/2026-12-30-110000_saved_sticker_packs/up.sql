CREATE TABLE saved_sticker_packs (
    device_id INTEGER NOT NULL REFERENCES device(id) ON DELETE CASCADE,
    hash BLOB NOT NULL CHECK(length(hash) = 32),
    name TEXT NOT NULL CHECK(length(name) <= 1024),
    tray TEXT CHECK(length(tray) <= 255),
    archive BLOB NOT NULL CHECK(length(archive) BETWEEN 1 AND 26214400),
    PRIMARY KEY(device_id, hash)
);
