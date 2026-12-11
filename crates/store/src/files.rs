//! File metadata and chat binding.

use crate::models::FileRow;
use crate::{Store, StoreError};

fn now() -> i64 {
    messenger_domain::now_ms()
}

#[allow(clippy::too_many_arguments)]
impl Store {
    pub async fn insert_file(
        &self,
        owner_id: i64,
        kind: &str,
        storage_name: &str,
        original_name: &str,
        content_type: &str,
        size: i64,
        chat_id: Option<i64>,
    ) -> Result<i64, StoreError> {
        let sql = self.sql(
            "INSERT INTO files (owner_id, kind, storage_name, original_name, content_type, \
             size, chat_id, created_at) VALUES (?, ?, ?, ?, ?, ?, ?, ?) RETURNING id",
        );
        sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(owner_id)
            .bind(kind.to_string())
            .bind(storage_name.to_string())
            .bind(original_name.to_string())
            .bind(content_type.to_string())
            .bind(size)
            .bind(chat_id)
            .bind(now())
            .fetch_one(&self.pool)
            .await
            .map_err(crate::map_db_error)
    }

    pub async fn file_by_id(&self, id: i64) -> Result<Option<FileRow>, StoreError> {
        let sql = self.sql("SELECT * FROM files WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, FileRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn count_avatars(&self, owner_id: i64) -> Result<i64, StoreError> {
        let sql = self.sql("SELECT COUNT(*) FROM files WHERE owner_id = ? AND kind = 'avatar'");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(owner_id)
            .fetch_one(&self.pool)
            .await?)
    }

    pub async fn list_avatars(&self, owner_id: i64) -> Result<Vec<FileRow>, StoreError> {
        let sql =
            self.sql("SELECT * FROM files WHERE owner_id = ? AND kind = 'avatar' ORDER BY id DESC");
        Ok(sqlx::query_as::<sqlx::Any, FileRow>(&sql)
            .bind(owner_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn delete_file(&self, id: i64, owner_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM files WHERE id = ? AND owner_id = ?");
        sqlx::query(&sql)
            .bind(id)
            .bind(owner_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Deletes a file row without an ownership check (used by the GC command).
    pub async fn delete_file_unchecked(&self, id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM files WHERE id = ?");
        sqlx::query(&sql).bind(id).execute(&self.pool).await?;
        Ok(())
    }

    /// Total bytes stored by a user, used to enforce a storage quota.
    pub async fn total_storage_bytes(&self, owner_id: i64) -> Result<i64, StoreError> {
        let sql = self.sql("SELECT COALESCE(SUM(size), 0) FROM files WHERE owner_id = ?");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(owner_id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Clears user/chat avatars that point at a file about to be deleted.
    pub async fn clear_avatar_references(&self, file_id: i64) -> Result<(), StoreError> {
        let mut tx = self.pool.begin().await?;
        let users = self.sql("UPDATE users SET avatar_id = NULL WHERE avatar_id = ?");
        sqlx::query(&users).bind(file_id).execute(&mut *tx).await?;
        let chats = self.sql("UPDATE chats SET avatar_id = NULL WHERE avatar_id = ?");
        sqlx::query(&chats).bind(file_id).execute(&mut *tx).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Files that no longer have a referrer: attachments that are not bound to
    /// any message, replaced chat photos, and the galleries of soft-deleted
    /// accounts. Personal gallery entries of a live account are **not** orphans
    /// — they are owned by the gallery and removed only through its API.
    /// The caller is responsible for removing both the rows and the bytes on
    /// disk.
    pub async fn orphan_files(&self) -> Result<Vec<FileRow>, StoreError> {
        let sql = self.sql(
            "SELECT * FROM files f WHERE \
             (f.kind = 'attachment' AND NOT EXISTS \
                 (SELECT 1 FROM message_attachments ma WHERE ma.file_id = f.id)) \
             OR (f.kind = 'avatar' \
                 AND NOT EXISTS \
                     (SELECT 1 FROM users u WHERE u.id = f.owner_id AND u.deleted_at IS NULL) \
                 AND NOT EXISTS (SELECT 1 FROM users u WHERE u.avatar_id = f.id) \
                 AND NOT EXISTS (SELECT 1 FROM chats c WHERE c.avatar_id = f.id)) \
             OR (f.kind = 'chat_avatar' \
                 AND NOT EXISTS (SELECT 1 FROM chats c WHERE c.avatar_id = f.id))",
        );
        Ok(sqlx::query_as::<sqlx::Any, FileRow>(&sql)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Binds a freshly uploaded attachment to the chat it is first sent to.
    /// Returns `false` if the file belongs to someone else or already belongs
    /// to a different chat (re-using an attachment across chats is rejected).
    pub async fn bind_file_to_chat(
        &self,
        file_id: i64,
        owner_id: i64,
        chat_id: i64,
    ) -> Result<bool, StoreError> {
        let sql = self.sql(
            "UPDATE files SET chat_id = ?, kind = 'attachment' \
             WHERE id = ? AND owner_id = ? AND (chat_id IS NULL OR chat_id = ?)",
        );
        let result = sqlx::query(&sql)
            .bind(chat_id)
            .bind(file_id)
            .bind(owner_id)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(result.rows_affected() > 0)
    }
}
