//! Application-level administration (separate from chat roles).

use crate::auth::Admin;
use crate::convert::user_dto;
use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use messenger_api::{AdminUserQuery, SetAdminRequest, SuspendRequest, UserDto};
use messenger_domain::{MAX_ADMIN_LIST, clamp_limit};
use messenger_store::UserRow;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/admin/users", get(list_users))
        .route("/v1/admin/users/{id}", delete(delete_user))
        .route("/v1/admin/users/{id}/suspend", post(suspend))
        .route("/v1/admin/users/{id}/unsuspend", post(unsuspend))
        .route("/v1/admin/users/{id}/admin", put(set_admin))
}

async fn load_user(state: &AppState, id: i64) -> Result<UserRow> {
    state
        .store
        .user_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))
}

pub async fn list_users(
    State(state): State<AppState>,
    _admin: Admin,
    Query(query): Query<AdminUserQuery>,
) -> Result<Json<Vec<UserDto>>> {
    let limit = clamp_limit(query.limit, 50, MAX_ADMIN_LIST);
    let users = state
        .store
        .list_users(query.query.as_deref(), limit)
        .await?;
    let response = users
        .iter()
        .map(|user| {
            user_dto(
                user,
                user.id,
                Some(state.hub.is_online(user.id)),
                // Do not surface `updated_at` as `last_seen`; the admin view
                // does not need presence timestamps.
                None,
                false,
            )
        })
        .collect();
    Ok(Json(response))
}

pub async fn suspend(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Json(request): Json<SuspendRequest>,
) -> Result<StatusCode> {
    let user = load_user(&state, id).await?;
    if user.id == admin.0.user.id {
        return Err(AppError::BadRequest(
            "you cannot suspend yourself".to_string(),
        ));
    }
    let until = request.until.unwrap_or(i64::MAX);
    state.store.set_suspended(id, Some(until)).await?;
    state.store.revoke_all_sessions(id, None).await?;
    if state.hub.close_user(id, 1008, "account suspended") {
        crate::presence::announce(&state, id, false).await;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unsuspend(
    State(state): State<AppState>,
    _admin: Admin,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    load_user(&state, id).await?;
    state.store.set_suspended(id, None).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_admin(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
    Json(request): Json<SetAdminRequest>,
) -> Result<StatusCode> {
    load_user(&state, id).await?;
    if id == admin.0.user.id && !request.is_admin {
        return Err(AppError::BadRequest(
            "you cannot revoke your own admin rights".to_string(),
        ));
    }
    state.store.set_admin(id, request.is_admin).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn delete_user(
    State(state): State<AppState>,
    admin: Admin,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let user = load_user(&state, id).await?;
    if user.id == admin.0.user.id {
        return Err(AppError::BadRequest(
            "you cannot delete your own account here; use DELETE /v1/users/me".to_string(),
        ));
    }
    if state.store.owned_group_count(id).await? > 0 {
        return Err(AppError::Conflict(
            "the user still owns groups; transfer ownership first".to_string(),
        ));
    }
    state.store.soft_delete_user(id).await?;
    state.store.revoke_all_sessions(id, None).await?;
    if state.hub.close_user(id, 1008, "account deleted") {
        crate::presence::announce(&state, id, false).await;
    }
    Ok(StatusCode::NO_CONTENT)
}
