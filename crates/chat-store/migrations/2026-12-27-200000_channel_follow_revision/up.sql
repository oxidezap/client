-- Monotonic per-channel follow revision, captured before a metadata
-- request so an in-flight list_subscribed()/get_metadata() response cannot
-- undo a follow/unfollow decision made while it was in flight. Mirrors
-- chats.mute_revision for channel mute state.
ALTER TABLE channel_metadata ADD COLUMN follow_revision BIGINT NOT NULL DEFAULT 0;
