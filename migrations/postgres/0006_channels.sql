-- Telegram-style channels.
--
-- `username` turns a channel into a public, discoverable one joinable via
-- @username; private channels keep it NULL and are joined by invite (members are
-- added by an admin). `comments_enabled` gates comment creation.
--
-- `messages.comment_on` marks a comment and points at the top-level post it
-- belongs to. Top-level posts keep `comment_on = NULL`; `reply_to` still links a
-- post to another post or a comment to another comment in the same thread.
ALTER TABLE chats ADD COLUMN username TEXT;
ALTER TABLE chats ADD COLUMN comments_enabled BIGINT NOT NULL DEFAULT 1;
CREATE UNIQUE INDEX chats_username_idx ON chats (username);

ALTER TABLE messages ADD COLUMN comment_on BIGINT;
CREATE INDEX messages_comment_on_idx ON messages (comment_on, id);
