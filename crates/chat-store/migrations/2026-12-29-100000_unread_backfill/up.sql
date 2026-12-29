-- A history row delivered without an unread count did not add to the badge.
-- A later phone snapshot can supply the missing count.
ALTER TABLE messages ADD COLUMN unread_backfill BOOLEAN NOT NULL DEFAULT FALSE;
