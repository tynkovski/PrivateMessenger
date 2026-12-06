//! The `gc` command: remove uploaded files that are no longer referenced.

use anyhow::{Context, Result};
use messenger_store::Store;
use std::path::PathBuf;

pub async fn run_gc() -> Result<()> {
    let database_url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://data/messenger.db".to_string());
    let upload_dir = std::env::var("UPLOAD_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("data/uploads"));
    crate::db::ensure_sqlite_parent(&database_url)?;

    let store = Store::connect(&database_url, 1)
        .await
        .context("cannot connect to the database")?;
    store.migrate().await.context("database migration failed")?;

    let orphans = store
        .orphan_files()
        .await
        .context("cannot list orphaned files")?;
    let mut removed = 0usize;
    for file in &orphans {
        let path = upload_dir.join(&file.storage_name);
        match tokio::fs::remove_file(&path).await {
            Ok(()) => {}
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "cannot remove file from disk");
                continue;
            }
        }
        store
            .delete_file_unchecked(file.id)
            .await
            .context("cannot delete file row")?;
        removed += 1;
    }
    tracing::info!(
        found = orphans.len(),
        removed,
        "file garbage collection complete"
    );
    println!("removed {removed} orphaned file(s)");

    // Retention purge for sealed messages and the envelopes of long-deleted
    // messages. TTLs of 0 disable a category.
    let now = messenger_domain::now_ms();
    let sealed_ttl = env_secs("SEALED_MESSAGE_RETENTION_SECONDS", 7 * 24 * 3600);
    if sealed_ttl > 0 {
        match store.purge_sealed_messages(now - sealed_ttl * 1000).await {
            Ok(removed) if removed > 0 => tracing::info!(removed, "purged sealed messages"),
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "sealed message purge failed"),
        }
    }
    let deleted_ttl = env_secs("DELETED_MESSAGE_RETENTION_SECONDS", 30 * 24 * 3600);
    if deleted_ttl > 0 {
        match store
            .purge_envelopes_for_deleted_messages(now - deleted_ttl * 1000)
            .await
        {
            Ok(removed) if removed > 0 => {
                tracing::info!(removed, "purged envelopes of deleted messages")
            }
            Ok(_) => {}
            Err(error) => tracing::warn!(%error, "envelope purge failed"),
        }
    }

    match store.clear_expired_mutes(now).await {
        Ok(removed) if removed > 0 => tracing::info!(removed, "cleared expired mutes"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "expired mute cleanup failed"),
    }

    match store.purge_expired_guild_bans(now).await {
        Ok(removed) if removed > 0 => tracing::info!(removed, "purged expired guild bans"),
        Ok(_) => {}
        Err(error) => tracing::warn!(%error, "expired guild ban cleanup failed"),
    }

    store.close().await;
    Ok(())
}

fn env_secs(name: &str, default: i64) -> i64 {
    std::env::var(name)
        .ok()
        .and_then(|value| value.trim().parse().ok())
        .unwrap_or(default)
}
