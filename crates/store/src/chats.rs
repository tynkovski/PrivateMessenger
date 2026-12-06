//! Chat and membership queries.

use crate::models::{ChatListRow, ChatRow, MemberOnlyRow, MemberRow};
use crate::{Store, StoreError, map_db_error, placeholders};
use messenger_domain::ChatRole;

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    #[allow(clippy::too_many_arguments)]
    pub async fn create_chat(
        &self,
        kind: &str,
        title: &str,
        owner_id: i64,
        member_ids: &[i64],
        username: Option<&str>,
        comments_enabled: bool,
    ) -> Result<i64, StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        let sql = self.sql(
            "INSERT INTO chats (kind, title, owner_id, username, comments_enabled, \
             created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        );
        let chat_id = sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(kind.to_string())
            .bind(title.to_string())
            .bind(owner_id)
            .bind(username.map(|value| value.to_string()))
            .bind(if comments_enabled { 1_i64 } else { 0_i64 })
            .bind(timestamp)
            .bind(timestamp)
            .fetch_one(&mut *tx)
            .await
            .map_err(map_db_error)?;

        let insert_member = self.sql(
            "INSERT INTO chat_members (chat_id, user_id, role, joined_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(chat_id, user_id) DO NOTHING",
        );
        sqlx::query(&insert_member)
            .bind(chat_id)
            .bind(owner_id)
            .bind("owner")
            .bind(timestamp)
            .execute(&mut *tx)
            .await?;
        for member_id in member_ids {
            if *member_id == owner_id {
                continue;
            }
            sqlx::query(&insert_member)
                .bind(chat_id)
                .bind(*member_id)
                .bind("member")
                .bind(timestamp)
                .execute(&mut *tx)
                .await?;
        }
        tx.commit().await?;
        Ok(chat_id)
    }

    pub async fn chat_by_id(&self, id: i64) -> Result<Option<ChatRow>, StoreError> {
        let sql = self.sql("SELECT * FROM chats WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, ChatRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    /// Looks up a public channel by its normalised (lower-case) username.
    pub async fn chat_by_username(&self, username: &str) -> Result<Option<ChatRow>, StoreError> {
        let sql = self.sql("SELECT * FROM chats WHERE username = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, ChatRow>(&sql)
            .bind(username.to_string())
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn member(
        &self,
        chat_id: i64,
        user_id: i64,
    ) -> Result<Option<MemberOnlyRow>, StoreError> {
        let sql = self.sql("SELECT * FROM chat_members WHERE chat_id = ? AND user_id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, MemberOnlyRow>(&sql)
            .bind(chat_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn members(&self, chat_id: i64) -> Result<Vec<MemberRow>, StoreError> {
        let sql = self.sql(
            "SELECT cm.chat_id, cm.user_id, cm.role, cm.joined_at, cm.muted_until, \
             u.username, u.display_name, u.avatar_id, u.privacy_avatar, u.privacy_presence \
             FROM chat_members cm JOIN users u ON u.id = cm.user_id \
             WHERE cm.chat_id = ? AND u.deleted_at IS NULL ORDER BY cm.joined_at ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, MemberRow>(&sql)
            .bind(chat_id)
            .fetch_all(&self.pool)
            .await?)
    }

    /// Returns the subset of `chat_ids` the user is actually a member of.
    pub async fn member_chat_ids(
        &self,
        user_id: i64,
        chat_ids: &[i64],
    ) -> Result<Vec<i64>, StoreError> {
        if chat_ids.is_empty() {
            return Ok(Vec::new());
        }
        let list = placeholders(chat_ids.len());
        let query =
            format!("SELECT chat_id FROM chat_members WHERE user_id = ? AND chat_id IN ({list})");
        let sql = self.sql(&query);
        let mut statement = sqlx::query_scalar::<sqlx::Any, i64>(&sql).bind(user_id);
        for chat_id in chat_ids {
            statement = statement.bind(*chat_id);
        }
        Ok(statement.fetch_all(&self.pool).await?)
    }

    /// Whether two users share at least one chat.
    pub async fn share_chat(&self, first: i64, second: i64) -> Result<bool, StoreError> {
        let sql = self.sql(
            "SELECT 1 FROM chat_members a JOIN chat_members b ON a.chat_id = b.chat_id \
             WHERE a.user_id = ? AND b.user_id = ? LIMIT 1",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(first)
            .bind(second)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn member_ids(&self, chat_id: i64) -> Result<Vec<i64>, StoreError> {
        // Exclude soft-deleted users so they never receive broadcasts.
        let sql = self.sql(
            "SELECT cm.user_id FROM chat_members cm JOIN users u ON u.id = cm.user_id \
             WHERE cm.chat_id = ? AND u.deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(chat_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn member_count(&self, chat_id: i64) -> Result<i64, StoreError> {
        let sql = self.sql(
            "SELECT COUNT(*) FROM chat_members cm JOIN users u ON u.id = cm.user_id \
             WHERE cm.chat_id = ? AND u.deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(chat_id)
            .fetch_one(&self.pool)
            .await?)
    }

    pub async fn add_member(
        &self,
        chat_id: i64,
        user_id: i64,
        role: ChatRole,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO chat_members (chat_id, user_id, role, joined_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(chat_id, user_id) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(chat_id)
            .bind(user_id)
            .bind(role.as_str().to_string())
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn remove_member(&self, chat_id: i64, user_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM chat_members WHERE chat_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(chat_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn clear_members(&self, chat_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM chat_members WHERE chat_id = ?");
        sqlx::query(&sql).bind(chat_id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn set_role(
        &self,
        chat_id: i64,
        user_id: i64,
        role: ChatRole,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chat_members SET role = ? WHERE chat_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(role.as_str().to_string())
            .bind(chat_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Sets (or clears, with `None`) a member's mute deadline.
    pub async fn set_member_mute(
        &self,
        chat_id: i64,
        user_id: i64,
        muted_until: Option<i64>,
    ) -> Result<(), StoreError> {
        let sql =
            self.sql("UPDATE chat_members SET muted_until = ? WHERE chat_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(muted_until)
            .bind(chat_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Clears mute deadlines that have already passed. Mutes are already
    /// ignored at request time; this only keeps the tables tidy.
    pub async fn clear_expired_mutes(&self, now: i64) -> Result<u64, StoreError> {
        let chat_sql = self.sql(
            "UPDATE chat_members SET muted_until = NULL \
             WHERE muted_until IS NOT NULL AND muted_until <= ?",
        );
        let guild_sql = self.sql(
            "UPDATE guild_members SET muted_until = NULL \
             WHERE muted_until IS NOT NULL AND muted_until <= ?",
        );
        let mut tx = self.pool.begin().await?;
        let chat = sqlx::query(&chat_sql)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        let guild = sqlx::query(&guild_sql)
            .bind(now)
            .execute(&mut *tx)
            .await?
            .rows_affected();
        tx.commit().await?;
        Ok(chat + guild)
    }

    pub async fn transfer_ownership(
        &self,
        chat_id: i64,
        old_owner: i64,
        new_owner: i64,
    ) -> Result<(), StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        let update_chat = self.sql("UPDATE chats SET owner_id = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&update_chat)
            .bind(new_owner)
            .bind(timestamp)
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        let promote =
            self.sql("UPDATE chat_members SET role = 'owner' WHERE chat_id = ? AND user_id = ?");
        sqlx::query(&promote)
            .bind(chat_id)
            .bind(new_owner)
            .execute(&mut *tx)
            .await?;
        let demote =
            self.sql("UPDATE chat_members SET role = 'admin' WHERE chat_id = ? AND user_id = ?");
        sqlx::query(&demote)
            .bind(chat_id)
            .bind(old_owner)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn set_chat_title(&self, chat_id: i64, title: &str) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET title = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(title.to_string())
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_chat_avatar(
        &self,
        chat_id: i64,
        avatar_id: Option<i64>,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET avatar_id = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(avatar_id)
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_chat_username(
        &self,
        chat_id: i64,
        username: Option<&str>,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET username = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(username.map(|value| value.to_string()))
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await
            .map_err(map_db_error)?;
        Ok(())
    }

    /// Marks a chat as the backing store of a guild text channel. Managed chats
    /// are hidden from the chat list and mutated only through the guild API.
    pub async fn set_chat_guild(
        &self,
        chat_id: i64,
        guild_id: Option<i64>,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET guild_id = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(guild_id)
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_chat_comments(&self, chat_id: i64, enabled: bool) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET comments_enabled = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(if enabled { 1_i64 } else { 0_i64 })
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn touch_chat(&self, chat_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(now())
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn soft_delete_chat(&self, chat_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE chats SET deleted_at = ?, updated_at = ? WHERE id = ?");
        let timestamp = now();
        sqlx::query(&sql)
            .bind(timestamp)
            .bind(timestamp)
            .bind(chat_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn delete_chat_with_members(&self, chat_id: i64) -> Result<(), StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        let delete_chat = self.sql("UPDATE chats SET deleted_at = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&delete_chat)
            .bind(timestamp)
            .bind(timestamp)
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        let delete_members = self.sql("DELETE FROM chat_members WHERE chat_id = ?");
        sqlx::query(&delete_members)
            .bind(chat_id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    // cursor: (updated_at, id) descending
    pub async fn list_chats(
        &self,
        user_id: i64,
        limit: i64,
        before_ts: i64,
        before_id: i64,
    ) -> Result<Vec<ChatListRow>, StoreError> {
        let sql = self.sql(
            "SELECT c.id, c.kind, c.title, c.avatar_id, c.owner_id, c.username, \
             c.comments_enabled, c.guild_id, c.created_at, c.updated_at, c.deleted_at, \
             cm.role AS role, \
             (SELECT COUNT(*) FROM chat_members x JOIN users xu ON xu.id = x.user_id \
              WHERE x.chat_id = c.id AND xu.deleted_at IS NULL) AS member_count \
             FROM chats c JOIN chat_members cm ON cm.chat_id = c.id AND cm.user_id = ? \
             WHERE c.deleted_at IS NULL AND c.guild_id IS NULL \
             AND (c.updated_at < ? OR (c.updated_at = ? AND c.id < ?)) \
             ORDER BY c.updated_at DESC, c.id DESC LIMIT ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, ChatListRow>(&sql)
            .bind(user_id)
            .bind(before_ts)
            .bind(before_ts)
            .bind(before_id)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }
}
