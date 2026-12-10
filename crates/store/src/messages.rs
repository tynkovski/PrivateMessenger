//! Messages, attachments, reactions, acks and the pending queue.

use crate::models::{
    MessageAttachmentRow, MessageReplyRow, MessageRow, ReactionRow, ReceiptCounts,
};
use crate::{Store, StoreError, placeholders};
use std::collections::HashMap;

/// Result of an idempotent message insert.
#[derive(Debug, Clone)]
pub struct InsertOutcome {
    pub id: i64,
    pub created: bool,
    /// Envelopes newly added by this call. A retried/chunked request only adds
    /// the devices that were not already addressed, so callers broadcast just
    /// these and avoid duplicate pushes.
    pub new_envelopes: Vec<(i64, i64)>,
}

/// One ciphertext addressed to a single recipient device.
#[derive(Debug, Clone)]
pub struct MessageEnvelopeRecord {
    pub recipient_user_id: i64,
    pub recipient_device_pk: i64,
    pub ciphertext: String,
}

/// A message prepared for atomic batch insertion.
#[derive(Debug, Clone)]
pub struct NewMessageRecord {
    /// Device that authored the message; recipients address its Signal session
    /// by this `devices.id`.
    pub sender_device_pk: i64,
    pub client_id: Option<String>,
    pub content_type: String,
    pub sender_key_id: Option<String>,
    /// Messages this message replies to, in reply order. Stored in
    /// `message_replies`; the legacy `messages.reply_to` column keeps the first
    /// target for older readers.
    pub reply_to_ids: Vec<i64>,
    /// `Some(post_id)` for a comment on a channel post, `None` for a top-level
    /// message/post.
    pub comment_on: Option<i64>,
    pub attachment_ids: Vec<i64>,
    /// Per-device ciphertexts. A message must address at least one device.
    pub envelopes: Vec<MessageEnvelopeRecord>,
}

impl Store {
    /// Inserts a batch of messages (plus their attachments and chat touch) in a
    /// single transaction. On any error the whole batch is rolled back, so a
    /// failure mid-way never leaves partially written messages behind.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_messages_batch(
        &self,
        chat_id: i64,
        sender_id: i64,
        created_at: i64,
        messages: &[NewMessageRecord],
    ) -> Result<Vec<InsertOutcome>, StoreError> {
        let insert_sql = self.sql(
            "INSERT INTO messages (chat_id, sender_id, sender_device_pk, client_id, content_type, \
             sender_key_id, reply_to, comment_on, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(chat_id, client_id) DO NOTHING RETURNING id",
        );
        let select_sql = self
            .sql("SELECT id, sender_id FROM messages WHERE chat_id = ? AND client_id = ? LIMIT 1");
        let bind_sql = self.sql(
            "UPDATE files SET chat_id = ?, kind = 'attachment' \
             WHERE id = ? AND owner_id = ? AND (chat_id IS NULL OR chat_id = ?)",
        );
        let attach_sql = self.sql(
            "INSERT INTO message_attachments (message_id, file_id, position) VALUES (?, ?, ?) \
             ON CONFLICT(message_id, file_id) DO NOTHING",
        );
        let reply_sql = self.sql(
            "INSERT INTO message_replies (message_id, reply_to_message_id, position) \
             VALUES (?, ?, ?) ON CONFLICT(message_id, reply_to_message_id) DO NOTHING",
        );
        // Only newly-added devices are reported back, so chunked retries do not
        // re-broadcast to devices that already have the envelope.
        let env_insert_sql = self.sql(
            "INSERT INTO message_envelopes (message_id, recipient_user_id, recipient_device_pk, \
             ciphertext) VALUES (?, ?, ?, ?) \
             ON CONFLICT(message_id, recipient_device_pk) DO NOTHING \
             RETURNING recipient_device_pk",
        );
        let touch_sql = self.sql("UPDATE chats SET updated_at = ? WHERE id = ?");

        let mut tx = self.pool.begin().await?;
        let mut outcomes = Vec::with_capacity(messages.len());
        let mut touched = false;
        for message in messages {
            // Each recipient device gets its own ciphertext envelope below.
            let inserted = sqlx::query_scalar::<sqlx::Any, i64>(&insert_sql)
                .bind(chat_id)
                .bind(sender_id)
                .bind(message.sender_device_pk)
                .bind(message.client_id.clone())
                .bind(message.content_type.clone())
                .bind(message.sender_key_id.clone())
                .bind(message.reply_to_ids.first().copied())
                .bind(message.comment_on)
                .bind(created_at)
                .fetch_optional(&mut *tx)
                .await?;
            let (message_id, created) = match inserted {
                Some(id) => (id, true),
                None => {
                    let client_id = message.client_id.as_ref().ok_or_else(|| {
                        StoreError::Invalid("message insert returned no id".into())
                    })?;
                    let existing = sqlx::query_as::<sqlx::Any, (i64, i64)>(&select_sql)
                        .bind(chat_id)
                        .bind(client_id.clone())
                        .fetch_optional(&mut *tx)
                        .await?;
                    let (id, existing_sender) = existing.ok_or_else(|| {
                        StoreError::Invalid("message conflict without an existing row".into())
                    })?;
                    // A repeated POST appends envelopes to the same logical
                    // message, but only for the original sender: reusing another
                    // user's client_id must not let you attach to their message.
                    if existing_sender != sender_id {
                        return Err(StoreError::Conflict(
                            "client_id is already used by another sender in this chat".into(),
                        ));
                    }
                    (id, false)
                }
            };
            for (position, file_id) in message.attachment_ids.iter().enumerate() {
                let result = sqlx::query(&bind_sql)
                    .bind(chat_id)
                    .bind(*file_id)
                    .bind(sender_id)
                    .bind(chat_id)
                    .execute(&mut *tx)
                    .await?;
                if result.rows_affected() == 0 {
                    return Err(StoreError::Invalid(
                        "attachment could not be attached to this chat".into(),
                    ));
                }
                sqlx::query(&attach_sql)
                    .bind(message_id)
                    .bind(*file_id)
                    .bind(position as i64)
                    .execute(&mut *tx)
                    .await?;
            }
            // Reply targets are inserted for both new and existing messages, so a
            // chunked retry is idempotent just like envelope delivery.
            for (position, reply_id) in message.reply_to_ids.iter().enumerate() {
                sqlx::query(&reply_sql)
                    .bind(message_id)
                    .bind(*reply_id)
                    .bind(position as i64)
                    .execute(&mut *tx)
                    .await?;
            }
            // Insert envelopes for both new and existing messages, so a client
            // can deliver a large group in chunks (same client_id). Only the
            // devices that did not already have the envelope are reported.
            let mut new_envelopes = Vec::with_capacity(message.envelopes.len());
            for envelope in &message.envelopes {
                let inserted_pk = sqlx::query_scalar::<sqlx::Any, i64>(&env_insert_sql)
                    .bind(message_id)
                    .bind(envelope.recipient_user_id)
                    .bind(envelope.recipient_device_pk)
                    .bind(envelope.ciphertext.clone())
                    .fetch_optional(&mut *tx)
                    .await?;
                if inserted_pk.is_some() {
                    new_envelopes.push((envelope.recipient_user_id, envelope.recipient_device_pk));
                }
            }
            if created {
                touched = true;
            }
            outcomes.push(InsertOutcome {
                id: message_id,
                created,
                new_envelopes,
            });
        }
        if touched {
            sqlx::query(&touch_sql)
                .bind(messenger_domain::now_ms())
                .bind(chat_id)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(outcomes)
    }

    pub async fn message_by_id(&self, id: i64) -> Result<Option<MessageRow>, StoreError> {
        let sql = self.sql("SELECT * FROM messages WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, MessageRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn add_attachment(
        &self,
        message_id: i64,
        file_id: i64,
        position: i64,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO message_attachments (message_id, file_id, position) VALUES (?, ?, ?) \
             ON CONFLICT(message_id, file_id) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(message_id)
            .bind(file_id)
            .bind(position)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn messages_page(
        &self,
        chat_id: i64,
        limit: i64,
        before: Option<i64>,
        after: Option<i64>,
        since: Option<i64>,
        device_pk: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        // A message is visible to a device only if it was addressed to it.
        let mut query = String::from(
            "SELECT m.* FROM messages m WHERE m.chat_id = ? AND m.comment_on IS NULL \
             AND EXISTS (SELECT 1 FROM message_envelopes e \
                 WHERE e.message_id = m.id AND e.recipient_device_pk = ?)",
        );
        let mut binds: Vec<i64> = vec![chat_id, device_pk];
        if let Some(since) = since {
            query.push_str(" AND m.created_at >= ?");
            binds.push(since);
        }
        let descending = after.is_none();
        if let Some(cursor) = after {
            query.push_str(" AND m.id > ?");
            binds.push(cursor);
        } else if let Some(cursor) = before {
            query.push_str(" AND m.id < ?");
            binds.push(cursor);
        }
        if descending {
            query.push_str(" ORDER BY m.id DESC LIMIT ?");
        } else {
            query.push_str(" ORDER BY m.id ASC LIMIT ?");
        }
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, MessageRow>(&sql);
        for value in binds {
            statement = statement.bind(value);
        }
        let mut rows = statement.bind(limit).fetch_all(&self.pool).await?;
        if descending {
            // DESC results are returned to callers in ascending order.
            rows.reverse();
        }
        Ok(rows)
    }

    pub async fn last_messages_for_chats(
        &self,
        chat_ids: &[i64],
        viewer_id: i64,
        device_pk: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        if chat_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(chat_ids.len());
        let query = format!(
            "SELECT m.* FROM messages m JOIN \
             (SELECT m2.chat_id, MAX(m2.id) AS mid FROM messages m2 \
              JOIN chat_members cm ON cm.chat_id = m2.chat_id AND cm.user_id = ? \
              WHERE m2.chat_id IN ({list}) AND m2.deleted_at IS NULL \
              AND m2.comment_on IS NULL \
              AND m2.created_at >= cm.joined_at \
              AND EXISTS (SELECT 1 FROM message_envelopes e \
                  WHERE e.message_id = m2.id AND e.recipient_device_pk = ?) \
              GROUP BY m2.chat_id) t ON t.mid = m.id"
        );
        let sql = self.sql(&query);
        let mut query = sqlx::query_as::<sqlx::Any, MessageRow>(&sql).bind(viewer_id);
        for id in chat_ids {
            query = query.bind(*id);
        }
        Ok(query.bind(device_pk).fetch_all(&self.pool).await?)
    }

    pub async fn attachments_for_messages(
        &self,
        message_ids: &[i64],
    ) -> Result<Vec<MessageAttachmentRow>, StoreError> {
        if message_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT ma.message_id, f.id AS file_id, f.owner_id, f.kind, f.storage_name, \
             f.original_name, f.content_type, f.size, f.chat_id, f.created_at \
             FROM message_attachments ma JOIN files f ON f.id = ma.file_id \
             WHERE ma.message_id IN ({list}) ORDER BY ma.message_id, ma.position"
        );
        let sql = self.sql(&query);
        let mut query = sqlx::query_as::<sqlx::Any, MessageAttachmentRow>(&sql);
        for id in message_ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_all(&self.pool).await?)
    }

    /// Reply targets for a batch of messages, ordered by their position.
    pub async fn replies_for_messages(
        &self,
        message_ids: &[i64],
    ) -> Result<Vec<MessageReplyRow>, StoreError> {
        if message_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT message_id, reply_to_message_id, position FROM message_replies \
             WHERE message_id IN ({list}) ORDER BY message_id, position"
        );
        let sql = self.sql(&query);
        let mut query = sqlx::query_as::<sqlx::Any, MessageReplyRow>(&sql);
        for id in message_ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_all(&self.pool).await?)
    }

    pub async fn reactions_for_messages(
        &self,
        message_ids: &[i64],
    ) -> Result<Vec<ReactionRow>, StoreError> {
        if message_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT message_id, user_id, emoji, created_at FROM reactions \
             WHERE message_id IN ({list}) ORDER BY created_at ASC"
        );
        let sql = self.sql(&query);
        let mut query = sqlx::query_as::<sqlx::Any, ReactionRow>(&sql);
        for id in message_ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_all(&self.pool).await?)
    }

    pub async fn reactions_for_message(
        &self,
        message_id: i64,
    ) -> Result<Vec<ReactionRow>, StoreError> {
        let sql = self.sql(
            "SELECT message_id, user_id, emoji, created_at FROM reactions \
             WHERE message_id = ? ORDER BY created_at ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, ReactionRow>(&sql)
            .bind(message_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Replaces the message body and its whole per-device envelope set.
    pub async fn update_message(
        &self,
        id: i64,
        sender_id: i64,
        content_type: &str,
        sender_key_id: Option<&str>,
        envelopes: &[MessageEnvelopeRecord],
    ) -> Result<bool, StoreError> {
        let update = self.sql(
            "UPDATE messages SET content_type = ?, sender_key_id = ?, \
             edited_at = ? WHERE id = ? AND sender_id = ? AND deleted_at IS NULL",
        );
        let delete_env = self.sql("DELETE FROM message_envelopes WHERE message_id = ?");
        let insert_env = self.sql(
            "INSERT INTO message_envelopes (message_id, recipient_user_id, recipient_device_pk, \
             ciphertext) VALUES (?, ?, ?, ?) \
             ON CONFLICT(message_id, recipient_device_pk) DO UPDATE SET \
             recipient_user_id = excluded.recipient_user_id, ciphertext = excluded.ciphertext",
        );

        let mut tx = self.pool.begin().await?;
        let result = sqlx::query(&update)
            .bind(content_type.to_string())
            .bind(sender_key_id.map(|value| value.to_string()))
            .bind(messenger_domain::now_ms())
            .bind(id)
            .bind(sender_id)
            .execute(&mut *tx)
            .await?;
        if result.rows_affected() == 0 {
            tx.rollback().await?;
            return Ok(false);
        }
        sqlx::query(&delete_env).bind(id).execute(&mut *tx).await?;
        for envelope in envelopes {
            sqlx::query(&insert_env)
                .bind(id)
                .bind(envelope.recipient_user_id)
                .bind(envelope.recipient_device_pk)
                .bind(envelope.ciphertext.clone())
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(true)
    }

    pub async fn soft_delete_message(&self, id: i64) -> Result<(), StoreError> {
        // Keep the envelope rows (so addressed devices still see the tombstone)
        // but erase their ciphertext.
        let update = self.sql("UPDATE messages SET deleted_at = ? WHERE id = ?");
        let clear = self.sql("UPDATE message_envelopes SET ciphertext = '' WHERE message_id = ?");
        let mut tx = self.pool.begin().await?;
        sqlx::query(&update)
            .bind(messenger_domain::now_ms())
            .bind(id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(&clear).bind(id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Removes envelope copies of messages that were soft-deleted before the
    /// cutoff, so tombstones do not accumulate forever. Returns the row count.
    pub async fn purge_envelopes_for_deleted_messages(
        &self,
        cutoff_ms: i64,
    ) -> Result<u64, StoreError> {
        let sql = self.sql(
            "DELETE FROM message_envelopes WHERE message_id IN ( \
             SELECT id FROM messages WHERE deleted_at IS NOT NULL AND deleted_at < ?)",
        );
        let result = sqlx::query(&sql)
            .bind(cutoff_ms)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected())
    }

    pub async fn set_pinned(&self, id: i64, pinned_by: Option<i64>) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE messages SET pinned_at = ?, pinned_by = ? WHERE id = ?");
        match pinned_by {
            Some(user_id) => {
                sqlx::query(&sql)
                    .bind(messenger_domain::now_ms())
                    .bind(user_id)
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
            }
            None => {
                sqlx::query(&sql)
                    .bind(None::<i64>)
                    .bind(None::<i64>)
                    .bind(id)
                    .execute(&self.pool)
                    .await?;
            }
        }
        Ok(())
    }

    pub async fn pinned_messages(
        &self,
        chat_id: i64,
        since: Option<i64>,
        limit: i64,
        device_pk: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        let mut query = String::from(
            "SELECT m.* FROM messages m WHERE m.chat_id = ? AND m.pinned_at IS NOT NULL \
             AND m.deleted_at IS NULL AND m.comment_on IS NULL \
             AND EXISTS (SELECT 1 FROM message_envelopes e \
                 WHERE e.message_id = m.id AND e.recipient_device_pk = ?)",
        );
        let mut binds = vec![chat_id, device_pk];
        if let Some(since) = since {
            query.push_str(" AND m.created_at >= ?");
            binds.push(since);
        }
        query.push_str(" ORDER BY m.pinned_at DESC LIMIT ?");
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, MessageRow>(&sql);
        for value in binds {
            statement = statement.bind(value);
        }
        Ok(statement.bind(limit).fetch_all(&self.pool).await?)
    }

    /// Paginated comments attached to a single top-level post.
    #[allow(clippy::too_many_arguments)]
    pub async fn comments_page(
        &self,
        chat_id: i64,
        post_id: i64,
        limit: i64,
        before: Option<i64>,
        after: Option<i64>,
        since: Option<i64>,
        device_pk: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        let mut query = String::from(
            "SELECT m.* FROM messages m WHERE m.chat_id = ? AND m.comment_on = ? \
             AND EXISTS (SELECT 1 FROM message_envelopes e \
                 WHERE e.message_id = m.id AND e.recipient_device_pk = ?)",
        );
        let mut binds: Vec<i64> = vec![chat_id, post_id, device_pk];
        if let Some(since) = since {
            query.push_str(" AND m.created_at >= ?");
            binds.push(since);
        }
        let descending = after.is_none();
        if let Some(cursor) = after {
            query.push_str(" AND m.id > ?");
            binds.push(cursor);
        } else if let Some(cursor) = before {
            query.push_str(" AND m.id < ?");
            binds.push(cursor);
        }
        if descending {
            query.push_str(" ORDER BY m.id DESC LIMIT ?");
        } else {
            query.push_str(" ORDER BY m.id ASC LIMIT ?");
        }
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, MessageRow>(&sql);
        for value in binds {
            statement = statement.bind(value);
        }
        let mut rows = statement.bind(limit).fetch_all(&self.pool).await?;
        if descending {
            rows.reverse();
        }
        Ok(rows)
    }

    /// Number of (non-deleted) comments per top-level post, keyed by post id.
    pub async fn comment_counts_for_posts(
        &self,
        post_ids: &[i64],
    ) -> Result<HashMap<i64, i64>, StoreError> {
        if post_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list = placeholders(post_ids.len());
        let query = format!(
            "SELECT comment_on, COUNT(*) FROM messages \
             WHERE comment_on IN ({list}) AND deleted_at IS NULL GROUP BY comment_on"
        );
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, (i64, i64)>(&sql);
        for id in post_ids {
            statement = statement.bind(*id);
        }
        let rows = statement.fetch_all(&self.pool).await?;
        Ok(rows.into_iter().collect())
    }

    pub async fn add_reaction(
        &self,
        message_id: i64,
        user_id: i64,
        emoji: &str,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO reactions (message_id, user_id, emoji, created_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(message_id, user_id, emoji) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(message_id)
            .bind(user_id)
            .bind(emoji.to_string())
            .bind(messenger_domain::now_ms())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn remove_reaction(
        &self,
        message_id: i64,
        user_id: i64,
        emoji: &str,
    ) -> Result<(), StoreError> {
        let sql =
            self.sql("DELETE FROM reactions WHERE message_id = ? AND user_id = ? AND emoji = ?");
        sqlx::query(&sql)
            .bind(message_id)
            .bind(user_id)
            .bind(emoji.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn ack_message(
        &self,
        message_id: i64,
        user_id: i64,
        device_pk: i64,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO message_acks (message_id, user_id, device_pk, acked_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT(message_id, user_id, device_pk) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(message_id)
            .bind(user_id)
            .bind(device_pk)
            .bind(messenger_domain::now_ms())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Records delivery and read receipts for one device in a single
    /// transaction. A read receipt always implies delivery. Repeated receipts
    /// are idempotent.
    pub async fn record_receipts(
        &self,
        delivered: &[i64],
        read: &[i64],
        user_id: i64,
        device_pk: i64,
        at: i64,
    ) -> Result<(), StoreError> {
        let ack_sql = self.sql(
            "INSERT INTO message_acks (message_id, user_id, device_pk, acked_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT(message_id, user_id, device_pk) DO NOTHING",
        );
        let read_sql = self.sql(
            "INSERT INTO message_reads (message_id, user_id, device_pk, read_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT(message_id, user_id, device_pk) DO NOTHING",
        );
        let mut tx = self.pool.begin().await?;
        for message_id in delivered {
            sqlx::query(&ack_sql)
                .bind(message_id)
                .bind(user_id)
                .bind(device_pk)
                .bind(at)
                .execute(&mut *tx)
                .await?;
        }
        for message_id in read {
            sqlx::query(&ack_sql)
                .bind(message_id)
                .bind(user_id)
                .bind(device_pk)
                .bind(at)
                .execute(&mut *tx)
                .await?;
            sqlx::query(&read_sql)
                .bind(message_id)
                .bind(user_id)
                .bind(device_pk)
                .bind(at)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Delivery/read counts per message, counting each recipient user once and
    /// excluding the sender's own envelopes. Read receipts disabled by a user's
    /// privacy settings are not counted, so toggling the flag off hides past
    /// reads from senders.
    pub async fn receipt_counts(
        &self,
        message_ids: &[i64],
    ) -> Result<HashMap<i64, ReceiptCounts>, StoreError> {
        if message_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT e.message_id, \
                 COUNT(DISTINCT e.recipient_user_id) AS recipient_count, \
                 COUNT(DISTINCT a.user_id) AS delivered_count, \
                 COUNT(DISTINCT CASE WHEN ru.id IS NOT NULL THEN r.user_id END) AS read_count \
             FROM message_envelopes e \
             JOIN messages m ON m.id = e.message_id \
             LEFT JOIN message_acks a ON a.message_id = e.message_id \
                  AND a.user_id = e.recipient_user_id \
             LEFT JOIN message_reads r ON r.message_id = e.message_id \
                  AND r.user_id = e.recipient_user_id \
             LEFT JOIN users ru ON ru.id = e.recipient_user_id \
                  AND ru.privacy_read_receipts = 1 \
             WHERE e.message_id IN ({list}) AND e.recipient_user_id <> m.sender_id \
             GROUP BY e.message_id"
        );
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, (i64, i64, i64, i64)>(&sql);
        for id in message_ids {
            statement = statement.bind(*id);
        }
        let rows = statement.fetch_all(&self.pool).await?;
        Ok(rows
            .into_iter()
            .map(|(message_id, recipients, delivered, read)| {
                (
                    message_id,
                    ReceiptCounts {
                        recipients,
                        delivered,
                        read,
                    },
                )
            })
            .collect())
    }

    pub async fn pending_messages(
        &self,
        user_id: i64,
        device_pk: i64,
        limit: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        // A message reaches a device only through its own envelope, so this is
        // an inner join: devices without an envelope never see it.
        let sql = self.sql(
            "SELECT m.* FROM messages m \
             JOIN chat_members cm ON cm.chat_id = m.chat_id AND cm.user_id = ? \
             JOIN message_envelopes e ON e.message_id = m.id AND e.recipient_device_pk = ? \
             LEFT JOIN message_acks a ON a.message_id = m.id AND a.user_id = ? \
                  AND a.device_pk = ? \
             WHERE a.message_id IS NULL AND m.deleted_at IS NULL \
             AND m.created_at >= cm.joined_at \
             ORDER BY m.id ASC LIMIT ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, MessageRow>(&sql)
            .bind(user_id)
            .bind(device_pk)
            .bind(user_id)
            .bind(device_pk)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }

    /// External id (`devices.device_id`) of the device that authored each
    /// message. Messages from before the column existed, or whose device has
    /// since been deleted, are simply absent from the map.
    pub async fn sender_device_ids(
        &self,
        message_ids: &[i64],
    ) -> Result<HashMap<i64, String>, StoreError> {
        if message_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT m.id, d.device_id FROM messages m \
             JOIN devices d ON d.id = m.sender_device_pk \
             WHERE m.id IN ({list})"
        );
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, (i64, String)>(&sql);
        for id in message_ids {
            statement = statement.bind(*id);
        }
        Ok(statement.fetch_all(&self.pool).await?.into_iter().collect())
    }

    /// Ciphertexts addressed to a specific device for the given messages.
    pub async fn envelope_ciphertexts(
        &self,
        device_pk: i64,
        message_ids: &[i64],
    ) -> Result<HashMap<i64, String>, StoreError> {
        if message_ids.is_empty() {
            return Ok(HashMap::new());
        }
        let list = placeholders(message_ids.len());
        let query = format!(
            "SELECT message_id, ciphertext FROM message_envelopes \
             WHERE recipient_device_pk = ? AND message_id IN ({list})"
        );
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, (i64, String)>(&sql).bind(device_pk);
        for id in message_ids {
            statement = statement.bind(*id);
        }
        let rows = statement.fetch_all(&self.pool).await?;
        Ok(rows.into_iter().collect())
    }
}
