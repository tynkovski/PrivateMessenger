//! Profiles, privacy flags, blocks, search and account deletion.

use crate::auth::Auth;
use crate::convert::{me_dto, user_dto};
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use messenger_api::{
    BlockedUserDto, MeDto, MyDeviceDto, PrivacyRequest, RegisterPushTokenRequest, SearchQuery,
    UpdateMeRequest, UserDto,
};
use messenger_domain::{
    DEFAULT_SEARCH_RESULTS, MAX_SEARCH_RESULTS, clamp_limit, now_ms, validate_bio,
    validate_display_name, validate_search_query,
};
use messenger_store::UserRow;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/users/me", get(me).patch(update_me).delete(delete_me))
        .route("/v1/users/me/privacy", put(update_privacy))
        .route("/v1/me/devices", get(my_devices))
        .route("/v1/me/devices/{device_id}", delete(delete_device))
        .route(
            "/v1/me/push-token",
            put(register_push_token).delete(unregister_push_token),
        )
        .route("/v1/users/search", get(search))
        .route("/v1/users/blocks", get(list_blocks))
        .route("/v1/users/{id}", get(get_user))
        .route(
            "/v1/users/{id}/block",
            post(block_user).delete(unblock_user),
        )
}

async fn reload(state: &AppState, user_id: i64) -> Result<UserRow> {
    state
        .store
        .user_by_id(user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))
}

pub async fn me(auth: Auth) -> Result<Json<MeDto>> {
    Ok(Json(me_dto(&auth.user, &auth.device_external_id, true)))
}

/// Lists all of the caller's devices (including ones without published keys),
/// flagging the session's current device. Clients use this to fan out
/// self-envelopes to their own other devices for multi-device sync.
pub async fn my_devices(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<MyDeviceDto>>> {
    state.check_rate(
        &format!("devices:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let rows = state.store.devices_for_user(auth.user.id).await?;
    let devices = rows
        .into_iter()
        .map(|row| MyDeviceDto {
            device_id: row.device_id,
            name: row.name,
            created_at: row.created_at,
            last_seen: row.last_seen,
            current: row.device_pk == auth.device_pk,
            has_keys: row.has_keys != 0,
        })
        .collect();
    Ok(Json(devices))
}

/// Removes one of the caller's non-current devices and all of its session/key
/// material (keys, prekeys, sender keys, acks, envelopes, sealed messages).
/// To end the current device, use logout instead.
pub async fn delete_device(
    State(state): State<AppState>,
    auth: Auth,
    Path(device_id): Path<String>,
) -> Result<StatusCode> {
    state.check_rate(
        &format!("e2ee:write:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let device_pk = state
        .store
        .device_pk(auth.user.id, &device_id)
        .await?
        .ok_or_else(|| AppError::NotFound("device not found".to_string()))?;
    if device_pk == auth.device_pk {
        return Err(AppError::BadRequest(
            "cannot delete the current device; log out instead".to_string(),
        ));
    }
    if !state.store.delete_device(auth.user.id, device_pk).await? {
        return Err(AppError::NotFound("device not found".to_string()));
    }
    if state
        .hub
        .close_device(auth.user.id, device_pk, 1000, "device removed")
    {
        crate::presence::announce(&state, auth.user.id, false).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

/// Binds a push token/topic to the device behind the current session.
pub async fn register_push_token(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<RegisterPushTokenRequest>,
) -> Result<StatusCode> {
    state.check_rate(
        &format!("push-token:{}", auth.user.id),
        state.settings.rate_push_token_per_min,
        Duration::from_secs(60),
    )?;
    if !state.push.is_enabled() {
        return Err(AppError::Unavailable(
            "push notifications are disabled".to_string(),
        ));
    }
    let (provider, token) = state
        .push
        .validate_registration(request.provider.as_deref(), &request.token)
        .map_err(AppError::BadRequest)?;
    state
        .store
        .upsert_push_token(auth.user.id, auth.device_pk, &provider, &token)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Stops push delivery to the current device.
pub async fn unregister_push_token(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<StatusCode> {
    state.check_rate(
        &format!("push-token:{}", auth.user.id),
        state.settings.rate_push_token_per_min,
        Duration::from_secs(60),
    )?;
    state
        .store
        .delete_push_token(auth.user.id, auth.device_pk)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn update_me(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<UpdateMeRequest>,
) -> Result<Json<MeDto>> {
    if let Some(display_name) = &request.display_name {
        validate_display_name(display_name).map_err(AppError::BadRequest)?;
    }
    if let Some(bio) = &request.bio {
        validate_bio(bio).map_err(AppError::BadRequest)?;
    }
    state
        .store
        .update_profile(
            auth.user.id,
            request.display_name.as_deref(),
            request.bio.as_deref(),
        )
        .await?;

    if request.clear_avatar == Some(true) {
        state.store.set_avatar(auth.user.id, None).await?;
    } else if let Some(file_id) = request.avatar_id {
        let file = state
            .store
            .file_by_id(file_id)
            .await?
            .ok_or_else(|| AppError::NotFound("avatar not found".to_string()))?;
        if file.owner_id != auth.user.id || file.kind != "avatar" {
            return Err(AppError::Forbidden(
                "you can only use your own avatars".to_string(),
            ));
        }
        state.store.set_avatar(auth.user.id, Some(file_id)).await?;
    }

    let user = reload(&state, auth.user.id).await?;
    Ok(Json(me_dto(&user, &auth.device_external_id, true)))
}

pub async fn update_privacy(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<PrivacyRequest>,
) -> Result<Json<MeDto>> {
    state
        .store
        .update_privacy(
            auth.user.id,
            request.avatar,
            request.bio,
            request.presence,
            request.last_seen,
            request.read_receipts,
            request.search,
        )
        .await?;
    let user = reload(&state, auth.user.id).await?;
    Ok(Json(me_dto(&user, &auth.device_external_id, true)))
}

pub async fn delete_me(State(state): State<AppState>, auth: Auth) -> Result<StatusCode> {
    if state.store.owned_group_count(auth.user.id).await? > 0 {
        return Err(AppError::Conflict(
            "transfer ownership of your groups before deleting the account".to_string(),
        ));
    }
    state.store.soft_delete_user(auth.user.id).await?;
    state.store.revoke_all_sessions(auth.user.id, None).await?;
    if state.hub.close_user(auth.user.id, 1000, "account deleted") {
        crate::presence::announce(&state, auth.user.id, false).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_user(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<UserDto>> {
    if id == auth.user.id {
        return Ok(Json(user_dto(
            &auth.user,
            auth.user.id,
            Some(true),
            Some(now_ms()),
            false,
        )));
    }
    let user = reload(&state, id).await?;
    let blocked = state.store.block_exists(auth.user.id, id).await?;
    let online = state.hub.is_online(id);
    let last_seen = state.store.last_seen(id).await?;
    Ok(Json(user_dto(
        &user,
        auth.user.id,
        Some(online),
        last_seen,
        blocked,
    )))
}

pub async fn search(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<SearchQuery>,
) -> Result<Json<Vec<UserDto>>> {
    let term = query.q.trim();
    validate_search_query(term).map_err(AppError::BadRequest)?;
    let limit = clamp_limit(query.limit, DEFAULT_SEARCH_RESULTS, MAX_SEARCH_RESULTS);
    let users = state.store.search_users(term, limit, auth.user.id).await?;
    let response = users
        .iter()
        .map(|user| {
            user_dto(
                user,
                auth.user.id,
                Some(state.hub.is_online(user.id)),
                None,
                false,
            )
        })
        .collect();
    Ok(Json(response))
}

pub async fn list_blocks(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<Vec<BlockedUserDto>>> {
    let users = state.store.blocked_users(auth.user.id).await?;
    let response = users
        .into_iter()
        .map(|row| BlockedUserDto {
            user_id: row.user_id,
            username: row.username,
            display_name: row.display_name,
            blocked_at: row.created_at,
        })
        .collect();
    Ok(Json(response))
}

pub async fn block_user(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    if id == auth.user.id {
        return Err(AppError::BadRequest(
            "you cannot block yourself".to_string(),
        ));
    }
    reload(&state, id).await?;
    state.store.block(auth.user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unblock_user(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    state.store.unblock(auth.user.id, id).await?;
    Ok(StatusCode::NO_CONTENT)
}
