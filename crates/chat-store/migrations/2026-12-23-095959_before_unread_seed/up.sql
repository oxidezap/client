-- This must run before the seed migration. That migration stamps local
-- counts too, so remember the distinction even if preparation is interrupted.
INSERT OR IGNORE INTO chat_store_meta(key, value)
SELECT 'before_unread_seed', '1'
WHERE NOT EXISTS (SELECT 1 FROM __diesel_schema_migrations WHERE version = '20261223100000');
