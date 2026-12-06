//! Guilds (Discord-style servers), their members and named text/voice channels.

use crate::models::{
    GuildBanRow, GuildChannelRow, GuildListRow, GuildMemberDetailRow, GuildMemberRow, GuildRow,
};
use crate::{Store, StoreError, map_db_error};
use messenger_domain::{ChatRole, GuildChannelKind};

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    pub async fn create_guild(&self, name: &str, owner_id: i64) -> Result<i64, StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        let insert = self.sql(
            "INSERT INTO guilds (name, owner_id, created_at, updated_at) \
             VALUES (?, ?, ?, ?) RETURNING id",
        );
        let guild_id = sqlx::query_scalar::<sqlx::Any, i64>(&insert)
            .bind(name.to_string())
            .bind(owner_id)
            .bind(timestamp)
            .bind(timestamp)
            .fetch_one(&mut *tx)
            .await?;
        let member = self.sql(
            "INSERT INTO guild_members (guild_id, user_id, role, joined_at) VALUES (?, ?, ?, ?)",
        );
        sqlx::query(&member)
            .bind(guild_id)
            .bind(owner_id)
            .bind(ChatRole::Owner.as_str().to_string())
            .bind(timestamp)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(guild_id)
    }

    pub async fn guild_by_id(&self, id: i64) -> Result<Option<GuildRow>, StoreError> {
        let sql = self.sql("SELECT * FROM guilds WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, GuildRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn list_guilds(&self, user_id: i64) -> Result<Vec<GuildListRow>, StoreError> {
        let sql = self.sql(
            "SELECT g.id, g.name, g.owner_id, g.created_at, g.updated_at, g.deleted_at, \
             gm.role AS role, \
             (SELECT COUNT(*) FROM guild_members m JOIN users u ON u.id = m.user_id \
              WHERE m.guild_id = g.id AND u.deleted_at IS NULL) AS member_count, \
             (SELECT COUNT(*) FROM guild_channels c \
              WHERE c.guild_id = g.id AND c.deleted_at IS NULL) AS channel_count \
             FROM guilds g JOIN guild_members gm ON gm.guild_id = g.id AND gm.user_id = ? \
             WHERE g.deleted_at IS NULL ORDER BY g.updated_at DESC, g.id DESC",
        );
        Ok(sqlx::query_as::<sqlx::Any, GuildListRow>(&sql)
            .bind(user_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn guild_member(
        &self,
        guild_id: i64,
        user_id: i64,
    ) -> Result<Option<GuildMemberRow>, StoreError> {
        let sql =
            self.sql("SELECT * FROM guild_members WHERE guild_id = ? AND user_id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, GuildMemberRow>(&sql)
            .bind(guild_id)
            .bind(user_id)
            .fetch_optional(&self.pool)
            .await?)
    }

    pub async fn guild_members(
        &self,
        guild_id: i64,
    ) -> Result<Vec<GuildMemberDetailRow>, StoreError> {
        let sql = self.sql(
            "SELECT gm.guild_id, gm.user_id, gm.role, gm.joined_at, gm.muted_until, \
             u.username, u.display_name, u.avatar_id, u.privacy_avatar, u.privacy_presence \
             FROM guild_members gm JOIN users u ON u.id = gm.user_id \
             WHERE gm.guild_id = ? AND u.deleted_at IS NULL ORDER BY gm.joined_at ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, GuildMemberDetailRow>(&sql)
            .bind(guild_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn guild_member_ids(&self, guild_id: i64) -> Result<Vec<i64>, StoreError> {
        let sql = self.sql(
            "SELECT gm.user_id FROM guild_members gm JOIN users u ON u.id = gm.user_id \
             WHERE gm.guild_id = ? AND u.deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(guild_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn guild_member_count(&self, guild_id: i64) -> Result<i64, StoreError> {
        let sql = self.sql(
            "SELECT COUNT(*) FROM guild_members gm JOIN users u ON u.id = gm.user_id \
             WHERE gm.guild_id = ? AND u.deleted_at IS NULL",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(guild_id)
            .fetch_one(&self.pool)
            .await?)
    }

    pub async fn add_guild_member(
        &self,
        guild_id: i64,
        user_id: i64,
        role: ChatRole,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO guild_members (guild_id, user_id, role, joined_at) VALUES (?, ?, ?, ?) \
             ON CONFLICT(guild_id, user_id) DO NOTHING",
        );
        sqlx::query(&sql)
            .bind(guild_id)
            .bind(user_id)
            .bind(role.as_str().to_string())
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn remove_guild_member(&self, guild_id: i64, user_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM guild_members WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(guild_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_guild_role(
        &self,
        guild_id: i64,
        user_id: i64,
        role: ChatRole,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guild_members SET role = ? WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(role.as_str().to_string())
            .bind(guild_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Sets (or clears, with `None`) a guild member's mute deadline.
    pub async fn set_guild_member_mute(
        &self,
        guild_id: i64,
        user_id: i64,
        muted_until: Option<i64>,
    ) -> Result<(), StoreError> {
        let sql =
            self.sql("UPDATE guild_members SET muted_until = ? WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(muted_until)
            .bind(guild_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_guild_name(&self, guild_id: i64, name: &str) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guilds SET name = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(name.to_string())
            .bind(now())
            .bind(guild_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn transfer_guild_ownership(
        &self,
        guild_id: i64,
        old_owner: i64,
        new_owner: i64,
    ) -> Result<(), StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;
        let update = self.sql("UPDATE guilds SET owner_id = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&update)
            .bind(new_owner)
            .bind(timestamp)
            .bind(guild_id)
            .execute(&mut *tx)
            .await?;
        let promote =
            self.sql("UPDATE guild_members SET role = 'owner' WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&promote)
            .bind(guild_id)
            .bind(new_owner)
            .execute(&mut *tx)
            .await?;
        let demote =
            self.sql("UPDATE guild_members SET role = 'admin' WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&demote)
            .bind(guild_id)
            .bind(old_owner)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn soft_delete_guild(&self, guild_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guilds SET deleted_at = ?, updated_at = ? WHERE id = ?");
        let timestamp = now();
        sqlx::query(&sql)
            .bind(timestamp)
            .bind(timestamp)
            .bind(guild_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn clear_guild_members(&self, guild_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM guild_members WHERE guild_id = ?");
        sqlx::query(&sql).bind(guild_id).execute(&self.pool).await?;
        Ok(())
    }

    pub async fn guild_channels(&self, guild_id: i64) -> Result<Vec<GuildChannelRow>, StoreError> {
        let sql = self.sql(
            "SELECT * FROM guild_channels WHERE guild_id = ? AND deleted_at IS NULL \
             ORDER BY position ASC, id ASC",
        );
        Ok(sqlx::query_as::<sqlx::Any, GuildChannelRow>(&sql)
            .bind(guild_id)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn guild_channel_by_id(
        &self,
        id: i64,
    ) -> Result<Option<GuildChannelRow>, StoreError> {
        let sql = self.sql("SELECT * FROM guild_channels WHERE id = ? LIMIT 1");
        Ok(sqlx::query_as::<sqlx::Any, GuildChannelRow>(&sql)
            .bind(id)
            .fetch_optional(&self.pool)
            .await?)
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn create_guild_channel(
        &self,
        guild_id: i64,
        name: &str,
        kind: GuildChannelKind,
        chat_id: Option<i64>,
        position: i64,
    ) -> Result<i64, StoreError> {
        let timestamp = now();
        let sql = self.sql(
            "INSERT INTO guild_channels (guild_id, name, kind, position, chat_id, \
             created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id",
        );
        sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(guild_id)
            .bind(name.to_string())
            .bind(kind.as_str().to_string())
            .bind(position)
            .bind(chat_id)
            .bind(timestamp)
            .bind(timestamp)
            .fetch_one(&self.pool)
            .await
            .map_err(map_db_error)
    }

    pub async fn set_guild_channel_name(&self, id: i64, name: &str) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guild_channels SET name = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(name.to_string())
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn set_guild_channel_position(
        &self,
        id: i64,
        position: i64,
    ) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guild_channels SET position = ?, updated_at = ? WHERE id = ?");
        sqlx::query(&sql)
            .bind(position)
            .bind(now())
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn soft_delete_guild_channel(&self, id: i64) -> Result<(), StoreError> {
        let sql = self.sql("UPDATE guild_channels SET deleted_at = ?, updated_at = ? WHERE id = ?");
        let timestamp = now();
        sqlx::query(&sql)
            .bind(timestamp)
            .bind(timestamp)
            .bind(id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn next_guild_channel_position(&self, guild_id: i64) -> Result<i64, StoreError> {
        let sql = self
            .sql("SELECT COALESCE(MAX(position) + 1, 0) FROM guild_channels WHERE guild_id = ?");
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(guild_id)
            .fetch_one(&self.pool)
            .await?)
    }

    /// `(channel_id, chat_id)` pairs for the guild's live text channels.
    pub async fn guild_text_chat_ids(&self, guild_id: i64) -> Result<Vec<(i64, i64)>, StoreError> {
        let sql = self.sql(
            "SELECT id, chat_id FROM guild_channels WHERE guild_id = ? \
             AND deleted_at IS NULL AND chat_id IS NOT NULL",
        );
        let rows = sqlx::query_as::<sqlx::Any, (i64, i64)>(&sql)
            .bind(guild_id)
            .fetch_all(&self.pool)
            .await?;
        Ok(rows)
    }

    /// Whether `user_id` is currently banned from `guild_id`.
    pub async fn is_guild_banned(
        &self,
        guild_id: i64,
        user_id: i64,
        now: i64,
    ) -> Result<bool, StoreError> {
        let sql = self.sql(
            "SELECT 1 FROM guild_bans WHERE guild_id = ? AND user_id = ? \
             AND (expires_at IS NULL OR expires_at > ?) LIMIT 1",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(guild_id)
            .bind(user_id)
            .bind(now)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }

    pub async fn ban_guild_member(
        &self,
        guild_id: i64,
        user_id: i64,
        banned_by: i64,
        reason: &str,
        expires_at: Option<i64>,
    ) -> Result<(), StoreError> {
        let sql = self.sql(
            "INSERT INTO guild_bans (guild_id, user_id, banned_by, reason, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(guild_id, user_id) DO UPDATE SET \
             banned_by = excluded.banned_by, reason = excluded.reason, \
             created_at = excluded.created_at, expires_at = excluded.expires_at",
        );
        sqlx::query(&sql)
            .bind(guild_id)
            .bind(user_id)
            .bind(banned_by)
            .bind(reason.to_string())
            .bind(now())
            .bind(expires_at)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    pub async fn unban_guild_member(&self, guild_id: i64, user_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM guild_bans WHERE guild_id = ? AND user_id = ?");
        sqlx::query(&sql)
            .bind(guild_id)
            .bind(user_id)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Effective (non-expired) bans with the banned user's profile.
    pub async fn guild_bans(
        &self,
        guild_id: i64,
        now: i64,
    ) -> Result<Vec<GuildBanRow>, StoreError> {
        let sql = self.sql(
            "SELECT b.guild_id, b.user_id, u.username, u.display_name, b.banned_by, \
             b.reason, b.created_at, b.expires_at \
             FROM guild_bans b JOIN users u ON u.id = b.user_id \
             WHERE b.guild_id = ? AND (b.expires_at IS NULL OR b.expires_at > ?) \
             ORDER BY b.created_at DESC",
        );
        Ok(sqlx::query_as::<sqlx::Any, GuildBanRow>(&sql)
            .bind(guild_id)
            .bind(now)
            .fetch_all(&self.pool)
            .await?)
    }

    pub async fn clear_guild_bans(&self, guild_id: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM guild_bans WHERE guild_id = ?");
        sqlx::query(&sql).bind(guild_id).execute(&self.pool).await?;
        Ok(())
    }

    /// Deletes bans whose deadline has passed. Returns the number removed.
    pub async fn purge_expired_guild_bans(&self, now: i64) -> Result<u64, StoreError> {
        let sql =
            self.sql("DELETE FROM guild_bans WHERE expires_at IS NOT NULL AND expires_at <= ?");
        let result = sqlx::query(&sql).bind(now).execute(&self.pool).await?;
        Ok(result.rows_affected())
    }

    /// Whether two users are members of a shared guild. Used to authorise call
    /// signalling between voice-channel participants.
    pub async fn share_guild(&self, first: i64, second: i64) -> Result<bool, StoreError> {
        let sql = self.sql(
            "SELECT 1 FROM guild_members a JOIN guild_members b ON a.guild_id = b.guild_id \
             JOIN guilds g ON g.id = a.guild_id AND g.deleted_at IS NULL \
             WHERE a.user_id = ? AND b.user_id = ? LIMIT 1",
        );
        Ok(sqlx::query_scalar::<sqlx::Any, i64>(&sql)
            .bind(first)
            .bind(second)
            .fetch_optional(&self.pool)
            .await?
            .is_some())
    }
}
