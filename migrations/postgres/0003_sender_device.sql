-- Which sender device created a message. Recipients need this to address the
-- right Signal session when decrypting. Nullable for pre-migration rows and
-- messages whose device was later deleted.
ALTER TABLE messages ADD COLUMN sender_device_pk BIGINT;

CREATE INDEX messages_sender_device_idx ON messages (sender_device_pk);
