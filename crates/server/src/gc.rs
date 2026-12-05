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
    store.close().await;
    Ok(())
}
