//! Push notification token storage and recipient lookup.

use crate::models::PushTokenRow;
use crate::{Store, StoreError};

fn now() -> i64 {
    messenger_domain::now_ms()
}

impl Store {
    /// Stores the token for one device, replacing any previous token.
    ///
    /// A provider token is globally unique: if the same token was previously
    /// registered for another device or user (for example after a reinstall),
    /// the old binding is removed first.
    pub async fn upsert_push_token(
        &self,
        user_id: i64,
        device_pk: i64,
        provider: &str,
        token: &str,
    ) -> Result<(), StoreError> {
        let timestamp = now();
        let mut tx = self.pool.begin().await?;

        let delete = self
            .sql("DELETE FROM push_tokens WHERE token = ? AND (user_id <> ? OR device_pk <> ?)");
        sqlx::query(&delete)
            .bind(token.to_string())
            .bind(user_id)
            .bind(device_pk)
            .execute(&mut *tx)
            .await?;

        let upsert = self.sql(
            "INSERT INTO push_tokens (user_id, device_pk, provider, token, created_at, updated_at) \
             VALUES (?, ?, ?, ?, ?, ?) \
             ON CONFLICT(user_id, device_pk) DO UPDATE SET \
             provider = excluded.provider, token = excluded.token, updated_at = excluded.updated_at",
        );
        sqlx::query(&upsert)
            .bind(user_id)
            .bind(device_pk)
            .bind(provider.to_string())
            .bind(token.to_string())
            .bind(timestamp)
            .bind(timestamp)
            .execute(&mut *tx)
            .await?;
        tx.commit().await?;
        Ok(())
    }

    pub async fn delete_push_token(&self, user_id: i64, device_pk: i64) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM push_tokens WHERE user_id = ? AND device_pk = ?");
        sqlx::query(&sql)
            .bind(user_id)
            .bind(device_pk)
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Removes a token the provider reported as invalid/unregistered.
    pub async fn delete_push_token_by_token(&self, token: &str) -> Result<(), StoreError> {
        let sql = self.sql("DELETE FROM push_tokens WHERE token = ?");
        sqlx::query(&sql)
            .bind(token.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Drops tokens of devices that no longer have an active session. Called
    /// after logout/session revocation so a lost device stops receiving pushes.
    pub async fn delete_orphaned_push_tokens(&self, user_id: i64) -> Result<(), StoreError> {
        let sql = self.sql(
            "DELETE FROM push_tokens WHERE user_id = ? AND device_pk NOT IN ( \
             SELECT DISTINCT device_pk FROM sessions \
             WHERE user_id = ? AND revoked_at IS NULL AND expires_at > ?)",
        );
        sqlx::query(&sql)
            .bind(user_id)
            .bind(user_id)
            .bind(now())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Push tokens of members of `chat_id`. When `only_user_ids` is set, only
    /// those users are considered (used to address a comment thread).
    pub async fn push_tokens_for_chat(
        &self,
        chat_id: i64,
        only_user_ids: Option<&[i64]>,
        limit: i64,
    ) -> Result<Vec<PushTokenRow>, StoreError> {
        let mut query = String::from(
            "SELECT p.user_id, p.device_pk, p.provider, p.token \
             FROM push_tokens p \
             JOIN chat_members cm ON cm.chat_id = ? AND cm.user_id = p.user_id \
             JOIN users u ON u.id = p.user_id AND u.deleted_at IS NULL",
        );
        let mut binds = vec![chat_id];
        if let Some(user_ids) = only_user_ids {
            if user_ids.is_empty() {
                return Ok(Vec::new());
            }
            query.push_str(&format!(
                " AND p.user_id IN ({})",
                crate::placeholders(user_ids.len())
            ));
            binds.extend_from_slice(user_ids);
        }
        query.push_str(" ORDER BY p.id LIMIT ?");
        binds.push(limit.max(1));

        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, PushTokenRow>(&sql);
        for bind in binds {
            statement = statement.bind(bind);
        }
        Ok(statement.fetch_all(&self.pool).await?)
    }

    /// Push tokens for specific devices of one user (used for sealed-sender
    /// envelopes, which carry no chat identifier).
    pub async fn push_tokens_for_devices(
        &self,
        user_id: i64,
        device_pks: &[i64],
    ) -> Result<Vec<PushTokenRow>, StoreError> {
        if device_pks.is_empty() {
            return Ok(Vec::new());
        }
        let query = format!(
            "SELECT p.user_id, p.device_pk, p.provider, p.token \
             FROM push_tokens p \
             JOIN users u ON u.id = p.user_id AND u.deleted_at IS NULL \
             WHERE p.user_id = ? AND p.device_pk IN ({}) ORDER BY p.id",
            crate::placeholders(device_pks.len())
        );
        let sql = self.sql(&query);
        let mut statement = sqlx::query_as::<sqlx::Any, PushTokenRow>(&sql).bind(user_id);
        for device_pk in device_pks {
            statement = statement.bind(*device_pk);
        }
        Ok(statement.fetch_all(&self.pool).await?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Store;

    async fn store() -> Store {
        let store = Store::connect("sqlite::memory:", 1).await.unwrap();
        store.migrate().await.unwrap();
        store
    }

    async fn seed_user(store: &Store, user_id: i64, device_pk: i64) {
        let now = now();
        sqlx::query(
            "INSERT INTO users (id, username, username_lower, password_hash, created_at, updated_at) \
             VALUES (?, ?, ?, '', ?, ?)",
        )
        .bind(user_id)
        .bind(format!("user{user_id}"))
        .bind(format!("user{user_id}"))
        .bind(now)
        .bind(now)
        .execute(&store.pool)
        .await
        .unwrap();
        sqlx::query(
            "INSERT INTO devices (id, user_id, device_id, created_at, last_seen) \
             VALUES (?, ?, ?, ?, ?)",
        )
        .bind(device_pk)
        .bind(user_id)
        .bind(format!("device{device_pk}"))
        .bind(now)
        .bind(now)
        .execute(&store.pool)
        .await
        .unwrap();
    }

    async fn seed_chat(store: &Store, chat_id: i64, owner_id: i64, members: &[i64]) {
        let now = now();
        sqlx::query(
            "INSERT INTO chats (id, kind, title, owner_id, created_at, updated_at) \
             VALUES (?, 'group', 'Team', ?, ?, ?)",
        )
        .bind(chat_id)
        .bind(owner_id)
        .bind(now)
        .bind(now)
        .execute(&store.pool)
        .await
        .unwrap();
        for user_id in members {
            sqlx::query(
                "INSERT INTO chat_members (chat_id, user_id, role, joined_at) \
                 VALUES (?, ?, 'member', ?)",
            )
            .bind(chat_id)
            .bind(user_id)
            .bind(now)
            .execute(&store.pool)
            .await
            .unwrap();
        }
    }

    #[tokio::test]
    async fn token_moves_between_devices_and_is_returned_for_chat_members() {
        let store = store().await;
        seed_user(&store, 1, 100).await;
        seed_user(&store, 2, 200).await;
        seed_chat(&store, 10, 1, &[1, 2]).await;

        store
            .upsert_push_token(1, 100, "fcm", "token-a")
            .await
            .unwrap();
        store
            .upsert_push_token(2, 200, "fcm", "token-b")
            .await
            .unwrap();

        let targets = store.push_tokens_for_chat(10, None, 100).await.unwrap();
        assert_eq!(targets.len(), 2);

        // The same provider token re-registered on another device moves.
        store
            .upsert_push_token(2, 200, "fcm", "token-a")
            .await
            .unwrap();
        let targets = store.push_tokens_for_chat(10, None, 100).await.unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].user_id, 2);
        assert_eq!(targets[0].device_pk, 200);

        let first = store.push_tokens_for_devices(1, &[100]).await.unwrap();
        assert!(first.is_empty());
        let second = store.push_tokens_for_devices(2, &[200]).await.unwrap();
        assert_eq!(second.len(), 1);
        assert_eq!(second[0].token, "token-a");
    }

    #[tokio::test]
    async fn only_user_filter_and_deletion() {
        let store = store().await;
        seed_user(&store, 1, 100).await;
        seed_user(&store, 2, 200).await;
        seed_chat(&store, 10, 1, &[1, 2]).await;
        store
            .upsert_push_token(1, 100, "fcm", "token-a")
            .await
            .unwrap();
        store
            .upsert_push_token(2, 200, "fcm", "token-b")
            .await
            .unwrap();

        let targets = store
            .push_tokens_for_chat(10, Some(&[2]), 100)
            .await
            .unwrap();
        assert_eq!(targets.len(), 1);
        assert_eq!(targets[0].user_id, 2);

        store.delete_push_token(2, 200).await.unwrap();
        assert!(
            store
                .push_tokens_for_chat(10, None, 100)
                .await
                .unwrap()
                .iter()
                .all(|target| target.user_id != 2)
        );
    }
}
