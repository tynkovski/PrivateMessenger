//! Database path handling and the `migrate` command.

use anyhow::{Context, Result};
use messenger_store::Store;
use std::path::{Path, PathBuf};

/// Creates the parent directory of a SQLite database file if needed.
pub fn ensure_sqlite_parent(url: &str) -> Result<()> {
    let Some(rest) = url.strip_prefix("sqlite://") else {
        return Ok(());
    };
    let path = rest.split('?').next().unwrap_or(rest);
    if path.is_empty() || path.starts_with(":memory:") {
        return Ok(());
    }
    if let Some(parent) = Path::new(path).parent()
        && !parent.as_os_str().is_empty()
    {
        std::fs::create_dir_all(parent)
            .with_context(|| format!("cannot create database directory {}", parent.display()))?;
        crate::permissions::restrict(parent, 0o700);
    }
    Ok(())
}

/// Restricts the SQLite database and its WAL/SHM sidecars to the owner.
pub fn restrict_sqlite_files(url: &str) {
    let Some(rest) = url.strip_prefix("sqlite://") else {
        return;
    };
    let path = rest.split('?').next().unwrap_or(rest);
    if path.is_empty() || path.starts_with(":memory:") {
        return;
    }
    crate::permissions::restrict(Path::new(path), 0o600);
    for suffix in ["-wal", "-shm"] {
        crate::permissions::restrict(&PathBuf::from(format!("{path}{suffix}")), 0o600);
    }
}

pub async fn run_migrate() -> Result<()> {
    let url =
        std::env::var("DATABASE_URL").unwrap_or_else(|_| "sqlite://data/messenger.db".to_string());
    ensure_sqlite_parent(&url)?;
    let store = Store::connect(&url, 1)
        .await
        .context("cannot connect to the database")?;
    store.migrate().await.context("database migration failed")?;
    restrict_sqlite_files(&url);
    tracing::info!(database = %url, "migrations applied");
    store.close().await;
    Ok(())
}
