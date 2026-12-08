//! User, privacy, block and search queries.

use crate::models::{BlockRow, UserRow};
use crate::{Store, StoreError, map_db_error};

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    pub async fn create_user(
        &self,
        username: &str,
        username_lower: &str,
        password_hash: &str,
        display_name: &str,
        is_admin: bool,
    ) -> Result<i64, StoreError> {
        let sql = self.sql(
            "INSERT INTO users (username, username_lower, password_hash, display_name, bio, \
             created_at, updated_at, is_admin, privacy_avatar, privacy_bio, privacy_presence, \
             privacy_last_seen, privacy_read_receipts, privacy_search) \
             VALUES (?, ?, ?, ?, '', ?, ?, ?, 1, 1, 1, 1, 1, 1) RETURNING id",
        );
        let timestamp = now();
        sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(username.to_string())
            .bind(username_lower.to_string())
            .bind(password_hash.to_string())
            .bind(display_name.to_string())
            .bind(timestamp)
            .bind(timestamp)
            .bind(if is_admin { 1i64 } else { 0i64 })
            .fetch_one(&self.pool)
            .await
            .map_err(map_db_error)
    }

    pub async fn user_by_login(&self, username_lower: &str) -> Result<Option<UserRow>, StoreError> {
        let sql = self.sql("SELECT * FROM users WHERE username_lower = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, UserRow>(&sql)
            .bind(username_lower.to_string())
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn user_by_id(&self, id: i64) -> Result<Option<UserRow>, StoreError> {
        let sql = self.sql("SELECT * FROM users WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, UserRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn update_profile(
        &self,
        id: i64,
        display_name: Option<&str>,
        bio: Option<&str>,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "UPDATE users SET display_name = COALESCE(?, display_name), \
             bio = COALESCE(?, bio), updated_at = ? WHERE id = ?",
        );
        sqlx::query(&sql)
            .bind(display_name.map(|value| value.to_string()))
            .bind(bio.map(|value| value.to_string()))
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_avatar(&self, id: i64, avatar_id: Option<i64>) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE users SET avatar_id = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(avatar_id)
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn update_privacy(
        &self,
        id: i64,
        avatar: Option<bool>,
        bio: Option<bool>,
        presence: Option<bool>,
        last_seen: Option<bool>,
        read_receipts: Option<bool>,
        search: Option<bool>,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "UPDATE users SET \
             privacy_avatar = COALESCE(?, privacy_avatar), \
             privacy_bio = COALESCE(?, privacy_bio), \
             privacy_presence = COALESCE(?, privacy_presence), \
             privacy_last_seen = COALESCE(?, privacy_last_seen), \
             privacy_read_receipts = COALESCE(?, privacy_read_receipts), \
             privacy_search = COALESCE(?, privacy_search), \
             updated_at = ? WHERE id = ?",
        );
        let flag = |value: Option<bool>| value.map(|v| if v { 1i64 } else { 0i64 });
        sqlx::query(&sql)
            .bind(flag(avatar))
            .bind(flag(bio))
            .bind(flag(presence))
            .bind(flag(last_seen))
            .bind(flag(read_receipts))
            .bind(flag(search))
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn search_users(
        &self,
        query: &str,
        limit: i64,
        me: i64,
    ) -> Result<Vec<UserRow>, StoreError> {
        let pattern = format!("%{}%", messenger_domain::escape_like(&query.to_lowercase()));
        let sql = self.sql(
            "SELECT * FROM users WHERE deleted_at IS NULL AND privacy_search = 1 \
             AND id <> ? AND username_lower LIKE ? ESCAPE '!' \
             AND id NOT IN (SELECT blocked_id FROM blocks WHERE blocker_id = ?) \
             AND id NOT IN (SELECT blocker_id FROM blocks WHERE blocked_id = ?) \
             ORDER BY username_lower LIMIT ?",
        );
        Ok(sqlx::query_as::<sqlx::Any, UserRow>(&sql)
            .bind(me)
            .bind(pattern)
            .bind(me)
            .bind(me)
            .bind(limit)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn soft_delete_user(&self, id: i64) -> Result<(), StoreError> {
        let timestamp = now();
        // Only the display `username` becomes an invalid tombstone
        // (`deleted:<id>`, and `:` is rejected by `normalize_username`).
        // `username_lower` is deliberately left untouched so the deleted
        // user's login stays reserved and cannot be re-registered by someone
        // else (which would otherwise enable privilege escalation).
        let tombstone = format!("deleted:{id}");
        let mut tx = self.pool.begin().await?;
        let sql = self.sql(
            "UPDATE users SET username = ?, password_hash = '', \
             display_name = 'Deleted user', bio = '', avatar_id = NULL, deleted_at = ?, \
             updated_at = ?, privacy_search = 0 WHERE id = ?",
        );
        sqlx::query(&sql)
            .bind(tombstone)
            .bind(timestamp)
            .bind(timestamp)
            .bind(id)
            .execute(&mut *tx)
            .await?;

        // Purge per-user private state so soft-deleted accounts do not keep
        // live sessions, devices or key material around.
        for statement in [
            "DELETE FROM sessions WHERE user_id = ?",
            "DELETE FROM message_acks WHERE user_id = ?",
            "DELETE FROM message_reads WHERE user_id = ?",
            "DELETE FROM device_keys WHERE user_id = ?",
            "DELETE FROM one_time_prekeys WHERE user_id = ?",
            "DELETE FROM push_tokens WHERE user_id = ?",
            "DELETE FROM devices WHERE user_id = ?",
            "DELETE FROM chat_members WHERE user_id = ?",
            "DELETE FROM guild_members WHERE user_id = ?",
            "DELETE FROM reactions WHERE user_id = ?",
        ] {
            let sql = self.sql(statement);
            sqlx::query(&sql).bind(id).execute(&mut *tx).await?;
        }
        let blocks = self.sql("DELETE FROM blocks WHERE blocker_id = ? OR blocked_id = ?");
        sqlx::query(&blocks)
            .bind(id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        let distributions = self.sql(
            "DELETE FROM sender_key_distributions \
             WHERE sender_user_id = ? OR recipient_user_id = ?",
        );
        sqlx::query(&distributions)
            .bind(id)
            .bind(id)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn owned_group_count(&self, id: i64) -> Result<i64, StoreError> {
        let sql = self.sql(
            "SELECT COUNT(*) FROM chats WHERE owner_id = ? AND kind = 'group' \
             AND deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(id)
            .fetch_one(&self.pool)
            .await?)
    }

    pub async fn set_admin(&self, id: i64, is_admin: bool) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE users SET is_admin = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(if is_admin { 1i64 } else { 0i64 })
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_suspended(&self, id: i64, until: Option<i64>) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE users SET suspended_until = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(until)
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn last_seen(&self, user_id: i64) -> Result<Option<i64>, StoreError> {
        let sql = self.sql("SELECT MAX(last_seen) FROM devices WHERE user_id = ?");
        Ok(sqlx::query_scalar::<sqlx::Any, Option<i64>>(&sql)
            .bind(user_id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// Distinct users that share at least one chat or guild with `user_id`.
    ///
    /// Presence updates are delivered only to this audience, so a user never
    /// learns the online state of people they have no relationship with.
    /// Soft-deleted users are excluded because they can never be online.
    pub async fn related_user_ids(&self, user_id: i64) -> Result<Vec<i64>, StoreError> {
        let sql = self.sql(
            "SELECT DISTINCT cm2.user_id \
             FROM chat_members cm1 \
             JOIN chat_members cm2 ON cm2.chat_id = cm1.chat_id \
             JOIN users u ON u.id = cm2.user_id \
             WHERE cm1.user_id = ? AND cm2.user_id <> ? AND u.deleted_at IS NULL \
             UNION \
             SELECT DISTINCT gm2.user_id \
             FROM guild_members gm1 \
             JOIN guild_members gm2 ON gm2.guild_id = gm1.guild_id \
             JOIN users u ON u.id = gm2.user_id \
             WHERE gm1.user_id = ? AND gm2.user_id <> ? AND u.deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(user_id)
            .bind(user_id)
            .bind(user_id)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn block(&self, blocker: i64, blocked: i64) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO blocks (blocker_id, blocked_id, created_at) VALUES (?, ?, ?) \
             ON CONFLICT(blocker_id, blocked_id) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(blocker)
            .bind(blocked)
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn unblock(&self, blocker: i64, blocked: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM blocks WHERE blocker_id = ? AND blocked_id = ?");
        sqlx::query(&sql)
            .bind(blocker)
            .bind(blocked)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn block_exists(&self, blocker: i64, blocked: i64) -> Result<bool, StoreError> {
        let sql = self.sql("SELECT 1 FROM blocks WHERE blocker_id = ? AND blocked_id = ? LIMIT 1");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(blocker)
            .bind(blocked)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn is_blocked_either(&self, a: i64, b: i64) -> Result<bool, StoreError> {
        let sql = self.sql(
            "SELECT 1 FROM blocks WHERE (blocker_id = ? AND blocked_id = ?) \
             OR (blocker_id = ? AND blocked_id = ?) LIMIT 1",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(a)
            .bind(b)
            .bind(b)
            .bind(a)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn blocked_users(&self, user_id: i64) -> Result<Vec<BlockRow>, StoreError> {
        let sql = self.sql(
            "SELECT b.blocked_id AS user_id, u.username, u.display_name, b.created_at \
             FROM blocks b JOIN users u ON u.id = b.blocked_id \
             WHERE b.blocker_id = ? ORDER BY b.created_at DESC",
        );
        Ok(sqlx::query_as::<sqlx::Any, BlockRow>(&sql)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn list_users(
        &self,
        query: Option<&str>,
        limit: i64,
    ) -> Result<Vec<UserRow>, StoreError> {
        match query {
            Some(query) => {
                let pattern = format!("%{}%", messenger_domain::escape_like(&query.to_lowercase()));
                let sql = self.sql(
                    "SELECT * FROM users WHERE username_lower LIKE ? ESCAPE '!' \
                     ORDER BY id LIMIT ?",
                );
                Ok(sqlx::query_as::<sqlx::Any, UserRow>(&sql)
                    .bind(pattern)
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await?)
            }
            None => {
                let sql = self.sql("SELECT * FROM users ORDER BY id LIMIT ?");
                Ok(sqlx::query_as::<sqlx::Any, UserRow>(&sql)
                    .bind(limit)
                    .fetch_all(&self.pool)
                    .await?)
            }
        }
    }
}
