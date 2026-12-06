//! Device keys, one-time prekeys and sender-key distributions.

use crate::models::{DeviceKeysRow, PreKeyRow, SenderKeyRow};
use crate::{Store, StoreError};

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn upsert_device_keys(
        &self,
        user_id: i64,
        device_pk: i64,
        identity_key: &str,
        registration_id: i64,
        signed_prekey_id: i64,
        signed_prekey: &str,
        signed_prekey_sig: &str,
        kyber_prekey_id: Option<i64>,
        kyber_prekey: Option<&str>,
        kyber_prekey_sig: Option<&str>,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO device_keys (user_id, device_pk, identity_key, registration_id, \
             signed_prekey_id, signed_prekey, signed_prekey_sig, \
             kyber_prekey_id, kyber_prekey, kyber_prekey_sig, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(user_id, device_pk) DO UPDATE SET \
             identity_key = excluded.identity_key, \
             registration_id = excluded.registration_id, \
             signed_prekey_id = excluded.signed_prekey_id, \
             signed_prekey = excluded.signed_prekey, \
             signed_prekey_sig = excluded.signed_prekey_sig, \
             kyber_prekey_id = COALESCE(excluded.kyber_prekey_id, device_keys.kyber_prekey_id), \
             kyber_prekey = COALESCE(excluded.kyber_prekey, device_keys.kyber_prekey), \
             kyber_prekey_sig = COALESCE(excluded.kyber_prekey_sig, device_keys.kyber_prekey_sig), \
             updated_at = excluded.updated_at",
        );
        sqlx::query(&sql)
            .bind(user_id)
            .bind(device_pk)
            .bind(identity_key.to_string())
            .bind(registration_id)
            .bind(signed_prekey_id)
            .bind(signed_prekey.to_string())
            .bind(signed_prekey_sig.to_string())
            .bind(kyber_prekey_id)
            .bind(kyber_prekey.map(str::to_string))
            .bind(kyber_prekey_sig.map(str::to_string))
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn add_one_time_prekeys(
        &self,
        user_id: i64,
        device_pk: i64,
        keys: &[(i64, String)],
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO one_time_prekeys (user_id, device_pk, key_id, public_key) \
             VALUES (?, ?, ?, ?) ON CONFLICT(user_id, device_pk, key_id) DO NOTHING",
        );
        let mut tx = self.pool.begin().await?;
        for (key_id, public_key) in keys {
            sqlx::query(&sql)
                .bind(user_id)
                .bind(device_pk)
                .bind(*key_id)
                .bind(public_key.clone())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn device_keys_for_user(
        &self,
        user_id: i64,
    ) -> Result<Vec<DeviceKeysRow>, StoreError> {
        let sql = self.sql(
            "SELECT k.user_id, k.device_pk, d.device_id, k.identity_key, k.registration_id, \
             k.signed_prekey_id, k.signed_prekey, k.signed_prekey_sig, \
             k.kyber_prekey_id, k.kyber_prekey, k.kyber_prekey_sig, k.updated_at \
             FROM device_keys k JOIN devices d ON d.id = k.device_pk \
             WHERE k.user_id = ? ORDER BY k.device_pk ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, DeviceKeysRow>(&sql)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn device_keys_one(
        &self,
        user_id: i64,
        device_pk: i64,
    ) -> Result<Option<DeviceKeysRow>, StoreError> {
        let sql = self.sql(
            "SELECT k.user_id, k.device_pk, d.device_id, k.identity_key, k.registration_id, \
             k.signed_prekey_id, k.signed_prekey, k.signed_prekey_sig, \
             k.kyber_prekey_id, k.kyber_prekey, k.kyber_prekey_sig, k.updated_at \
             FROM device_keys k JOIN devices d ON d.id = k.device_pk \
             WHERE k.user_id = ? AND k.device_pk = ? LIMIT 1",
        );
        Ok(sqlx::query_as::<sqlx::Any, DeviceKeysRow>(&sql)
            .bind(user_id)
            .bind(device_pk)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Pops one one-time prekey atomically. `DELETE ... RETURNING` removes the
    /// row in a single statement, so two concurrent bundle fetches can never be
    /// handed the same key (the loser gets `None`).
    pub async fn consume_one_time_prekey(
        &self,
        user_id: i64,
        device_pk: i64,
    ) -> Result<Option<PreKeyRow>, StoreError> {
        let sql = self.sql(
            "DELETE FROM one_time_prekeys \
             WHERE user_id = ? AND device_pk = ? AND key_id = ( \
                 SELECT key_id FROM one_time_prekeys \
                 WHERE user_id = ? AND device_pk = ? ORDER BY key_id ASC LIMIT 1 \
             ) RETURNING key_id, public_key",
        );
        Ok(sqlx::query_as::<sqlx::Any, PreKeyRow>(&sql)
            .bind(user_id)
            .bind(device_pk)
            .bind(user_id)
            .bind(device_pk)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Number of unused one-time prekeys this device still has.
    pub async fn one_time_prekey_count(
        &self,
        user_id: i64,
        device_pk: i64,
    ) -> Result<i64, StoreError> {
        let sql =
            self.sql("SELECT COUNT(*) FROM one_time_prekeys WHERE user_id = ? AND device_pk = ?");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(user_id)
            .bind(device_pk)
            .fetch_one(&self.pool)
            .await?)
    }

    pub async fn put_sender_keys(
        &self,
        chat_id: i64,
        sender_user_id: i64,
        sender_device_pk: i64,
        distributions: &[(i64, i64, String)],
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO sender_key_distributions (chat_id, sender_user_id, sender_device_pk, \
             recipient_user_id, recipient_device_pk, blob, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(chat_id, sender_user_id, sender_device_pk, recipient_user_id, \
             recipient_device_pk) DO UPDATE SET blob = excluded.blob, \
             created_at = excluded.created_at",
        );
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        for (recipient_user_id, recipient_device_pk, blob) in distributions {
            sqlx::query(&sql)
                .bind(chat_id)
                .bind(sender_user_id)
                .bind(sender_device_pk)
                .bind(*recipient_user_id)
                .bind(*recipient_device_pk)
                .bind(blob.clone())
                .bind(timestamp)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    pub async fn sender_keys_for_device(
        &self,
        chat_id: i64,
        recipient_user_id: i64,
        recipient_device_pk: i64,
    ) -> Result<Vec<SenderKeyRow>, StoreError> {
        let sql = self.sql(
            "SELECT sk.sender_user_id, d.device_id AS sender_device_id, sk.blob \
             FROM sender_key_distributions sk JOIN devices d ON d.id = sk.sender_device_pk \
             WHERE sk.chat_id = ? AND sk.recipient_user_id = ? AND sk.recipient_device_pk = ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, SenderKeyRow>(&sql)
            .bind(chat_id)
            .bind(recipient_user_id)
            .bind(recipient_device_pk)
            .fetch_all(&self.pool)
            .await?)
    }
}
