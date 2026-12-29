-- Keep the deletion time separately when history supplies the original
-- timestamp. Later chunks can change which row owned a phone snapshot slot.
ALTER TABLE messages ADD COLUMN seed_revoke_ms BIGINT;
