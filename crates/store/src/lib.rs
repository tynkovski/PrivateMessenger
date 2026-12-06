//! Storage layer. All SQL lives in this crate.
//!
//! One code path serves SQLite and PostgreSQL: queries are written with `?`
//! placeholders and, for PostgreSQL, rewritten to `$1..$n` before execution.
//! Schema differences (identity columns) are isolated in per-dialect migrations.

mod chats;
mod e2ee;
mod files;
mod guilds;
mod messages;
mod models;
mod sealed;
mod sessions;
mod users;

pub use messages::{InsertOutcome, MessageEnvelopeRecord, NewMessageRecord};
pub use models::*;
pub use sealed::SealedInsert;

use sqlx::AnyPool;
use sqlx::any::AnyPoolOptions;
use std::borrow::Cow;
use std::time::Duration;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    Sqlite,
    Postgres,
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error(transparent)]
    Db(#[from] sqlx::Error),
    #[error(transparent)]
    Migrate(#[from] sqlx::migrate::MigrateError),
    #[error("conflict: {0}")]
    Conflict(String),
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    Invalid(String),
}

/// Maps a unique-constraint violation to a domain-friendly `Conflict`.
pub(crate) fn map_db_error(error: sqlx::Error) -> StoreError {
    if let sqlx::Error::Database(ref db) = error
        && db.is_unique_violation()
    {
        return StoreError::Conflict(db.message().to_string());
    }
    StoreError::Db(error)
}

#[derive(Clone)]
pub struct Store {
    pool: AnyPool,
    backend: Backend,
}

impl Store {
    pub async fn connect(url: &str, max_connections: u32) -> Result<Self, StoreError> {
        install_drivers();
        let backend = detect_backend(url)?;
        // Each connection to an in-memory SQLite database gets its own private
        // database, so pooling there would silently split the schema. Keep a
        // single connection for memory databases and pool on-disk ones.
        let memory = is_memory_sqlite(url);
        let url = normalize_url(url);
        let max = match backend {
            Backend::Sqlite if memory => 1,
            _ => max_connections.max(1),
        };
        let mut options = AnyPoolOptions::new()
            .max_connections(max)
            .acquire_timeout(Duration::from_secs(15));
        if backend == Backend::Sqlite {
            // Apply per-connection PRAGMAs to *every* pooled connection, not
            // just the first one. WAL lets readers proceed while a writer is
            // busy; busy_timeout and foreign_keys are per-connection settings.
            options = options.after_connect(|conn, _meta| {
                Box::pin(async move {
                    for pragma in [
                        "PRAGMA journal_mode=WAL",
                        "PRAGMA busy_timeout=5000",
                        "PRAGMA foreign_keys=ON",
                    ] {
                        sqlx::query(pragma).fetch_optional(&mut *conn).await?;
                    }
                    Ok(())
                })
            });
        }
        let pool = options.connect(&url).await?;
        Ok(Self { pool, backend })
    }

    pub fn backend(&self) -> Backend {
        self.backend
    }

    pub async fn migrate(&self) -> Result<(), StoreError> {
        match self.backend {
            Backend::Sqlite => {
                sqlx::migrate!("../../migrations/sqlite")
                    .run(&self.pool)
                    .await?
            }
            Backend::Postgres => {
                sqlx::migrate!("../../migrations/postgres")
                    .run(&self.pool)
                    .await?
            }
        }
        Ok(())
    }

    pub async fn ping(&self) -> Result<(), StoreError> {
        sqlx::query("SELECT 1").execute(&self.pool).await?;
        Ok(())
    }

    pub async fn close(&self) {
        self.pool.close().await;
    }

    /// Rewrites `?` placeholders to `$n` for PostgreSQL.
    pub(crate) fn sql<'a>(&self, query: &'a str) -> Cow<'a, str> {
        match self.backend {
            Backend::Sqlite => Cow::Borrowed(query),
            Backend::Postgres => Cow::Owned(rewrite_placeholders(query)),
        }
    }
}

fn install_drivers() {
    use std::sync::Once;
    static INSTALL: Once = Once::new();
    INSTALL.call_once(sqlx::any::install_default_drivers);
}

fn rewrite_placeholders(query: &str) -> String {
    // A tokenizer that only rewrites real `?` placeholders: question marks
    // inside string literals (`'...'`, `$$...$$`, `$tag$...$tag$`) and the
    // PostgreSQL JSONB operators `?|` / `?&` are left untouched.
    let chars: Vec<char> = query.chars().collect();
    let mut out = String::with_capacity(query.len() + 16);
    let mut index = 0usize;
    let mut i = 0usize;
    while i < chars.len() {
        let ch = chars[i];
        match ch {
            '\'' => {
                out.push('\'');
                i += 1;
                while i < chars.len() {
                    let c = chars[i];
                    out.push(c);
                    i += 1;
                    if c == '\'' {
                        // `''` is an escaped quote inside a literal.
                        if i < chars.len() && chars[i] == '\'' {
                            out.push('\'');
                            i += 1;
                        } else {
                            break;
                        }
                    }
                }
            }
            '$' => {
                if let Some((tag, after)) = parse_dollar_quote(&chars, i) {
                    out.extend(&chars[i..after]);
                    i = after;
                    let close: String = format!("${tag}$");
                    let rest: String = chars[i..].iter().collect();
                    if let Some(pos) = rest.find(&close) {
                        let close_chars = close.chars().count();
                        let end = i + rest[..pos].chars().count() + close_chars;
                        out.extend(&chars[i..end]);
                        i = end;
                    } else {
                        out.extend(&chars[i..]);
                        i = chars.len();
                    }
                } else {
                    out.push('$');
                    i += 1;
                }
            }
            '?' => {
                if i + 1 < chars.len() && (chars[i + 1] == '|' || chars[i + 1] == '&') {
                    out.push('?');
                    out.push(chars[i + 1]);
                    i += 2;
                } else {
                    index += 1;
                    out.push('$');
                    out.push_str(&index.to_string());
                    i += 1;
                }
            }
            _ => {
                out.push(ch);
                i += 1;
            }
        }
    }
    out
}

/// Recognises a PostgreSQL dollar-quoted delimiter starting at `chars[start]`
/// (which must be `$`). Returns the tag and the index just past the opening
/// delimiter, or `None` when this `$` is not a dollar quote (e.g. `$1`).
fn parse_dollar_quote(chars: &[char], start: usize) -> Option<(String, usize)> {
    let mut j = start + 1;
    let mut tag = String::new();
    while j < chars.len() && chars[j] != '$' {
        let c = chars[j];
        if c.is_ascii_alphanumeric() || c == '_' {
            tag.push(c);
            j += 1;
        } else {
            return None;
        }
    }
    if j < chars.len() && chars[j] == '$' {
        Some((tag, j + 1))
    } else {
        None
    }
}

fn detect_backend(url: &str) -> Result<Backend, StoreError> {
    if url.starts_with("sqlite:") {
        Ok(Backend::Sqlite)
    } else if url.starts_with("postgres://") || url.starts_with("postgresql://") {
        Ok(Backend::Postgres)
    } else {
        Err(StoreError::Invalid(format!(
            "unsupported DATABASE_URL scheme (expected sqlite:// or postgres://): {url}"
        )))
    }
}

fn is_memory_sqlite(url: &str) -> bool {
    url.starts_with("sqlite:") && (url.contains(":memory:") || url.contains("mode=memory"))
}

fn normalize_url(url: &str) -> String {
    if url.starts_with("sqlite:")
        && !url.contains("mode=")
        && !url.contains(":memory:")
        && !url.contains("memory:")
    {
        let separator = if url.contains('?') { '&' } else { '?' };
        format!("{url}{separator}mode=rwc")
    } else {
        url.to_string()
    }
}

pub(crate) fn placeholders(count: usize) -> String {
    let mut out = String::with_capacity(count * 2);
    for index in 0..count {
        if index > 0 {
            out.push(',');
        }
        out.push('?');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalises_sqlite_url() {
        assert_eq!(
            normalize_url("sqlite://data/x.db"),
            "sqlite://data/x.db?mode=rwc"
        );
        assert_eq!(
            normalize_url("sqlite://data/x.db?mode=memory&cache=shared"),
            "sqlite://data/x.db?mode=memory&cache=shared"
        );
    }

    #[test]
    fn rewrites_placeholders_for_postgres() {
        assert_eq!(rewrite_placeholders("SELECT ? + ?"), "SELECT $1 + $2");
        assert_eq!(
            rewrite_placeholders("WHERE id = ? AND chat_id IN (?, ?)"),
            "WHERE id = $1 AND chat_id IN ($2, $3)"
        );
    }

    #[test]
    fn keeps_question_marks_in_literals_and_operators() {
        // String literals are not placeholders.
        assert_eq!(
            rewrite_placeholders("WHERE a = '?' AND b = ?"),
            "WHERE a = '?' AND b = $1"
        );
        assert_eq!(
            rewrite_placeholders("WHERE a = 'it''s ?' AND b = ?"),
            "WHERE a = 'it''s ?' AND b = $1"
        );
        // Dollar-quoted literals.
        assert_eq!(rewrite_placeholders("SELECT $$?$$, ?"), "SELECT $$?$$, $1");
        assert_eq!(
            rewrite_placeholders("SELECT $tag$?$tag$, ?"),
            "SELECT $tag$?$tag$, $1"
        );
        // PostgreSQL JSONB operators are not placeholders.
        assert_eq!(
            rewrite_placeholders("WHERE data ?| ARRAY['a'] AND x = ?"),
            "WHERE data ?| ARRAY['a'] AND x = $1"
        );
        assert_eq!(
            rewrite_placeholders("WHERE data ?& ARRAY['a'] AND x = ?"),
            "WHERE data ?& ARRAY['a'] AND x = $1"
        );
    }

    #[tokio::test]
    async fn messages_table_has_no_ciphertext_column() {
        use sqlx::Row;
        let store = Store::connect("sqlite::memory:", 1).await.unwrap();
        store.migrate().await.unwrap();
        let columns = sqlx::query("PRAGMA table_info(messages)")
            .fetch_all(&store.pool)
            .await
            .unwrap();
        let names: Vec<String> = columns
            .iter()
            .map(|row| row.get::<String, _>("name"))
            .collect();
        assert!(names.iter().any(|name| name == "id"));
        assert!(
            !names.iter().any(|name| name == "ciphertext"),
            "messages.ciphertext must be dropped by migration 0005; columns: {names:?}"
        );
    }
}
