-- Discord-style guilds (servers) with named text and voice channels.
--
-- A guild is a container of channels with its own membership/roles. Text
-- channels are backed by a regular `chats` row so messages, reactions, pins and
-- E2EE envelopes are reused; `chats.guild_id` marks such a chat as managed and
-- hides it from the normal chat list. Voice channels have no chat: their
-- participant roster is ephemeral and kept in memory.
CREATE TABLE guilds (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    name TEXT NOT NULL,
    owner_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    deleted_at BIGINT
);
CREATE INDEX guilds_owner_idx ON guilds (owner_id);

CREATE TABLE guild_members (
    guild_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    role TEXT NOT NULL,
    joined_at BIGINT NOT NULL,
    PRIMARY KEY (guild_id, user_id)
);
CREATE INDEX guild_members_user_idx ON guild_members (user_id);

CREATE TABLE guild_channels (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    guild_id BIGINT NOT NULL,
    name TEXT NOT NULL,
    kind TEXT NOT NULL,
    position BIGINT NOT NULL DEFAULT 0,
    chat_id BIGINT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    deleted_at BIGINT
);
CREATE INDEX guild_channels_guild_idx ON guild_channels (guild_id, position, id);
CREATE INDEX guild_channels_chat_idx ON guild_channels (chat_id);

ALTER TABLE chats ADD COLUMN guild_id BIGINT;
CREATE INDEX chats_guild_idx ON chats (guild_id);
