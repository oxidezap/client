-- Live arrivals own their unread slot regardless of their timestamp.
-- Older rows have no provenance and retain the history-tail rule.
ALTER TABLE messages ADD COLUMN unread_live BOOLEAN NOT NULL DEFAULT FALSE;
