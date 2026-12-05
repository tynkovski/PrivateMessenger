CREATE TABLE users (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    username TEXT NOT NULL,
    username_lower TEXT NOT NULL UNIQUE,
    password_hash TEXT NOT NULL,
    display_name TEXT NOT NULL DEFAULT '',
    bio TEXT NOT NULL DEFAULT '',
    avatar_id BIGINT,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    deleted_at BIGINT,
    suspended_until BIGINT,
    is_admin BIGINT NOT NULL DEFAULT 0,
    privacy_avatar BIGINT NOT NULL DEFAULT 1,
    privacy_bio BIGINT NOT NULL DEFAULT 1,
    privacy_presence BIGINT NOT NULL DEFAULT 1,
    privacy_last_seen BIGINT NOT NULL DEFAULT 1,
    privacy_read_receipts BIGINT NOT NULL DEFAULT 1,
    privacy_search BIGINT NOT NULL DEFAULT 1
);

CREATE TABLE devices (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id BIGINT NOT NULL,
    device_id TEXT NOT NULL,
    name TEXT NOT NULL DEFAULT '',
    created_at BIGINT NOT NULL,
    last_seen BIGINT NOT NULL,
    UNIQUE (user_id, device_id)
);
CREATE INDEX devices_user_idx ON devices (user_id);

CREATE TABLE sessions (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    refresh_hash TEXT NOT NULL UNIQUE,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    revoked_at BIGINT
);
CREATE INDEX sessions_user_idx ON sessions (user_id);

CREATE TABLE chats (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    kind TEXT NOT NULL,
    title TEXT NOT NULL DEFAULT '',
    avatar_id BIGINT,
    owner_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    deleted_at BIGINT
);
CREATE INDEX chats_owner_idx ON chats (owner_id);
CREATE INDEX chats_updated_idx ON chats (updated_at, id);

CREATE TABLE chat_members (
    chat_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    role TEXT NOT NULL,
    joined_at BIGINT NOT NULL,
    PRIMARY KEY (chat_id, user_id)
);
CREATE INDEX chat_members_user_idx ON chat_members (user_id);

CREATE TABLE messages (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    chat_id BIGINT NOT NULL,
    sender_id BIGINT NOT NULL,
    client_id TEXT,
    ciphertext TEXT NOT NULL DEFAULT '',
    content_type TEXT NOT NULL DEFAULT 'text',
    sender_key_id TEXT,
    reply_to BIGINT,
    created_at BIGINT NOT NULL,
    edited_at BIGINT,
    deleted_at BIGINT,
    pinned_at BIGINT,
    pinned_by BIGINT
);
CREATE INDEX messages_chat_idx ON messages (chat_id, id);
CREATE UNIQUE INDEX messages_client_idx ON messages (chat_id, client_id);
CREATE INDEX messages_pinned_idx ON messages (chat_id, pinned_at);

CREATE TABLE message_attachments (
    message_id BIGINT NOT NULL,
    file_id BIGINT NOT NULL,
    position BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (message_id, file_id)
);
CREATE INDEX message_attachments_file_idx ON message_attachments (file_id);

CREATE TABLE reactions (
    message_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    emoji TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (message_id, user_id, emoji)
);
CREATE INDEX reactions_message_idx ON reactions (message_id);

CREATE TABLE files (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    owner_id BIGINT NOT NULL,
    kind TEXT NOT NULL,
    storage_name TEXT NOT NULL,
    original_name TEXT NOT NULL DEFAULT '',
    content_type TEXT NOT NULL DEFAULT 'application/octet-stream',
    size BIGINT NOT NULL,
    chat_id BIGINT,
    created_at BIGINT NOT NULL
);
CREATE INDEX files_owner_idx ON files (owner_id, kind);
CREATE INDEX files_chat_idx ON files (chat_id);

CREATE TABLE blocks (
    blocker_id BIGINT NOT NULL,
    blocked_id BIGINT NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (blocker_id, blocked_id)
);
CREATE INDEX blocks_blocked_idx ON blocks (blocked_id);

CREATE TABLE device_keys (
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    identity_key TEXT NOT NULL,
    registration_id BIGINT NOT NULL,
    signed_prekey_id BIGINT NOT NULL,
    signed_prekey TEXT NOT NULL,
    signed_prekey_sig TEXT NOT NULL,
    updated_at BIGINT NOT NULL,
    PRIMARY KEY (user_id, device_pk)
);

CREATE TABLE one_time_prekeys (
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    key_id BIGINT NOT NULL,
    public_key TEXT NOT NULL,
    PRIMARY KEY (user_id, device_pk, key_id)
);

CREATE TABLE sender_key_distributions (
    chat_id BIGINT NOT NULL,
    sender_user_id BIGINT NOT NULL,
    sender_device_pk BIGINT NOT NULL,
    recipient_user_id BIGINT NOT NULL,
    recipient_device_pk BIGINT NOT NULL,
    blob TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    PRIMARY KEY (chat_id, sender_user_id, sender_device_pk, recipient_user_id, recipient_device_pk)
);
CREATE INDEX sender_keys_recipient_idx
    ON sender_key_distributions (recipient_user_id, recipient_device_pk);

CREATE TABLE message_acks (
    message_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    acked_at BIGINT NOT NULL,
    PRIMARY KEY (message_id, user_id, device_pk)
);
CREATE INDEX message_acks_user_idx ON message_acks (user_id, device_pk);
