-- Guild bans. A row means the user may not (re)join the guild. `expires_at`
-- NULL is an indefinite ban; a timestamp lifts it automatically (checked at
-- request time).
CREATE TABLE guild_bans (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    banned_by BIGINT NOT NULL,
    reason TEXT NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL,
    expires_at BIGINT,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_bans_guild_idx ON guild_bans (guild_id, expires_at);
