-- Per-recipient-device ciphertexts for multi-device support.
--
-- A single logical message can be encrypted separately for every target device
-- (1:1 Signal sessions are per device pair). Messages with rows here are
-- "device-targeted": only the addressed devices see the message. Messages with
-- no rows here keep the legacy behaviour: the single `messages.ciphertext` is
-- broadcast to every member device.

CREATE TABLE message_envelopes (
    message_id BIGINT NOT NULL,
    recipient_user_id BIGINT NOT NULL,
    recipient_device_pk BIGINT NOT NULL,
    ciphertext TEXT NOT NULL,
    PRIMARY KEY (message_id, recipient_device_pk)
);
CREATE INDEX message_envelopes_device_idx ON message_envelopes (recipient_device_pk, message_id);
