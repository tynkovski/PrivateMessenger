//! Chat lifecycle, membership and role management.

use crate::auth::Auth;
use crate::convert::{chat_detail_dto, chat_list_dto, member_dto};
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_chat};
use crate::render::{render_last_message, render_messages};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use messenger_api::{
    AddMemberRequest, ChatDetailDto, ChatDto, CreateChatRequest, ListChatsQuery, MemberDto,
    SetRoleRequest, TransferOwnershipRequest, UpdateChatRequest,
};
use messenger_domain::{
    ChatKind, ChatRole, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, clamp_limit, validate_chat_title,
};
use messenger_store::{ChatRow, MemberOnlyRow};
use std::collections::HashMap;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/chats", get(list).post(create))
        .route(
            "/v1/chats/{id}",
            get(detail).patch(update).delete(delete_chat),
        )
        .route("/v1/chats/{id}/members", get(members).post(add_member))
        .route("/v1/chats/{id}/members/{user_id}", delete(remove_member))
        .route("/v1/chats/{id}/members/{user_id}/role", put(set_role))
        .route("/v1/chats/{id}/leave", post(leave))
        .route("/v1/chats/{id}/transfer", post(transfer))
}

pub(crate) async fn load_chat(state: &AppState, chat_id: i64) -> Result<ChatRow> {
    state
        .store
        .chat_by_id(chat_id)
        .await?
        .filter(|chat| !chat.is_deleted())
        .ok_or_else(|| AppError::NotFound("chat not found".to_string()))
}

pub(crate) async fn require_member(
    state: &AppState,
    chat_id: i64,
    user_id: i64,
) -> Result<MemberOnlyRow> {
    load_chat(state, chat_id).await?;
    state
        .store
        .member(chat_id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("chat not found".to_string()))
}

fn history_since(chat: &ChatRow, member: &MemberOnlyRow) -> Option<i64> {
    if chat.kind() == ChatKind::Group {
        Some(member.joined_at)
    } else {
        None
    }
}

async fn detail_for(
    state: &AppState,
    chat: &ChatRow,
    viewer: i64,
    role: ChatRole,
    since: Option<i64>,
    device_pk: i64,
) -> Result<ChatDetailDto> {
    let member_rows = state.store.members(chat.id).await?;
    let member_count = member_rows.len() as i64;
    let members = member_rows
        .iter()
        .map(|member| member_dto(member, viewer, state.hub.is_online(member.user_id)))
        .collect();
    let last_message = render_last_message(state, chat.id, since, device_pk).await?;
    Ok(chat_detail_dto(
        chat,
        role,
        member_count,
        last_message,
        members,
    ))
}

pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<CreateChatRequest>,
) -> Result<(StatusCode, Json<ChatDetailDto>)> {
    state.check_rate(
        &format!("chat-create:{}", auth.user.id),
        state.settings.rate_chat_create_per_hour,
        Duration::from_secs(3600),
    )?;
    let mut member_ids = request.member_ids;
    member_ids.sort_unstable();
    member_ids.dedup();
    member_ids.retain(|id| *id != auth.user.id);

    let title = match request.kind {
        ChatKind::Direct => {
            if member_ids.len() != 1 {
                return Err(AppError::BadRequest(
                    "a direct chat needs exactly one other member".to_string(),
                ));
            }
            let target = state
                .store
                .user_by_id(member_ids[0])
                .await?
                .filter(|user| !user.is_deleted())
                .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
            if state
                .store
                .is_blocked_either(auth.user.id, target.id)
                .await?
            {
                return Err(AppError::Forbidden(
                    "cannot start a chat with this user".to_string(),
                ));
            }
            String::new()
        }
        ChatKind::Group => {
            let title = request.title.unwrap_or_default().trim().to_string();
            validate_chat_title(&title, true).map_err(AppError::BadRequest)?;
            if member_ids.len() as i64 + 1 > state.settings.max_group_members {
                return Err(AppError::BadRequest(format!(
                    "a group can have at most {} members",
                    state.settings.max_group_members
                )));
            }
            for id in &member_ids {
                state
                    .store
                    .user_by_id(*id)
                    .await?
                    .filter(|user| !user.is_deleted())
                    .ok_or_else(|| AppError::NotFound(format!("user {id} not found")))?;
                // Blocking prevents adding the user to a group, mirroring the
                // direct-chat and add-member paths.
                if state.store.is_blocked_either(auth.user.id, *id).await? {
                    return Err(AppError::Forbidden(format!(
                        "cannot add user {id} to a group"
                    )));
                }
            }
            title
        }
    };

    let chat_id = state
        .store
        .create_chat(request.kind.as_str(), &title, auth.user.id, &member_ids)
        .await?;
    let chat = load_chat(&state, chat_id).await?;
    let response = detail_for(
        &state,
        &chat,
        auth.user.id,
        ChatRole::Owner,
        None,
        auth.device_pk,
    )
    .await?;
    broadcast_chat(
        &state,
        chat_id,
        events::chat_created(chat.id, &chat.kind, &chat.title, chat.owner_id),
    )
    .await?;
    Ok((StatusCode::CREATED, Json(response)))
}

pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<ListChatsQuery>,
) -> Result<Json<Vec<ChatDto>>> {
    let limit = clamp_limit(query.limit, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE);
    let before_ts = query.before_ts.unwrap_or(i64::MAX);
    let before_id = query.before_id.unwrap_or(i64::MAX);
    let rows = state
        .store
        .list_chats(auth.user.id, limit, before_ts, before_id)
        .await?;
    let ids: Vec<i64> = rows.iter().map(|row| row.id).collect();
    let last_rows = state
        .store
        .last_messages_for_chats(&ids, auth.user.id, auth.device_pk)
        .await?;
    let mut last_by_chat: HashMap<i64, _> = HashMap::new();
    for message in render_messages(&state, last_rows, auth.device_pk).await? {
        last_by_chat.insert(message.chat_id, message);
    }
    let response = rows
        .iter()
        .map(|row| chat_list_dto(row, last_by_chat.remove(&row.id)))
        .collect();
    Ok(Json(response))
}

pub async fn detail(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<ChatDetailDto>> {
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    let since = history_since(&chat, &member);
    Ok(Json(
        detail_for(
            &state,
            &chat,
            auth.user.id,
            member.role(),
            since,
            auth.device_pk,
        )
        .await?,
    ))
}

pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<UpdateChatRequest>,
) -> Result<Json<ChatDetailDto>> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "only the owner or an admin can edit this chat".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;

    if let Some(title) = &request.title {
        let title = title.trim();
        validate_chat_title(title, chat.kind() == ChatKind::Group).map_err(AppError::BadRequest)?;
        state.store.set_chat_title(id, title).await?;
    }

    if request.clear_avatar == Some(true) {
        state.store.set_chat_avatar(id, None).await?;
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
        state.store.set_chat_avatar(id, Some(file_id)).await?;
    }

    let chat = load_chat(&state, id).await?;
    broadcast_chat(
        &state,
        id,
        events::chat_updated(id, &chat.title, chat.avatar_id),
    )
    .await?;
    let member = require_member(&state, id, auth.user.id).await?;
    let since = history_since(&chat, &member);
    Ok(Json(
        detail_for(
            &state,
            &chat,
            auth.user.id,
            member.role(),
            since,
            auth.device_pk,
        )
        .await?,
    ))
}

pub async fn delete_chat(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    if chat.kind() == ChatKind::Group && !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can delete a group".to_string(),
        ));
    }
    let members = state.store.member_ids(id).await?;
    state.store.delete_chat_with_members(id).await?;
    state.hub.broadcast(&members, &events::chat_deleted(id));
    Ok(StatusCode::NO_CONTENT)
}

pub async fn members(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<Vec<MemberDto>>> {
    require_member(&state, id, auth.user.id).await?;
    let rows = state.store.members(id).await?;
    let response = rows
        .iter()
        .map(|member| member_dto(member, auth.user.id, state.hub.is_online(member.user_id)))
        .collect();
    Ok(Json(response))
}

pub async fn add_member(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<AddMemberRequest>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().can_add_members() {
        return Err(AppError::Forbidden(
            "you cannot add members to this chat".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats cannot gain members; create a new direct chat".to_string(),
        ));
    }
    state
        .store
        .user_by_id(request.user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
    if state.store.member(id, request.user_id).await?.is_some() {
        return Err(AppError::Conflict("user is already a member".to_string()));
    }
    if state
        .store
        .is_blocked_either(auth.user.id, request.user_id)
        .await?
    {
        return Err(AppError::Forbidden("cannot add this user".to_string()));
    }
    if state.store.member_count(id).await? >= state.settings.max_group_members {
        return Err(AppError::Conflict(format!(
            "a group can have at most {} members",
            state.settings.max_group_members
        )));
    }
    state
        .store
        .add_member(id, request.user_id, ChatRole::Member)
        .await?;
    if let Some(added) = state
        .store
        .members(id)
        .await?
        .into_iter()
        .find(|row| row.user_id == request.user_id)
    {
        // A single frame is broadcast to everyone; a viewer id of 0 is never
        // the member, so privacy-suppressed fields stay hidden.
        let added = member_dto(&added, 0, state.hub.is_online(added.user_id));
        broadcast_chat(&state, id, events::chat_member_added(id, &added)).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn remove_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().can_remove_members() {
        return Err(AppError::Forbidden(
            "you cannot remove members from this chat".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "use leave to exit a direct chat".to_string(),
        ));
    }
    if user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "use leave to leave the chat".to_string(),
        ));
    }
    if user_id == chat.owner_id {
        return Err(AppError::Forbidden(
            "the owner cannot be removed".to_string(),
        ));
    }
    let target = state
        .store
        .member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    if member.role() == ChatRole::Admin && target.role() >= ChatRole::Admin {
        return Err(AppError::Forbidden(
            "only the owner can remove an admin".to_string(),
        ));
    }
    state.store.remove_member(id, user_id).await?;
    broadcast_chat(&state, id, events::chat_member_removed(id, user_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn leave(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    let members = state.store.member_ids(id).await?;
    if chat.kind() == ChatKind::Direct {
        state.store.delete_chat_with_members(id).await?;
        state.hub.broadcast(&members, &events::chat_deleted(id));
    } else {
        if member.role().is_owner() {
            return Err(AppError::Conflict(
                "transfer ownership before leaving the group".to_string(),
            ));
        }
        state.store.remove_member(id, auth.user.id).await?;
        state
            .hub
            .broadcast(&members, &events::chat_member_removed(id, auth.user.id));
    }
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
    Json(request): Json<SetRoleRequest>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can change roles".to_string(),
        ));
    }
    if user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "you cannot change your own role".to_string(),
        ));
    }
    if request.role == ChatRole::Owner {
        return Err(AppError::BadRequest(
            "use ownership transfer instead".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats do not have roles".to_string(),
        ));
    }
    state
        .store
        .member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    state.store.set_role(id, user_id, request.role).await?;
    broadcast_chat(
        &state,
        id,
        events::chat_role_changed(id, user_id, request.role.as_str()),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn transfer(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<TransferOwnershipRequest>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can transfer ownership".to_string(),
        ));
    }
    if request.user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "you already own this chat".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats do not have ownership transfers".to_string(),
        ));
    }
    state
        .store
        .member(id, request.user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    state
        .store
        .transfer_ownership(id, auth.user.id, request.user_id)
        .await?;
    broadcast_chat(
        &state,
        id,
        events::chat_ownership_transferred(id, request.user_id),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}
