//! Chat lifecycle, membership and role management.

use crate::auth::Auth;
use crate::convert::{channel_info_dto, chat_detail_dto, chat_list_dto, member_dto};
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_chat};
use crate::files::avatars::store_avatar_upload;
use crate::render::{render_last_message, render_messages};
use crate::state::AppState;
use axum::extract::{Multipart, Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use messenger_api::{
    AddMemberRequest, ChannelInfoDto, ChatDetailDto, ChatDto, CreateChatRequest, ListChatsQuery,
    MemberDto, MuteMemberRequest, SetRoleRequest, TransferOwnershipRequest, UpdateChatRequest,
};
use messenger_domain::{
    ChatKind, ChatRole, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE, clamp_limit, normalize_username, now_ms,
    validate_chat_title,
};
use messenger_store::{ChatRow, MemberOnlyRow};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/chats", get(list).post(create))
        .route(
            "/v1/chats/{id}",
            get(detail).patch(update).delete(delete_chat),
        )
        .route("/v1/chats/{id}/avatar", post(upload_avatar))
        .route("/v1/chats/{id}/members", get(members).post(add_member))
        .route("/v1/chats/{id}/members/{user_id}", delete(remove_member))
        .route("/v1/chats/{id}/members/{user_id}/role", put(set_role))
        .route(
            "/v1/chats/{id}/members/{user_id}/mute",
            post(mute_member).delete(unmute_member),
        )
        .route("/v1/chats/{id}/leave", post(leave))
        .route("/v1/chats/{id}/transfer", post(transfer))
        // Public channels are discoverable and joinable by @username.
        .route("/v1/channels/{username}", get(channel_info))
        .route("/v1/channels/{username}/join", post(join_channel))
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

/// Guild text channels are backed by a chat row, but their title, membership
/// and lifecycle are owned by the guild endpoints.
fn ensure_not_guild_managed(chat: &ChatRow) -> Result<()> {
    if chat.is_guild_managed() {
        return Err(AppError::Forbidden(
            "this chat is a guild text channel; manage it through the guild API".to_string(),
        ));
    }
    Ok(())
}

/// Rejects writes from a member whose mute is still in effect.
pub(crate) fn ensure_not_muted(member: &MemberOnlyRow) -> Result<()> {
    if member.is_muted(now_ms()) {
        return Err(AppError::Forbidden(
            "you are muted in this chat".to_string(),
        ));
    }
    Ok(())
}

/// A member may mute lower-ranked members only; moderators and above can mute.
pub(crate) fn ensure_can_mute(actor: ChatRole, target: ChatRole) -> Result<()> {
    if !actor.can_mute() {
        return Err(AppError::Forbidden(
            "you cannot mute members in this chat".to_string(),
        ));
    }
    if actor <= target {
        return Err(AppError::Forbidden(
            "you cannot mute a member with an equal or higher role".to_string(),
        ));
    }
    Ok(())
}

/// Converts a nullable `expires_at` into a stored deadline. `None` means an
/// indefinite mute; a past deadline is rejected.
pub(crate) fn resolve_mute_expiry(expires_at: Option<i64>) -> Result<Option<i64>> {
    match expires_at {
        Some(value) => {
            if value <= now_ms() {
                return Err(AppError::BadRequest(
                    "expires_at must be in the future".to_string(),
                ));
            }
            Ok(Some(value))
        }
        None => Ok(Some(i64::MAX)),
    }
}

/// Broadcasts an event that carries member data. Channel rosters are only
/// visible to moderators and above, so a subscriber of a channel receives such
/// an event only when it is about themselves. Other chat kinds notify everyone.
async fn broadcast_member_event(
    state: &AppState,
    chat: &ChatRow,
    about: i64,
    frame: Value,
) -> Result<()> {
    if !chat.kind().is_channel() {
        return broadcast_chat(state, chat.id, frame).await;
    }
    let recipients: Vec<i64> = state
        .store
        .members(chat.id)
        .await?
        .iter()
        .filter(|member| member.user_id == about || member.role().is_privileged())
        .map(|member| member.user_id)
        .collect();
    state.hub.broadcast(&recipients, &frame);
    Ok(())
}

fn history_since(chat: &ChatRow, member: &MemberOnlyRow) -> Option<i64> {
    if chat.kind().limits_history_to_join() {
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
    let members = if role.can_view_members(chat.kind()) {
        member_rows
            .iter()
            .map(|member| member_dto(member, viewer, state.hub.is_online(member.user_id)))
            .collect()
    } else {
        Vec::new()
    };
    let last_message = render_last_message(state, chat.id, since, device_pk, viewer).await?;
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

    // Public @username is channel-only. Empty input means "no username".
    let requested_username = request
        .username
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if requested_username.is_some() && !request.kind.is_channel() {
        return Err(AppError::BadRequest(
            "only channels can have a public username".to_string(),
        ));
    }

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
        ChatKind::Group | ChatKind::Channel => {
            let title = request.title.unwrap_or_default().trim().to_string();
            validate_chat_title(&title, true).map_err(AppError::BadRequest)?;
            if member_ids.len() as i64 + 1 > state.settings.max_group_members {
                return Err(AppError::BadRequest(format!(
                    "a chat can have at most {} members",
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
                // Blocking prevents adding the user to a group or channel,
                // mirroring the direct-chat and add-member paths.
                if state.store.is_blocked_either(auth.user.id, *id).await? {
                    return Err(AppError::Forbidden(format!(
                        "cannot add user {id} to this chat"
                    )));
                }
            }
            title
        }
    };

    let username = match requested_username {
        Some(raw) => {
            let (_, lower) = normalize_username(raw).map_err(AppError::BadRequest)?;
            if state.store.chat_by_username(&lower).await?.is_some() {
                return Err(AppError::Conflict(
                    "this username is already taken".to_string(),
                ));
            }
            Some(lower)
        }
        None => None,
    };
    let comments_enabled = request.kind.is_channel() && request.comments_enabled.unwrap_or(true);

    let chat_id = state
        .store
        .create_chat(
            request.kind.as_str(),
            &title,
            auth.user.id,
            &member_ids,
            username.as_deref(),
            comments_enabled,
        )
        .await?;
    let chat = load_chat(&state, chat_id).await?;
    let member_rows = state.store.members(chat_id).await?;
    let member_count = member_rows.len() as i64;
    let online: HashSet<i64> = member_rows
        .iter()
        .filter(|member| state.hub.is_online(member.user_id))
        .map(|member| member.user_id)
        .collect();
    let members_for = |viewer: i64| -> Vec<MemberDto> {
        member_rows
            .iter()
            .map(|member| member_dto(member, viewer, online.contains(&member.user_id)))
            .collect()
    };
    let response = chat_detail_dto(
        &chat,
        ChatRole::Owner,
        member_count,
        None,
        members_for(auth.user.id),
    );

    // Notify every other member (online only) that the chat exists, using the
    // same shape as GET /v1/chats/{id}. The creator already has the response
    // above, so it is skipped. Offline members pick the chat up from
    // GET /v1/chats when they reconnect; events are not buffered.
    for member in member_rows
        .iter()
        .filter(|member| member.user_id != auth.user.id)
    {
        if !online.contains(&member.user_id) {
            continue;
        }
        let members = if member.role().can_view_members(chat.kind()) {
            members_for(member.user_id)
        } else {
            Vec::new()
        };
        let detail = chat_detail_dto(&chat, member.role(), member_count, None, members);
        events::broadcast_user(&state, member.user_id, events::chat_created(&detail));
    }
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
    for message in render_messages(&state, last_rows, auth.device_pk, auth.user.id).await? {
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
    ensure_not_guild_managed(&chat)?;

    if let Some(title) = &request.title {
        let title = title.trim();
        validate_chat_title(title, chat.kind() != ChatKind::Direct)
            .map_err(AppError::BadRequest)?;
        state.store.set_chat_title(id, title).await?;
    }

    let wants_channel_settings = request.username.is_some()
        || request.clear_username == Some(true)
        || request.comments_enabled.is_some();
    if wants_channel_settings && !chat.kind().is_channel() {
        return Err(AppError::BadRequest(
            "only channels have a public username or a comments toggle".to_string(),
        ));
    }
    if chat.kind().is_channel() {
        if request.clear_username == Some(true) {
            state.store.set_chat_username(id, None).await?;
        } else if let Some(raw) = &request.username {
            let raw = raw.trim();
            if raw.is_empty() {
                return Err(AppError::BadRequest(
                    "username must not be empty (use clear_username to remove it)".to_string(),
                ));
            }
            let (_, lower) = normalize_username(raw).map_err(AppError::BadRequest)?;
            if let Some(existing) = state.store.chat_by_username(&lower).await?
                && existing.id != id
            {
                return Err(AppError::Conflict(
                    "this username is already taken".to_string(),
                ));
            }
            state.store.set_chat_username(id, Some(&lower)).await?;
        }
        if let Some(enabled) = request.comments_enabled {
            state.store.set_chat_comments(id, enabled).await?;
        }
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
        events::chat_updated(
            id,
            &chat.title,
            chat.avatar_id,
            chat.username.as_deref(),
            chat.comments_enabled(),
        ),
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

/// Uploads a new group or channel photo.
///
/// The file is stored with the `chat_avatar` kind and bound to the chat, so it
/// never appears in the uploader's personal avatar gallery and stays readable
/// by every member regardless of the uploader's `privacy.avatar`.
pub async fn upload_avatar(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    multipart: Multipart,
) -> Result<Json<ChatDetailDto>> {
    let member = require_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "only the owner or an admin can edit this chat".to_string(),
        ));
    }
    let chat = load_chat(&state, id).await?;
    ensure_not_guild_managed(&chat)?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats have no avatar".to_string(),
        ));
    }

    let file_id =
        store_avatar_upload(&state, auth.user.id, "chat_avatar", Some(id), multipart).await?;
    state.store.set_chat_avatar(id, Some(file_id)).await?;

    let chat = load_chat(&state, id).await?;
    broadcast_chat(
        &state,
        id,
        events::chat_updated(
            id,
            &chat.title,
            chat.avatar_id,
            chat.username.as_deref(),
            chat.comments_enabled(),
        ),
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
    ensure_not_guild_managed(&chat)?;
    if chat.kind() != ChatKind::Direct && !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can delete a group or channel".to_string(),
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
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    if !member.role().can_view_members(chat.kind()) {
        return Err(AppError::Forbidden(
            "only moderators and admins can view the member list of a channel".to_string(),
        ));
    }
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
    ensure_not_guild_managed(&chat)?;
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
        // A viewer id of 0 is never the member, so privacy-suppressed fields
        // stay hidden.
        let added = member_dto(&added, 0, state.hub.is_online(added.user_id));
        let frame = events::chat_member_added(id, &added);
        broadcast_member_event(&state, &chat, request.user_id, frame).await?;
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
    ensure_not_guild_managed(&chat)?;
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
    ensure_not_guild_managed(&chat)?;
    let members = state.store.member_ids(id).await?;
    if chat.kind() == ChatKind::Direct {
        state.store.delete_chat_with_members(id).await?;
        state.hub.broadcast(&members, &events::chat_deleted(id));
    } else {
        if member.role().is_owner() {
            return Err(AppError::Conflict(
                "transfer ownership before leaving this chat".to_string(),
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
    ensure_not_guild_managed(&chat)?;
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
    ensure_not_guild_managed(&chat)?;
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

pub async fn mute_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
    Json(request): Json<MuteMemberRequest>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    ensure_not_guild_managed(&chat)?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats do not support muting".to_string(),
        ));
    }
    if user_id == auth.user.id {
        return Err(AppError::BadRequest("you cannot mute yourself".to_string()));
    }
    let target = state
        .store
        .member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    ensure_can_mute(member.role(), target.role())?;
    let muted_until = resolve_mute_expiry(request.expires_at)?;
    state
        .store
        .set_member_mute(id, user_id, muted_until)
        .await?;
    broadcast_chat(
        &state,
        id,
        events::chat_member_muted(id, user_id, muted_until),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unmute_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_member(&state, id, auth.user.id).await?;
    let chat = load_chat(&state, id).await?;
    ensure_not_guild_managed(&chat)?;
    if chat.kind() == ChatKind::Direct {
        return Err(AppError::BadRequest(
            "direct chats do not support muting".to_string(),
        ));
    }
    if user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "you cannot unmute yourself; ask a moderator".to_string(),
        ));
    }
    let target = state
        .store
        .member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    ensure_can_mute(member.role(), target.role())?;
    state.store.set_member_mute(id, user_id, None).await?;
    broadcast_chat(&state, id, events::chat_member_muted(id, user_id, None)).await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Resolves a public channel by its @username.
async fn load_public_channel(state: &AppState, username: &str) -> Result<ChatRow> {
    let lower = username.trim().trim_start_matches('@').to_ascii_lowercase();
    state
        .store
        .chat_by_username(&lower)
        .await?
        .filter(|chat| !chat.is_deleted() && chat.kind().is_channel())
        .ok_or_else(|| AppError::NotFound("channel not found".to_string()))
}

pub async fn channel_info(
    State(state): State<AppState>,
    auth: Auth,
    Path(username): Path<String>,
) -> Result<Json<ChannelInfoDto>> {
    let chat = load_public_channel(&state, &username).await?;
    let member_count = state.store.member_count(chat.id).await?;
    let is_member = state.store.member(chat.id, auth.user.id).await?.is_some();
    Ok(Json(channel_info_dto(&chat, member_count, is_member)))
}

/// Subscribe the caller to a public channel. Idempotent: joining twice returns
/// the same channel detail.
pub async fn join_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(username): Path<String>,
) -> Result<Json<ChatDetailDto>> {
    let chat = load_public_channel(&state, &username).await?;

    let member = state.store.member(chat.id, auth.user.id).await?;
    if member.is_none() {
        if state.store.member_count(chat.id).await? >= state.settings.max_group_members {
            return Err(AppError::Conflict(format!(
                "a channel can have at most {} subscribers",
                state.settings.max_group_members
            )));
        }
        state
            .store
            .add_member(chat.id, auth.user.id, ChatRole::Member)
            .await?;
        if let Some(added) = state
            .store
            .members(chat.id)
            .await?
            .into_iter()
            .find(|row| row.user_id == auth.user.id)
        {
            let added = member_dto(&added, 0, state.hub.is_online(added.user_id));
            let frame = events::chat_member_added(chat.id, &added);
            broadcast_member_event(&state, &chat, auth.user.id, frame).await?;
        }
    }

    let member = require_member(&state, chat.id, auth.user.id).await?;
    let since = history_since(&chat, &member);
    let response = detail_for(
        &state,
        &chat,
        auth.user.id,
        member.role(),
        since,
        auth.device_pk,
    )
    .await?;
    Ok(Json(response))
}
