-- When a pending scheduled message will reveal, unix milliseconds.
-- NULL for every other row, and for a peer envelope whose own-device
-- metadata (the only place the time is named) never reaches this device.
ALTER TABLE messages ADD COLUMN scheduled_at_ms BIGINT;
