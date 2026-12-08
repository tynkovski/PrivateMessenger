//! Domain services and HTTP adapters.

pub mod auth;
pub mod calls;
pub mod chats;
pub mod convert;
pub mod e2ee;
pub mod error;
pub mod events;
pub mod files;
pub mod guilds;
pub mod messages;
pub mod meta;
pub mod moderation;
pub mod presence;
pub mod push;
pub mod ratelimit;
pub mod reactions;
pub mod render;
pub mod router;
pub mod sealed;
pub mod settings;
pub mod state;
pub mod users;
pub mod ws;

pub use error::{AppError, Result};
pub use router::build;
pub use settings::{PushProvider, Settings};
pub use state::AppState;

use messenger_domain::{normalize_username, validate_password};

/// Creates the bootstrap administrator from `DEFAULT_ADMIN_USERNAME` /
/// `DEFAULT_ADMIN_PASSWORD` if configured and not present yet.
pub async fn bootstrap_admin(state: &AppState) -> Result<()> {
    let (Some(raw_username), Some(password)) = (
        state.settings.default_admin_username.as_deref(),
        state.settings.default_admin_password.as_deref(),
    ) else {
        return Ok(());
    };
    let (username, username_lower) = normalize_username(raw_username)
        .map_err(|error| AppError::BadRequest(format!("DEFAULT_ADMIN_USERNAME: {error}")))?;
    validate_password(password)
        .map_err(|error| AppError::BadRequest(format!("DEFAULT_ADMIN_PASSWORD: {error}")))?;

    if let Some(user) = state.store.user_by_login(&username_lower).await? {
        // Never silently upgrade an existing account: the username may have been
        // re-registered by someone else. Promotion requires an explicit opt-in.
        if user.is_admin() {
            return Ok(());
        }
        if state.settings.bootstrap_force_promote {
            tracing::warn!(
                username = %user.username,
                "BOOTSTRAP_FORCE_PROMOTE is set; promoting an existing user to admin"
            );
            state.store.set_admin(user.id, true).await?;
        } else {
            tracing::warn!(
                username = %user.username,
                "bootstrap admin skipped: user already exists and is not an admin \
                 (set BOOTSTRAP_FORCE_PROMOTE=true to override)"
            );
        }
        return Ok(());
    }

    let password = password.to_string();
    let hash = auth::hash_password_async(password).await?;
    let user_id = state
        .store
        .create_user(&username, &username_lower, &hash, &username, true)
        .await?;
    tracing::info!(user_id, username = %username, "bootstrap admin created");
    Ok(())
}
