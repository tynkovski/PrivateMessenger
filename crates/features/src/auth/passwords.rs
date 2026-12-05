//! Argon2id password hashing. CPU-bound work runs on the blocking pool.

use crate::error::{AppError, Result};
use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};

fn hash_password(password: &str) -> Result<String> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|error| AppError::internal(format!("argon2 hash failed: {error}")))
}

pub(crate) async fn hash_password_async(password: String) -> Result<String> {
    tokio::task::spawn_blocking(move || hash_password(&password))
        .await
        .map_err(|error| AppError::internal(format!("password task failed: {error}")))?
}

static DUMMY_HASH: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Hash used to keep failed-login timing close to the success path.
pub(super) async fn dummy_password_hash() -> &'static str {
    if let Some(hash) = DUMMY_HASH.get() {
        return hash.as_str();
    }
    let hash = hash_password_async("dummy-password".to_string())
        .await
        .unwrap_or_default();
    let _ = DUMMY_HASH.set(hash);
    DUMMY_HASH.get().map(String::as_str).unwrap_or("")
}

fn verify_password(password: &str, hash: &str) -> bool {
    PasswordHash::new(hash)
        .map(|parsed| {
            Argon2::default()
                .verify_password(password.as_bytes(), &parsed)
                .is_ok()
        })
        .unwrap_or(false)
}

pub(super) async fn verify_password_async(password: String, hash: String) -> bool {
    tokio::task::spawn_blocking(move || verify_password(&password, &hash))
        .await
        .unwrap_or(false)
}
