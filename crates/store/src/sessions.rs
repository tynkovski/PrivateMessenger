//! Devices, sessions and refresh-token rotation.

use crate::models::{DeviceRow, MyDeviceRow, SessionAuthRow, SessionListRow};
use crate::{Store, StoreError, map_db_error};

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    pub async fn upsert_device(
        &self,
        user_id: i64,
        device_id: &str,
        name: &str,
    ) -> Result<i64, StoreError> {
        let sql = self.sql(
            "INSERT INTO devices (user_id, device_id, name, created_at, last_seen) \
             VALUES (?, ?, ?, ?, ?) \
             ON CONFLICT(user_id, device_id) DO UPDATE SET \
             name = excluded.name, last_seen = excluded.last_seen RETURNING id",
        );
        let timestamp = now();
        sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(user_id)
            .bind(device_id.to_string())
            .bind(name.to_string())
            .bind(timestamp)
            .bind(timestamp)
            .fetch_one(&self.pool)
            .await
            .map_err(map_db_error)
    }

    pub async fn device_by_pk(&self, device_pk: i64) -> Result<Option<DeviceRow>, StoreError> {
        let sql = self.sql("SELECT * FROM devices WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, DeviceRow>(&sql)
            .bind(device_pk)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn device_pk(
        &self,
        user_id: i64,
        device_id: &str,
    ) -> Result<Option<i64>, StoreError> {
        let sql = self.sql("SELECT id FROM devices WHERE user_id = ? AND device_id = ? LIMIT 1");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(user_id)
            .bind(device_id.to_string())
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Resolves `(user_id, device_id)` pairs for many users in a single query.
    /// Used to validate a batch of message envelopes without a query per envelope.
    pub async fn device_pks_for_users(
        &self,
        user_ids: &[i64],
    ) -> Result<Vec<(i64, String, i64)>, StoreError> {
        let mut unique: Vec<i64> = user_ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        if unique.is_empty() {
            return Ok(Vec::new());
        }
        let list = crate::placeholders(unique.len());
        let query = format!("SELECT user_id, device_id, id FROM devices WHERE user_id IN ({list})");
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, (i64, String, i64)>(&sql);
        for id in unique {
            statement = statement.bind(id);
        }
        Ok(statement.fetch_all(&self.pool).await?)
    }

    /// All devices of a user, with a flag telling whether each has published
    /// E2EE keys. Unlike `device_keys_for_user`, this lists devices even before
    /// they have keys, so clients can show and manage the full device roster.
    pub async fn devices_for_user(&self, user_id: i64) -> Result<Vec<MyDeviceRow>, StoreError> {
        let sql = self.sql(
            "SELECT d.id AS device_pk, d.device_id, d.name, d.created_at, d.last_seen, \
             CASE WHEN k.device_pk IS NULL THEN 0 ELSE 1 END AS has_keys \
             FROM devices d \
             LEFT JOIN device_keys k ON k.device_pk = d.id AND k.user_id = d.user_id \
             WHERE d.user_id = ? ORDER BY d.created_at ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, MyDeviceRow>(&sql)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Hard-deletes one of a user's devices and every record tied to it:
    /// sessions, E2EE keys, prekeys, sender-key distributions, per-device acks,
    /// envelope copies and sealed messages. Returns `false` if the device does
    /// not belong to the user.
    pub async fn delete_device(&self, user_id: i64, device_pk: i64) -> Result<bool, StoreError> {
        let mut tx = self.pool.begin().await?;
        let owned = self.sql("SELECT 1 FROM devices WHERE id = ? AND user_id = ? LIMIT 1");
        let found = sqlx::query_scalar::<sqlx::Any, i64>(&owned)
            .bind(device_pk)
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?;
        if found.is_none() {
            tx.rollback().await?;
            return Ok(false);
        }
        for statement in [
            "DELETE FROM message_acks WHERE device_pk = ?",
            "DELETE FROM message_reads WHERE device_pk = ?",
            "DELETE FROM one_time_prekeys WHERE device_pk = ?",
            "DELETE FROM device_keys WHERE device_pk = ?",
            "DELETE FROM message_envelopes WHERE recipient_device_pk = ?",
            "DELETE FROM sealed_messages WHERE recipient_device_pk = ?",
            "DELETE FROM push_tokens WHERE device_pk = ?",
        ] {
            sqlx::query(&self.sql(statement))
                .bind(device_pk)
                .execute(&mut *tx)
                .await?;
        }
        let sender_keys = self.sql(
            "DELETE FROM sender_key_distributions \
             WHERE sender_device_pk = ? OR recipient_device_pk = ?",
        );
        sqlx::query(&sender_keys)
            .bind(device_pk)
            .bind(device_pk)
            .execute(&mut *tx)
            .await?;
        let sessions = self.sql("DELETE FROM sessions WHERE device_pk = ? AND user_id = ?");
        sqlx::query(&sessions)
            .bind(device_pk)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        let devices = self.sql("DELETE FROM devices WHERE id = ? AND user_id = ?");
        sqlx::query(&devices)
            .bind(device_pk)
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(true)
    }

    pub async fn touch_device(&self, device_pk: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE devices SET last_seen = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(now())
            .bind(device_pk)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn create_session(
        &self,
        user_id: i64,
        device_pk: i64,
        refresh_hash: &str,
        expires_at: i64,
    ) -> Result<i64, StoreError> {
        let sql = self.sql(
            "INSERT INTO sessions (user_id, device_pk, refresh_hash, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?) RETURNING id",
        );
        sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(user_id)
            .bind(device_pk)
            .bind(refresh_hash.to_string())
            .bind(now())
            .bind(expires_at)
            .fetch_one(&self.pool)
            .await
            .map_err(map_db_error)
    }

    const SESSION_SELECT: &'static str = "SELECT s.id, s.user_id, s.device_pk, s.refresh_hash, s.created_at, s.expires_at, \
         s.revoked_at, d.device_id AS device_external_id, d.name AS device_name, \
         d.last_seen AS device_last_seen \
         FROM sessions s JOIN devices d ON d.id = s.device_pk";

    pub async fn session_by_id(&self, id: i64) -> Result<Option<SessionAuthRow>, StoreError> {
        let query = format!("{} WHERE s.id = ? LIMIT 1", Self::SESSION_SELECT);
        let sql = self.sql(&query);
        Ok(sqlx::query_as::<sqlx::Any, SessionAuthRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn session_by_refresh_hash(
        &self,
        refresh_hash: &str,
    ) -> Result<Option<SessionAuthRow>, StoreError> {
        let query = format!("{} WHERE s.refresh_hash = ? LIMIT 1", Self::SESSION_SELECT);
        let sql = self.sql(&query);
        Ok(sqlx::query_as::<sqlx::Any, SessionAuthRow>(&sql)
            .bind(refresh_hash.to_string())
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Looks a session up by the token it *previously* rotated away from.
    /// A hit means the token is being replayed.
    pub async fn session_by_prev_refresh_hash(
        &self,
        refresh_hash: &str,
    ) -> Result<Option<SessionAuthRow>, StoreError> {
        let query = format!(
            "{} WHERE s.prev_refresh_hash = ? LIMIT 1",
            Self::SESSION_SELECT
        );
        let sql = self.sql(&query);
        Ok(sqlx::query_as::<sqlx::Any, SessionAuthRow>(&sql)
            .bind(refresh_hash.to_string())
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Rotates the refresh token with a compare-and-swap: the update only
    /// applies when `expected_hash` is still the stored token. The old hash is
    /// remembered (column RHS reads the pre-update value) so a later replay can
    /// be detected. Returns `false` when another request already rotated, which
    /// callers must treat as refresh-token reuse.
    pub async fn rotate_session(
        &self,
        id: i64,
        expected_hash: &str,
        refresh_hash: &str,
        expires_at: i64,
    ) -> Result<bool, StoreError> {
        let sql = self.sql(
            "UPDATE sessions SET prev_refresh_hash = refresh_hash, refresh_hash = ?, \
             expires_at = ?, rotated_at = ? WHERE id = ? AND refresh_hash = ? \
             AND revoked_at IS NULL",
        );
        let result = sqlx::query(&sql)
            .bind(refresh_hash.to_string())
            .bind(expires_at)
            .bind(now())
            .bind(id)
            .bind(expected_hash.to_string())
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn revoke_session(&self, user_id: i64, id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE sessions SET revoked_at = ? WHERE id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(now())
            .bind(id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn revoke_all_sessions(
        &self,
        user_id: i64,
        except: Option<i64>,
    ) -> Result<(), StoreError> {
        let timestamp = now();
        match except {
            Some(keep) => {
                let sql = self.sql(
                    "UPDATE sessions SET revoked_at = ? \
                     WHERE user_id = ? AND revoked_at IS NULL AND id <> ?",
                );
                sqlx::query(&sql)
                    .bind(timestamp)
                    .bind(user_id)
                    .bind(keep)
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                let sql = self.sql(
                    "UPDATE sessions SET revoked_at = ? \
                     WHERE user_id = ? AND revoked_at IS NULL",
                );
                sqlx::query(&sql)
                    .bind(timestamp)
                    .bind(user_id)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn list_sessions(&self, user_id: i64) -> Result<Vec<SessionListRow>, StoreError> {
        let sql = self.sql(
            "SELECT s.id, d.device_id AS device_id, d.name AS device_name, \
             s.created_at, s.expires_at, d.last_seen AS last_seen \
             FROM sessions s JOIN devices d ON d.id = s.device_pk \
             WHERE s.user_id = ? AND s.revoked_at IS NULL ORDER BY s.created_at DESC",
        );
        Ok(sqlx::query_as::<sqlx::Any, SessionListRow>(&sql)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }
}
