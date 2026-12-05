//! `Auth` / `Admin` extractors backed by the session table.

use super::tokens::decode_access;
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::extract::FromRequestParts;
use axum::http::HeaderMap;
use axum::http::header::AUTHORIZATION;
use axum::http::request::Parts;
use messenger_domain::now_ms;
use messenger_store::{SessionAuthRow, UserRow};

#[derive(Debug, Clone)]
pub struct Auth {
    pub user: UserRow,
    pub session: SessionAuthRow,
    pub device_pk: i64,
    pub device_external_id: String,
}

/// Wraps `Auth` and additionally requires the application admin flag.
#[derive(Debug, Clone)]
pub struct Admin(pub Auth);

pub async fn authenticate_token(state: &AppState, token: &str) -> Result<Auth> {
    let claims = decode_access(&state.settings, token)?;
    let auth = authenticate_session(state, claims.sid, claims.did).await?;
    if auth.user.id != claims.sub {
        return Err(AppError::Unauthorized(
            "token does not match session".to_string(),
        ));
    }
    Ok(auth)
}

/// Re-validates a session and its device independent of the access token.
/// Used when consuming a one-time WebSocket ticket.
pub async fn authenticate_session(
    state: &AppState,
    session_id: i64,
    device_pk: i64,
) -> Result<Auth> {
    let session = state
        .store
        .session_by_id(session_id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("session not found".to_string()))?;
    if session.device_pk != device_pk {
        return Err(AppError::Unauthorized(
            "token does not match session".to_string(),
        ));
    }
    let now = now_ms();
    if session.revoked_at.is_some() {
        return Err(AppError::Unauthorized("session revoked".to_string()));
    }
    if session.expires_at <= now {
        return Err(AppError::Unauthorized("session expired".to_string()));
    }
    let user = state
        .store
        .user_by_id(session.user_id)
        .await?
        .ok_or_else(|| AppError::Unauthorized("user not found".to_string()))?;
    if user.is_deleted() {
        return Err(AppError::Unauthorized("account deleted".to_string()));
    }
    if user.is_suspended(now) {
        return Err(AppError::Forbidden("account is suspended".to_string()));
    }
    Ok(Auth {
        device_pk: session.device_pk,
        device_external_id: session.device_external_id.clone(),
        user,
        session,
    })
}

pub fn token_from_headers(headers: &HeaderMap) -> Option<String> {
    let value = headers.get(AUTHORIZATION)?.to_str().ok()?;
    let token = value
        .strip_prefix("Bearer ")
        .or_else(|| value.strip_prefix("bearer "))?;
    Some(token.trim().to_string())
}

impl FromRequestParts<AppState> for Auth {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let token = token_from_headers(&parts.headers)
            .ok_or_else(|| AppError::Unauthorized("missing bearer token".to_string()))?;
        authenticate_token(state, &token).await
    }
}

impl FromRequestParts<AppState> for Admin {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self> {
        let auth = Auth::from_request_parts(parts, state).await?;
        if !auth.user.is_admin() {
            return Err(AppError::Forbidden(
                "administrator access required".to_string(),
            ));
        }
        Ok(Admin(auth))
    }
}
