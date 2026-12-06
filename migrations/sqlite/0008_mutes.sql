-- Per-member mutes.
--
-- `muted_until` is NULL for "not muted". A timestamp means the member may not
-- write until that time (milliseconds since the epoch). Indefinite mutes use
-- `i64::MAX`. Expiry is evaluated at request time, so no background job is
-- required to lift a mute.
ALTER TABLE chat_members ADD COLUMN muted_until BIGINT;
ALTER TABLE guild_members ADD COLUMN muted_until BIGINT;
