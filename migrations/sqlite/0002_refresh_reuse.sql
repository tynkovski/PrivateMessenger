-- Track the previously-issued refresh token so that replaying it can be
-- detected. A replayed (rotated-away) token revokes the whole session.
ALTER TABLE sessions ADD COLUMN prev_refresh_hash TEXT;
ALTER TABLE sessions ADD COLUMN rotated_at BIGINT;
CREATE INDEX sessions_prev_refresh_idx ON sessions (prev_refresh_hash);
