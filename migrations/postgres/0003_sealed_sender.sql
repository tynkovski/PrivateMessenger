-- Sealed sender: unidentified access digests and the opaque per-device queue.
--
-- `unidentified_access_keys` stores only SHA-256 of a client-derived access key,
-- never the key itself. `sealed_messages` intentionally has neither `sender_id`
-- nor `chat_id`: the relay must not learn who sent a sealed message or which
-- conversation it belongs to. Chat association lives inside `ciphertext`.

CREATE TABLE unidentified_access_keys (
    user_id BIGINT PRIMARY KEY,
    access_key_hash TEXT NOT NULL,
    updated_at BIGINT NOT NULL
);

CREATE TABLE sealed_messages (
    id BIGINT GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    recipient_user_id BIGINT NOT NULL,
    recipient_device_pk BIGINT NOT NULL,
    client_id TEXT NOT NULL,
    content_type TEXT NOT NULL DEFAULT 'sealed.signal.v1',
    ciphertext TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    delivered_at BIGINT
);
CREATE INDEX sealed_messages_device_idx ON sealed_messages (recipient_device_pk, id);
CREATE UNIQUE INDEX sealed_messages_client_idx ON sealed_messages (recipient_device_pk, client_id);
