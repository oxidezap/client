ALTER TABLE messages ADD COLUMN viewport_read BOOLEAN NOT NULL DEFAULT FALSE;

-- Channel fetches used READ (4) without owning an unread slot.
-- Live channel arrivals used DELIVERY_ACK (3) and retain their badges.
UPDATE messages
SET viewport_read = TRUE, unread_live = FALSE
WHERE chat_jid LIKE '%@newsletter' AND NOT from_me AND unread_live AND status = 4;
