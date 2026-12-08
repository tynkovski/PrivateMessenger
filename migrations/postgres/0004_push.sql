-- Push notification tokens, one per (user, device). The token is the opaque
-- value issued by the push provider (FCM registration token); the server never
-- learns the message plaintext, so pushes carry only routing metadata.
CREATE TABLE push_tokens (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    provider TEXT NOT NULL,
    token TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    updated_at BIGINT NOT NULL,
    UNIQUE (user_id, device_pk),
    UNIQUE (provider, token)
);
CREATE INDEX push_tokens_user_idx ON push_tokens (user_id, device_pk);
