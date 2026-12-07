-- Per-device read receipts. Delivery acks already live in `message_acks`; a
-- read receipt is stored separately so a device can deliver without reading.
CREATE TABLE message_reads (
    message_id BIGINT NOT NULL,
    user_id BIGINT NOT NULL,
    device_pk BIGINT NOT NULL,
    read_at BIGINT NOT NULL,
    PRIMARY KEY (message_id, user_id, device_pk)
);
CREATE INDEX message_reads_user_idx ON message_reads (user_id, device_pk);
