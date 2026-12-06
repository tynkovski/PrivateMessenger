//! Sealed-sender storage: unidentified access digests and the opaque queue.
//!
//! Sealed messages are addressed to a single recipient *device* and carry no
//! sender or chat metadata. The queue is drained by the recipient with
//! [`Store::pending_sealed_messages`] and acknowledged with
//! [`Store::ack_sealed_message`].

use crate::models::SealedMessageRow;
use crate::{InsertOutcome, Store, StoreError};

/// An envelope prepared for insertion by an anonymous sender.
#[derive(Debug, Clone)]
pub struct SealedInsert {
    pub recipient_device_pk: i64,
    pub client_id: String,
    pub content_type: String,
    pub ciphertext: String,
}

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    /// Stores the digest of a user's unidentified access key. The raw key is
    /// never persisted.
    pub async fn set_unidentified_access_key(
        &self,
        user_id: i64,
        access_key_hash: &str,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO unidentified_access_keys (user_id, access_key_hash, updated_at) \
             VALUES (?, ?, ?) \
             ON CONFLICT(user_id) DO UPDATE SET \
             access_key_hash = excluded.access_key_hash, updated_at = excluded.updated_at",
        );
        sqlx::query(&sql)
            .bind(user_id)
            .bind(access_key_hash.to_string())
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes the digest, disabling inbound sealed messages for this user.
    pub async fn clear_unidentified_access_key(&self, user_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM unidentified_access_keys WHERE user_id = ?");
        sqlx::query(&sql).bind(user_id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn unidentified_access_key_hash(
        &self,
        user_id: i64,
    ) -> Result<Option<String>, StoreError> {
        let sql = self
            .sql("SELECT access_key_hash FROM unidentified_access_keys WHERE user_id = ? LIMIT 1");
        Ok(sqlx::query_scalar::<sqlx::Any, String>(&sql)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Inserts a batch of envelopes in one transaction. Idempotent on
    /// `(recipient_device_pk, client_id)`: a retried submission returns the
    /// existing rows with `created = false` instead of duplicating them.
    pub async fn insert_sealed_messages(
        &self,
        recipient_user_id: i64,
        created_at: i64,
        messages: &[SealedInsert],
    ) -> Result<Vec<InsertOutcome>, StoreError> {
        let insert_sql = self.sql(
            "INSERT INTO sealed_messages (recipient_user_id, recipient_device_pk, client_id, \
             content_type, ciphertext, created_at) VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(recipient_device_pk, client_id) DO NOTHING RETURNING id",
        );
        let select_sql = self.sql(
            "SELECT id FROM sealed_messages WHERE recipient_device_pk = ? AND client_id = ? LIMIT 1",
        );

        let mut tx = self.pool.begin().await?;
        let mut outcomes = Vec::with_capacity(messages.len());
        for message in messages {
            let inserted = sqlx::query_scalar::<sqlx::Any, i64>(&insert_sql)
                .bind(recipient_user_id)
                .bind(message.recipient_device_pk)
                .bind(message.client_id.clone())
                .bind(message.content_type.clone())
                .bind(message.ciphertext.clone())
                .bind(created_at)
                .fetch_optional(&mut *tx)
                .await?;
            let outcome = match inserted {
                Some(id) => InsertOutcome {
                    id,
                    created: true,
                    new_envelopes: Vec::new(),
                },
                None => {
                    let existing = sqlx::query_scalar::<sqlx::Any, i64>(&select_sql)
                        .bind(message.recipient_device_pk)
                        .bind(message.client_id.clone())
                        .fetch_optional(&mut *tx)
                        .await?;
                    let id = existing.ok_or_else(|| {
                        StoreError::Invalid(
                            "sealed message conflict without an existing row".into(),
                        )
                    })?;
                    InsertOutcome {
                        id,
                        created: false,
                        new_envelopes: Vec::new(),
                    }
                }
            };
            outcomes.push(outcome);
        }
        tx.commit().await?;
        Ok(outcomes)
    }

    /// Undelivered envelopes for one device, oldest first.
    pub async fn pending_sealed_messages(
        &self,
        recipient_device_pk: i64,
        limit: i64,
    ) -> Result<Vec<SealedMessageRow>, StoreError> {
        let sql = self.sql(
            "SELECT id, recipient_user_id, recipient_device_pk, client_id, content_type, \
             ciphertext, created_at, delivered_at \
             FROM sealed_messages \
             WHERE recipient_device_pk = ? AND delivered_at IS NULL \
             ORDER BY id ASC LIMIT ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, SealedMessageRow>(&sql)
            .bind(recipient_device_pk)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Number of envelopes still queued (undelivered) for a device.
    pub async fn count_pending_sealed_messages(
        &self,
        recipient_device_pk: i64,
    ) -> Result<i64, StoreError> {
        let sql = self.sql(
            "SELECT COUNT(*) FROM sealed_messages \
             WHERE recipient_device_pk = ? AND delivered_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(recipient_device_pk)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Marks an envelope delivered. Returns `true` when the message exists for
    /// this device (whether or not it had already been acknowledged), so a
    /// duplicate ack stays idempotent.
    pub async fn ack_sealed_message(
        &self,
        message_id: i64,
        recipient_device_pk: i64,
    ) -> Result<bool, StoreError> {
        let update = self.sql(
            "UPDATE sealed_messages SET delivered_at = ? \
             WHERE id = ? AND recipient_device_pk = ? AND delivered_at IS NULL",
        );
        let result = sqlx::query(&update)
            .bind(now())
            .bind(message_id)
            .bind(recipient_device_pk)
            .execute(&self.pool)
            .await?;
        if result.rows_affected() > 0 {
            return Ok(true);
        }
        let exists = self
            .sql("SELECT 1 FROM sealed_messages WHERE id = ? AND recipient_device_pk = ? LIMIT 1");
        let found = sqlx::query_scalar::<sqlx::Any, i64>(&exists)
            .bind(message_id)
            .bind(recipient_device_pk)
            .fetch_optional(&self.pool)
            .await?;
        Ok(found.is_some())
    }

    /// Deletes sealed messages that were delivered or created before the
    /// cutoff. Returns the number of rows removed.
    pub async fn purge_sealed_messages(&self, cutoff_ms: i64) -> Result<u64, StoreError> {
        let sql = self.sql(
            "DELETE FROM sealed_messages \
             WHERE (delivered_at IS NOT NULL AND delivered_at < ?) OR created_at < ?",
        );
        let result = sqlx::query(&sql)
            .bind(cutoff_ms)
            .bind(cutoff_ms)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }
}
