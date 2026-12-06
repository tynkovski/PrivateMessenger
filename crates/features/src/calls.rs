//! TURN credentials for calls (coturn REST auth).

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use hmac::{Hmac, Mac};
use messenger_api::TurnCredentialsDto;
use messenger_domain::now_ms;
use sha1::Sha1;

pub fn routes() -> Router<AppState> {
    Router::new().route("/v1/calls/turn-credentials", get(turn_credentials))
}

/// Builds coturn REST credentials for a user. Shared by the call endpoint and
/// guild voice-channel joins.
pub(crate) fn turn_credentials_for(
    settings: &crate::settings::Settings,
    user_id: i64,
) -> Result<TurnCredentialsDto> {
    let secret = settings
        .turn_secret
        .as_deref()
        .filter(|value| !value.is_empty())
        .ok_or_else(|| AppError::Unavailable("TURN is not configured".to_string()))?;
    if settings.turn_urls.is_empty() {
        return Err(AppError::Unavailable("TURN is not configured".to_string()));
    }
    let ttl = settings.turn_ttl.max(60);
    let expiry = now_ms() / 1000 + ttl;
    let username = format!("{expiry}:{user_id}");
    let mut mac = Hmac::<Sha1>::new_from_slice(secret.as_bytes())
        .map_err(|error| AppError::internal(format!("invalid TURN secret: {error}")))?;
    mac.update(username.as_bytes());
    let credential = STANDARD.encode(mac.finalize().into_bytes());
    Ok(TurnCredentialsDto {
        urls: settings.turn_urls.clone(),
        username,
        credential,
        ttl,
    })
}

pub async fn turn_credentials(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<TurnCredentialsDto>> {
    Ok(Json(turn_credentials_for(&state.settings, auth.user.id)?))
}
