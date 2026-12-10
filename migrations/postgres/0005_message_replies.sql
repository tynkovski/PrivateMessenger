-- A message may reply to several other messages. Each target is stored as a row
-- so it can be indexed and validated individually, mirroring message_attachments.
CREATE TABLE message_replies (
    message_id BIGINT NOT NULL,
    reply_to_message_id BIGINT NOT NULL,
    position BIGINT NOT NULL DEFAULT 0,
    PRIMARY KEY (message_id, reply_to_message_id)
);
CREATE INDEX message_replies_target_idx ON message_replies (reply_to_message_id);

-- Backfill the single reply stored by earlier versions.
INSERT INTO message_replies (message_id, reply_to_message_id, position)
SELECT id, reply_to, 0 FROM messages WHERE reply_to IS NOT NULL;
