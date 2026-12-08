//! Registration, login, token refresh and session management.

use super::extractors::Auth;
use super::passwords::{dummy_password_hash, hash_password_async, verify_password_async};
use super::tokens::{hash_token, random_token, sign_access};
use crate::convert::me_dto;
use crate::error::{AppError, Result};
use crate::ratelimit::ClientIp;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post};
use axum::{Json, Router};
use messenger_api::{
    AuthResponse, LoginRequest, RefreshRequest, RegisterRequest, RevokeAllQuery, SessionDto,
};
use messenger_domain::{
    MAX_DEVICE_ID_LEN, MAX_DEVICE_NAME_CHARS, normalize_username, now_ms, validate_display_name,
    validate_password,
};
use messenger_store::UserRow;
use std::net::IpAddr;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/auth/register", post(register))
        .route("/v1/auth/login", post(login))
        .route("/v1/auth/refresh", post(refresh))
        .route("/v1/auth/logout", post(logout))
        .route("/v1/auth/sessions", get(list_sessions))
        .route("/v1/auth/sessions/revoke-all", post(revoke_all))
        .route("/v1/auth/sessions/{id}", delete(revoke_session))
}

/// Drops push tokens of devices that no longer have an active session, so a
/// revoked/lost device stops receiving notifications.
async fn prune_push_tokens(state: &AppState, user_id: i64) {
    if let Err(error) = state.store.delete_orphaned_push_tokens(user_id).await {
        tracing::warn!(%error, user_id, "cannot prune push tokens");
    }
}

fn check_auth_rate(state: &AppState, ip: Option<IpAddr>) -> Result<()> {
    let key = format!(
        "auth:{}",
        ip.map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    );
    if !state.limiter.check(
        &key,
        state.settings.rate_auth_per_5min,
        Duration::from_secs(300),
    ) {
        return Err(AppError::TooManyRequests(
            "too many authentication attempts, try again later".to_string(),
        ));
    }
    Ok(())
}

/// Per-account bucket, so distributed guessing against one username from many
/// IPs is still bounded (the IP bucket alone does not catch that).
fn check_auth_account_rate(state: &AppState, account: &str) -> Result<()> {
    let key = format!("auth-acct:{account}");
    if !state.limiter.check(
        &key,
        state.settings.rate_auth_account_per_5min,
        Duration::from_secs(300),
    ) {
        return Err(AppError::TooManyRequests(
            "too many authentication attempts, try again later".to_string(),
        ));
    }
    Ok(())
}

fn resolve_device(device_id: Option<String>, device_name: Option<String>) -> (String, String) {
    let device_id = device_id
        .and_then(|value| {
            let value = value.trim().to_string();
            if value.is_empty() || value.len() > MAX_DEVICE_ID_LEN {
                None
            } else {
                Some(value)
            }
        })
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let device_name = device_name
        .and_then(|value| {
            let value = value.trim().to_string();
            if value.is_empty() || value.chars().count() > MAX_DEVICE_NAME_CHARS {
                None
            } else {
                Some(value)
            }
        })
        .unwrap_or_else(|| "device".to_string());
    (device_id, device_name)
}

async fn issue_session(
    state: &AppState,
    user: &UserRow,
    device_pk: i64,
    device_external: &str,
) -> Result<AuthResponse> {
    let refresh_token = random_token();
    let expires_at = now_ms() + state.settings.refresh_ttl * 1000;
    let session_id = state
        .store
        .create_session(user.id, device_pk, &hash_token(&refresh_token), expires_at)
        .await?;
    let access_token = sign_access(&state.settings, user.id, session_id, device_pk)?;
    Ok(AuthResponse {
        access_token,
        refresh_token,
        token_type: "Bearer".to_string(),
        expires_in: state.settings.access_ttl,
        device_id: device_external.to_string(),
        user: me_dto(user, device_external, true),
    })
}

async fn register(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(request): Json<RegisterRequest>,
) -> Result<Json<AuthResponse>> {
    check_auth_rate(&state, ip)?;
    let (username, username_lower) =
        normalize_username(&request.username).map_err(AppError::BadRequest)?;
    validate_password(&request.password).map_err(AppError::BadRequest)?;
    let display_name = request.display_name.unwrap_or_else(|| username.clone());
    validate_display_name(&display_name).map_err(AppError::BadRequest)?;
    check_auth_account_rate(&state, &username_lower)?;

    // Admin usernames are reserved. They are provisioned through
    // `bootstrap_admin` (DEFAULT_ADMIN_*) or promoted by an existing admin,
    // never by whoever happens to register the name first.
    if state
        .settings
        .admin_usernames
        .iter()
        .any(|name| name == &username_lower)
    {
        return Err(AppError::Conflict("username is unavailable".to_string()));
    }

    if state.store.user_by_login(&username_lower).await?.is_some() {
        return Err(AppError::Conflict("username is unavailable".to_string()));
    }

    let password_hash = hash_password_async(request.password).await?;
    let user_id = state
        .store
        .create_user(
            &username,
            &username_lower,
            &password_hash,
            &display_name,
            false,
        )
        .await?;
    let user = state
        .store
        .user_by_id(user_id)
        .await?
        .ok_or_else(|| AppError::internal("user missing right after creation"))?;

    let (device_external, device_name) = resolve_device(request.device_id, request.device_name);
    let device_pk = state
        .store
        .upsert_device(user_id, &device_external, &device_name)
        .await?;
    let response = issue_session(&state, &user, device_pk, &device_external).await?;
    Ok(Json(response))
}

async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(request): Json<LoginRequest>,
) -> Result<Json<AuthResponse>> {
    check_auth_rate(&state, ip)?;
    let (_, username_lower) = normalize_username(&request.username)
        .map_err(|_| AppError::Unauthorized("invalid username or password".to_string()))?;
    check_auth_account_rate(&state, &username_lower)?;
    let user = match state.store.user_by_login(&username_lower).await? {
        Some(user) => user,
        None => {
            // Equalise timing with the "user exists" path.
            let dummy = dummy_password_hash().await.to_string();
            let _ = verify_password_async(request.password, dummy).await;
            return Err(AppError::Unauthorized(
                "invalid username or password".to_string(),
            ));
        }
    };
    if user.is_deleted() {
        return Err(AppError::Unauthorized(
            "invalid username or password".to_string(),
        ));
    }
    if !verify_password_async(request.password, user.password_hash.clone()).await {
        return Err(AppError::Unauthorized(
            "invalid username or password".to_string(),
        ));
    }
    if user.is_suspended(now_ms()) {
        return Err(AppError::Forbidden("account is suspended".to_string()));
    }

    let (device_external, device_name) = resolve_device(request.device_id, request.device_name);
    let device_pk = state
        .store
        .upsert_device(user.id, &device_external, &device_name)
        .await?;
    let response = issue_session(&state, &user, device_pk, &device_external).await?;
    Ok(Json(response))
}

async fn refresh(
    State(state): State<AppState>,
    Json(request): Json<RefreshRequest>,
) -> Result<Json<AuthResponse>> {
    let refresh_hash = hash_token(&request.refresh_token);
    let session = match state.store.session_by_refresh_hash(&refresh_hash).await? {
        Some(session) => session,
        None => {
            // The presented token is not current. If it is a token we rotated
            // away from, someone is replaying it: revoke the whole session.
            if let Some(session) = state
                .store
                .session_by_prev_refresh_hash(&refresh_hash)
                .await?
            {
                state
                    .store
                    .revoke_session(session.user_id, session.id)
                    .await?;
                prune_push_tokens(&state, session.user_id).await;
                let offline =
                    state
                        .hub
                        .close_session(session.id, 1001, "refresh token reuse detected");
                crate::presence::announce_offline(&state, offline).await;
                tracing::warn!(
                    session_id = session.id,
                    user_id = session.user_id,
                    "refresh token reuse detected; session revoked"
                );
            }
            return Err(AppError::Unauthorized("invalid refresh token".to_string()));
        }
    };
    let now = now_ms();
    if session.revoked_at.is_some() || session.expires_at <= now {
        return Err(AppError::Unauthorized(
            "refresh token expired or revoked".to_string(),
        ));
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

    let new_refresh = random_token();
    let expires_at = now + state.settings.refresh_ttl * 1000;
    let rotated = state
        .store
        .rotate_session(
            session.id,
            &refresh_hash,
            &hash_token(&new_refresh),
            expires_at,
        )
        .await?;
    if !rotated {
        // Another request rotated this token between our lookup and the write.
        // Treat it as reuse: revoke the session and drop its live sockets.
        state
            .store
            .revoke_session(session.user_id, session.id)
            .await?;
        prune_push_tokens(&state, session.user_id).await;
        let offline = state
            .hub
            .close_session(session.id, 1001, "refresh token reuse detected");
        crate::presence::announce_offline(&state, offline).await;
        tracing::warn!(
            session_id = session.id,
            user_id = session.user_id,
            "concurrent refresh token use detected; session revoked"
        );
        return Err(AppError::Unauthorized("invalid refresh token".to_string()));
    }
    let access_token = sign_access(&state.settings, user.id, session.id, session.device_pk)?;

    Ok(Json(AuthResponse {
        access_token,
        refresh_token: new_refresh,
        token_type: "Bearer".to_string(),
        expires_in: state.settings.access_ttl,
        device_id: session.device_external_id.clone(),
        user: me_dto(&user, &session.device_external_id, true),
    }))
}

async fn logout(State(state): State<AppState>, auth: Auth) -> Result<StatusCode> {
    state
        .store
        .revoke_session(auth.user.id, auth.session.id)
        .await?;
    prune_push_tokens(&state, auth.user.id).await;
    let offline = state.hub.close_session(auth.session.id, 1000, "logged out");
    crate::presence::announce_offline(&state, offline).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn list_sessions(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<SessionDto>>> {
    let sessions = state.store.list_sessions(auth.user.id).await?;
    let response = sessions
        .into_iter()
        .map(|session| SessionDto {
            current: session.id == auth.session.id,
            id: session.id,
            device_id: session.device_id,
            device_name: session.device_name,
            created_at: session.created_at,
            last_seen: session.last_seen,
            expires_at: session.expires_at,
        })
        .collect();
    Ok(Json(response))
}

async fn revoke_session(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    state.store.revoke_session(auth.user.id, id).await?;
    prune_push_tokens(&state, auth.user.id).await;
    let offline = state.hub.close_session(id, 1000, "session revoked");
    crate::presence::announce_offline(&state, offline).await;
    Ok(StatusCode::NO_CONTENT)
}

async fn revoke_all(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<RevokeAllQuery>,
) -> Result<StatusCode> {
    let keep_current = query.keep_current.unwrap_or(true);
    let except = if keep_current {
        Some(auth.session.id)
    } else {
        None
    };
    state
        .store
        .revoke_all_sessions(auth.user.id, except)
        .await?;
    prune_push_tokens(&state, auth.user.id).await;
    if keep_current {
        if state
            .hub
            .close_user_except_session(auth.user.id, auth.session.id)
        {
            crate::presence::announce(&state, auth.user.id, false).await;
        }
    } else if state.hub.close_user(auth.user.id, 1000, "sessions revoked") {
        crate::presence::announce(&state, auth.user.id, false).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
