//! Messages, attachments, reactions, acks and the pending queue.

use crate::models::{MessageAttachmentRow, MessageRow, ReactionRow};
use crate::{Store, StoreError, placeholders};

/// Result of an idempotent message insert.
#[derive(Debug, Clone, Copy)]
pub struct InsertOutcome {
    pub id: i64,
    pub created: bool,
}

/// A message prepared for atomic batch insertion.
#[derive(Debug, Clone)]
pub struct NewMessageRecord {
    pub client_id: Option<String>,
    pub ciphertext: String,
    pub content_type: String,
    pub sender_key_id: Option<String>,
    pub reply_to: Option<i64>,
    pub attachment_ids: Vec<i64>,
}

#[allow(clippy::too_many_arguments)]
impl Store {
    pub async fn insert_message(
        &self,
        chat_id: i64,
        sender_id: i64,
        client_id: Option<&str>,
        ciphertext: &str,
        content_type: &str,
        sender_key_id: Option<&str>,
        reply_to: Option<i64>,
        created_at: i64,
    ) -> Result<InsertOutcome, StoreError> {
        let sql = self.sql(
            "INSERT INTO messages (chat_id, sender_id, client_id, ciphertext, content_type, \
             sender_key_id, reply_to, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(chat_id, client_id) DO NOTHING RETURNING id",
        );
        let inserted = sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(chat_id)
            .bind(sender_id)
            .bind(client_id.map(|value| value.to_string()))
            .bind(ciphertext.to_string())
            .bind(content_type.to_string())
            .bind(sender_key_id.map(|value| value.to_string()))
            .bind(reply_to)
            .bind(created_at)
            .fetch_optional(&self.pool)
            .await?;

        if let Some(id) = inserted {
            return Ok(InsertOutcome { id, created: true });
        }

        // Conflict on (chat_id, client_id): return the existing row.
        match client_id {
            Some(client_id) => {
                let sql =
                    self.sql("SELECT id FROM messages WHERE chat_id = ? AND client_id = ? LIMIT 1");
                let existing = sqlx::query_scalar::<sqlx::Any, i64>(&sql)
                    .bind(chat_id)
                    .bind(client_id.to_string())
                    .fetch_optional(&self.pool)
                    .await?;
                existing
                    .map(|id| InsertOutcome { id, created: false })
                    .ok_or_else(|| {
                        StoreError::Invalid("message conflict without an existing row".into())
                    })
            }
            None => Err(StoreError::Invalid("message insert returned no id".into())),
        }
    }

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
            "INSERT INTO messages (chat_id, sender_id, client_id, ciphertext, content_type, \
             sender_key_id, reply_to, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) \
             ON CONFLICT(chat_id, client_id) DO NOTHING RETURNING id",
        );
        let select_sql =
            self.sql("SELECT id FROM messages WHERE chat_id = ? AND client_id = ? LIMIT 1");
        let bind_sql = self.sql(
            "UPDATE files SET chat_id = ?, kind = 'attachment' \
             WHERE id = ? AND owner_id = ? AND (chat_id IS NULL OR chat_id = ?)",
        );
        let attach_sql = self.sql(
            "INSERT INTO message_attachments (message_id, file_id, position) VALUES (?, ?, ?) \
             ON CONFLICT(message_id, file_id) DO NOTHING",
        );
        let touch_sql = self.sql("UPDATE chats SET updated_at = ? WHERE id = ?");

        let mut tx = self.pool.begin().await?;
        let mut outcomes = Vec::with_capacity(messages.len());
        let mut touched = false;
        for message in messages {
            let inserted = sqlx::query_scalar::<sqlx::Any, i64>(&insert_sql)
                .bind(chat_id)
                .bind(sender_id)
                .bind(message.client_id.clone())
                .bind(message.ciphertext.clone())
                .bind(message.content_type.clone())
                .bind(message.sender_key_id.clone())
                .bind(message.reply_to)
                .bind(created_at)
                .fetch_optional(&mut *tx)
                .await?;
            let outcome = match inserted {
                Some(id) => InsertOutcome { id, created: true },
                None => {
                    let client_id = message.client_id.as_ref().ok_or_else(|| {
                        StoreError::Invalid("message insert returned no id".into())
                    })?;
                    let existing = sqlx::query_scalar::<sqlx::Any, i64>(&select_sql)
                        .bind(chat_id)
                        .bind(client_id.clone())
                        .fetch_optional(&mut *tx)
                        .await?;
                    let id = existing.ok_or_else(|| {
                        StoreError::Invalid("message conflict without an existing row".into())
                    })?;
                    InsertOutcome { id, created: false }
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
                    .bind(outcome.id)
                    .bind(*file_id)
                    .bind(position as i64)
                    .execute(&mut *tx)
                    .await?;
            }
            if outcome.created {
                touched = true;
            }
            outcomes.push(outcome);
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
    ) -> Result<Vec<MessageRow>, StoreError> {
        let mut query = String::from("SELECT * FROM messages WHERE chat_id = ?");
        let mut binds: Vec<i64> = vec![chat_id];
        if let Some(since) = since {
            query.push_str(" AND created_at >= ?");
            binds.push(since);
        }
        let descending = after.is_none();
        if let Some(cursor) = after {
            query.push_str(" AND id > ?");
            binds.push(cursor);
        } else if let Some(cursor) = before {
            query.push_str(" AND id < ?");
            binds.push(cursor);
        }
        if descending {
            query.push_str(" ORDER BY id DESC LIMIT ?");
        } else {
            query.push_str(" ORDER BY id ASC LIMIT ?");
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
              AND m2.created_at >= cm.joined_at GROUP BY m2.chat_id) t ON t.mid = m.id"
        );
        let sql = self.sql(&query);
        let mut query = sqlx::query_as::<sqlx::Any, MessageRow>(&sql).bind(viewer_id);
        for id in chat_ids {
            query = query.bind(*id);
        }
        Ok(query.fetch_all(&self.pool).await?)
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

    pub async fn update_message(
        &self,
        id: i64,
        sender_id: i64,
        ciphertext: &str,
        content_type: &str,
        sender_key_id: Option<&str>,
    ) -> Result<bool, StoreError> {
        let sql = self.sql(
            "UPDATE messages SET ciphertext = ?, content_type = ?, sender_key_id = ?, \
             edited_at = ? WHERE id = ? AND sender_id = ? AND deleted_at IS NULL",
        );
        let result = sqlx::query(&sql)
            .bind(ciphertext.to_string())
            .bind(content_type.to_string())
            .bind(sender_key_id.map(|value| value.to_string()))
            .bind(messenger_domain::now_ms())
            .bind(id)
            .bind(sender_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }

    pub async fn soft_delete_message(&self, id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE messages SET deleted_at = ?, ciphertext = '' WHERE id = ?");
        sqlx::query(&sql)
            .bind(messenger_domain::now_ms())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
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
    ) -> Result<Vec<MessageRow>, StoreError> {
        let mut query = String::from(
            "SELECT * FROM messages WHERE chat_id = ? AND pinned_at IS NOT NULL \
             AND deleted_at IS NULL",
        );
        let mut binds = vec![chat_id];
        if let Some(since) = since {
            query.push_str(" AND created_at >= ?");
            binds.push(since);
        }
        query.push_str(" ORDER BY pinned_at DESC LIMIT ?");
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, MessageRow>(&sql);
        for value in binds {
            statement = statement.bind(value);
        }
        Ok(statement.bind(limit).fetch_all(&self.pool).await?)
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

    pub async fn pending_messages(
        &self,
        user_id: i64,
        device_pk: i64,
        limit: i64,
    ) -> Result<Vec<MessageRow>, StoreError> {
        let sql = self.sql(
            "SELECT m.* FROM messages m \
             JOIN chat_members cm ON cm.chat_id = m.chat_id AND cm.user_id = ? \
             LEFT JOIN message_acks a ON a.message_id = m.id AND a.user_id = ? \
                  AND a.device_pk = ? \
             WHERE a.message_id IS NULL AND m.deleted_at IS NULL AND m.sender_id <> ? \
             AND m.created_at >= cm.joined_at \
             ORDER BY m.id ASC LIMIT ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, MessageRow>(&sql)
            .bind(user_id)
            .bind(user_id)
            .bind(device_pk)
            .bind(user_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }
}
