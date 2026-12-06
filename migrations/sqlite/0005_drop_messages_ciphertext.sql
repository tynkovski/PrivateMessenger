-- Per-device envelopes in `message_envelopes` are now the only source of
-- message ciphertext. Drop the unused shared column to remove the last trace of
-- the old broadcast model.
--
-- NOTE: migrations are checksummed by sqlx, so 0001 is never edited in place;
-- the column is removed here instead.
ALTER TABLE messages DROP COLUMN ciphertext;
