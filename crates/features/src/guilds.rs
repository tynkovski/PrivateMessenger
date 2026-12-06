//! Discord-style guilds (servers): named text and voice channels.
//!
//! A guild is a container with its own membership and roles. Text channels are
//! backed by a regular group chat (so messages, reactions, pins and E2EE
//! envelopes are reused); voice channels keep an ephemeral in-memory roster and
//! rely on the existing WebSocket call-signalling relay plus TURN credentials.

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_guild};
use crate::state::{AppState, VoiceParticipant};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::routing::{delete, get, patch, post, put};
use axum::{Json, Router};
use messenger_api::{
    AddGuildMemberRequest, CreateGuildBanRequest, CreateGuildChannelRequest, CreateGuildRequest,
    GuildBanDto, GuildChannelDto, GuildDetailDto, GuildDto, GuildMemberDto, MuteMemberRequest,
    SetGuildRoleRequest, TransferGuildRequest, UpdateGuildChannelRequest, UpdateGuildRequest,
    VoiceChannelStateDto, VoiceDeafenRequest, VoiceJoinResponseDto, VoiceMuteRequest,
    VoiceParticipantDto,
};
use messenger_domain::{ChatRole, MAX_BAN_REASON_CHARS, now_ms, validate_chat_title};
use messenger_store::{
    GuildBanRow, GuildChannelRow, GuildListRow, GuildMemberDetailRow, GuildMemberRow, GuildRow,
};
use std::collections::HashMap;
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/guilds", get(list).post(create))
        .route(
            "/v1/guilds/{id}",
            get(detail).patch(update).delete(delete_guild),
        )
        .route("/v1/guilds/{id}/members", get(members).post(add_member))
        .route("/v1/guilds/{id}/members/{user_id}", delete(remove_member))
        .route("/v1/guilds/{id}/members/{user_id}/kick", post(kick_member))
        .route("/v1/guilds/{id}/members/{user_id}/role", put(set_role))
        .route(
            "/v1/guilds/{id}/members/{user_id}/mute",
            post(mute_member).delete(unmute_member),
        )
        .route("/v1/guilds/{id}/bans", get(list_bans).post(ban_member))
        .route("/v1/guilds/{id}/bans/{user_id}", delete(unban_member))
        .route("/v1/guilds/{id}/leave", post(leave))
        .route("/v1/guilds/{id}/transfer", post(transfer))
        .route("/v1/guilds/{id}/channels", post(create_channel))
        .route(
            "/v1/guilds/{id}/channels/{channel_id}",
            patch(update_channel).delete(delete_channel),
        )
        .route(
            "/v1/guilds/{id}/channels/{channel_id}/voice",
            get(voice_roster),
        )
        .route(
            "/v1/guilds/{id}/channels/{channel_id}/voice/join",
            post(voice_join),
        )
        .route(
            "/v1/guilds/{id}/channels/{channel_id}/voice/leave",
            post(voice_leave),
        )
        .route(
            "/v1/guilds/{id}/channels/{channel_id}/voice/{user_id}/mute",
            put(voice_mute),
        )
        .route(
            "/v1/guilds/{id}/channels/{channel_id}/voice/{user_id}/deafen",
            put(voice_deafen),
        )
}

pub(crate) async fn load_guild(state: &AppState, guild_id: i64) -> Result<GuildRow> {
    state
        .store
        .guild_by_id(guild_id)
        .await?
        .filter(|guild| !guild.is_deleted())
        .ok_or_else(|| AppError::NotFound("guild not found".to_string()))
}

pub(crate) async fn require_guild_member(
    state: &AppState,
    guild_id: i64,
    user_id: i64,
) -> Result<GuildMemberRow> {
    load_guild(state, guild_id).await?;
    state
        .store
        .guild_member(guild_id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("guild not found".to_string()))
}

async fn load_channel(state: &AppState, guild_id: i64, channel_id: i64) -> Result<GuildChannelRow> {
    state
        .store
        .guild_channel_by_id(channel_id)
        .await?
        .filter(|channel| !channel.is_deleted() && channel.guild_id == guild_id)
        .ok_or_else(|| AppError::NotFound("channel not found".to_string()))
}

fn guild_dto_from(
    guild: &GuildRow,
    role: ChatRole,
    member_count: i64,
    channel_count: i64,
) -> GuildDto {
    GuildDto {
        id: guild.id,
        name: guild.name.clone(),
        owner_id: guild.owner_id,
        role,
        member_count,
        channel_count,
        created_at: guild.created_at,
        updated_at: guild.updated_at,
    }
}

fn guild_dto(row: &GuildListRow) -> GuildDto {
    GuildDto {
        id: row.id,
        name: row.name.clone(),
        owner_id: row.owner_id,
        role: row.role(),
        member_count: row.member_count,
        channel_count: row.channel_count,
        created_at: row.created_at,
        updated_at: row.updated_at,
    }
}

fn guild_channel_dto(channel: &GuildChannelRow) -> GuildChannelDto {
    GuildChannelDto {
        id: channel.id,
        guild_id: channel.guild_id,
        name: channel.name.clone(),
        kind: channel.kind(),
        position: channel.position,
        chat_id: channel.chat_id,
        created_at: channel.created_at,
    }
}

fn guild_member_dto(row: &GuildMemberDetailRow, viewer: i64, online: bool) -> GuildMemberDto {
    let is_self = viewer == row.user_id;
    let now = now_ms();
    let muted = row.is_muted(now);
    let muted_until = row
        .muted_until
        .filter(|until| *until > now && *until != i64::MAX);
    GuildMemberDto {
        user_id: row.user_id,
        username: row.username.clone(),
        display_name: row.display_name.clone(),
        avatar_id: if row.privacy_avatar != 0 || is_self {
            row.avatar_id
        } else {
            None
        },
        role: row.role(),
        joined_at: row.joined_at,
        muted,
        muted_until,
        online: if row.privacy_presence != 0 || is_self {
            online
        } else {
            false
        },
    }
}

fn voice_participant_dto(
    participant: &VoiceParticipant,
    member: &GuildMemberDetailRow,
    viewer: i64,
) -> VoiceParticipantDto {
    VoiceParticipantDto {
        user_id: participant.user_id,
        username: member.username.clone(),
        display_name: member.display_name.clone(),
        avatar_id: if member.privacy_avatar != 0 || viewer == participant.user_id {
            member.avatar_id
        } else {
            None
        },
        device_pk: participant.device_pk,
        joined_at: participant.joined_at,
        muted: participant.muted,
        muted_by: participant.muted_by,
        deafened: participant.deafened,
        deafened_by: participant.deafened_by,
    }
}

fn guild_ban_dto(row: &GuildBanRow) -> GuildBanDto {
    GuildBanDto {
        user_id: row.user_id,
        username: row.username.clone(),
        display_name: row.display_name.clone(),
        banned_by: row.banned_by,
        reason: row.reason.clone(),
        created_at: row.created_at,
        expires_at: row.expires_at,
    }
}

/// Validates a ban deadline. Unlike mutes, `None` means an indefinite ban and
/// is stored as `NULL` rather than a sentinel.
fn resolve_ban_expiry(expires_at: Option<i64>) -> Result<Option<i64>> {
    match expires_at {
        Some(value) => {
            if value <= now_ms() {
                return Err(AppError::BadRequest(
                    "expires_at must be in the future".to_string(),
                ));
            }
            Ok(Some(value))
        }
        None => Ok(None),
    }
}

fn collect_voice(state: &AppState, guild_id: i64, channel_id: i64) -> Vec<VoiceParticipant> {
    let mut participants: Vec<VoiceParticipant> = state
        .voice
        .iter()
        .filter(|entry| {
            entry.value().guild_id == guild_id && entry.value().channel_id == channel_id
        })
        .map(|entry| entry.value().clone())
        .collect();
    participants.sort_by_key(|participant| participant.joined_at);
    participants
}

fn voice_state_dto(
    channel_id: i64,
    participants: Vec<VoiceParticipant>,
    members: &HashMap<i64, &GuildMemberDetailRow>,
    viewer: i64,
) -> VoiceChannelStateDto {
    let participants = participants
        .iter()
        .filter_map(|participant| {
            members
                .get(&participant.user_id)
                .map(|member| voice_participant_dto(participant, member, viewer))
        })
        .collect();
    VoiceChannelStateDto {
        channel_id,
        participants,
    }
}

fn member_map(members: &[GuildMemberDetailRow]) -> HashMap<i64, &GuildMemberDetailRow> {
    members
        .iter()
        .map(|member| (member.user_id, member))
        .collect()
}

async fn guild_detail(
    state: &AppState,
    guild: &GuildRow,
    role: ChatRole,
    viewer: i64,
) -> Result<GuildDetailDto> {
    let channels = state.store.guild_channels(guild.id).await?;
    let member_rows = state.store.guild_members(guild.id).await?;
    let members_by_id = member_map(&member_rows);
    let members = member_rows
        .iter()
        .map(|member| guild_member_dto(member, viewer, state.hub.is_online(member.user_id)))
        .collect();
    let voice = channels
        .iter()
        .filter(|channel| channel.kind().is_voice())
        .map(|channel| {
            voice_state_dto(
                channel.id,
                collect_voice(state, guild.id, channel.id),
                &members_by_id,
                viewer,
            )
        })
        .collect();
    Ok(GuildDetailDto {
        guild: guild_dto_from(guild, role, member_rows.len() as i64, channels.len() as i64),
        channels: channels.iter().map(guild_channel_dto).collect(),
        members,
        voice,
    })
}

/// Removes a user from every voice channel (WS disconnect).
pub(crate) async fn clear_voice_for_user(state: &AppState, user_id: i64) -> Result<()> {
    let entries: Vec<((i64, i64), VoiceParticipant)> = state
        .voice
        .iter()
        .filter(|entry| entry.value().user_id == user_id)
        .map(|entry| (*entry.key(), entry.value().clone()))
        .collect();
    for (key, participant) in entries {
        state.voice.remove(&key);
        let _ = broadcast_guild(
            state,
            participant.guild_id,
            events::voice_left(participant.guild_id, participant.channel_id, user_id),
        )
        .await;
    }
    Ok(())
}

async fn clear_voice_for_channel(state: &AppState, guild_id: i64, channel_id: i64) -> Result<()> {
    let entries: Vec<((i64, i64), VoiceParticipant)> = state
        .voice
        .iter()
        .filter(|entry| {
            entry.value().guild_id == guild_id && entry.value().channel_id == channel_id
        })
        .map(|entry| (*entry.key(), entry.value().clone()))
        .collect();
    for (key, participant) in entries {
        state.voice.remove(&key);
        let _ = broadcast_guild(
            state,
            guild_id,
            events::voice_left(guild_id, channel_id, participant.user_id),
        )
        .await;
    }
    Ok(())
}

pub async fn list(State(state): State<AppState>, auth: Auth) -> Result<Json<Vec<GuildDto>>> {
    let rows = state.store.list_guilds(auth.user.id).await?;
    Ok(Json(rows.iter().map(guild_dto).collect()))
}

pub async fn create(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<CreateGuildRequest>,
) -> Result<(StatusCode, Json<GuildDetailDto>)> {
    state.check_rate(
        &format!("guild-create:{}", auth.user.id),
        state.settings.rate_chat_create_per_hour,
        Duration::from_secs(3600),
    )?;
    let name = request.name.trim();
    validate_chat_title(name, true).map_err(AppError::BadRequest)?;
    let guild_id = state.store.create_guild(name, auth.user.id).await?;
    let guild = load_guild(&state, guild_id).await?;
    let detail = guild_detail(&state, &guild, ChatRole::Owner, auth.user.id).await?;
    broadcast_guild(&state, guild_id, events::guild_created(&detail.guild)).await?;
    Ok((StatusCode::CREATED, Json(detail)))
}

pub async fn detail(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<GuildDetailDto>> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    let guild = load_guild(&state, id).await?;
    Ok(Json(
        guild_detail(&state, &guild, member.role(), auth.user.id).await?,
    ))
}

pub async fn update(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<UpdateGuildRequest>,
) -> Result<Json<GuildDetailDto>> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "only the owner or an admin can edit this guild".to_string(),
        ));
    }
    if let Some(name) = &request.name {
        let name = name.trim();
        validate_chat_title(name, true).map_err(AppError::BadRequest)?;
        state.store.set_guild_name(id, name).await?;
        broadcast_guild(&state, id, events::guild_updated(id, name)).await?;
    }
    let guild = load_guild(&state, id).await?;
    Ok(Json(
        guild_detail(&state, &guild, member.role(), auth.user.id).await?,
    ))
}

pub async fn delete_guild(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can delete this guild".to_string(),
        ));
    }
    let member_ids = state.store.guild_member_ids(id).await?;
    let channels = state.store.guild_channels(id).await?;
    for channel in &channels {
        if let Some(chat_id) = channel.chat_id {
            state.store.delete_chat_with_members(chat_id).await?;
        }
        state.store.soft_delete_guild_channel(channel.id).await?;
    }
    // Drop all voice participants of the guild.
    let voice_keys: Vec<(i64, i64)> = state
        .voice
        .iter()
        .filter(|entry| entry.value().guild_id == id)
        .map(|entry| *entry.key())
        .collect();
    for key in voice_keys {
        state.voice.remove(&key);
    }
    state.store.clear_guild_members(id).await?;
    state.store.clear_guild_bans(id).await?;
    state.store.soft_delete_guild(id).await?;
    state.hub.broadcast(&member_ids, &events::guild_deleted(id));
    Ok(StatusCode::NO_CONTENT)
}

pub async fn members(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<Vec<GuildMemberDto>>> {
    require_guild_member(&state, id, auth.user.id).await?;
    let rows = state.store.guild_members(id).await?;
    Ok(Json(
        rows.iter()
            .map(|member| {
                guild_member_dto(member, auth.user.id, state.hub.is_online(member.user_id))
            })
            .collect(),
    ))
}

pub async fn add_member(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<AddGuildMemberRequest>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot add members to this guild".to_string(),
        ));
    }
    let target = state
        .store
        .user_by_id(request.user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
    if state.store.is_guild_banned(id, target.id, now_ms()).await? {
        return Err(AppError::Forbidden(
            "user is banned from this guild".to_string(),
        ));
    }
    if state.store.guild_member(id, target.id).await?.is_some() {
        return Err(AppError::Conflict("user is already a member".to_string()));
    }
    if state
        .store
        .is_blocked_either(auth.user.id, target.id)
        .await?
    {
        return Err(AppError::Forbidden("cannot add this user".to_string()));
    }
    if state.store.guild_member_count(id).await? >= state.settings.max_group_members {
        return Err(AppError::Conflict(format!(
            "a guild can have at most {} members",
            state.settings.max_group_members
        )));
    }
    state
        .store
        .add_guild_member(id, target.id, ChatRole::Member)
        .await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state
            .store
            .add_member(chat_id, target.id, ChatRole::Member)
            .await?;
    }
    if let Some(added) = state
        .store
        .guild_members(id)
        .await?
        .into_iter()
        .find(|row| row.user_id == target.id)
    {
        let added = guild_member_dto(&added, 0, state.hub.is_online(added.user_id));
        broadcast_guild(&state, id, events::guild_member_added(id, &added)).await?;
    }
    Ok(StatusCode::NO_CONTENT)
}

async fn kick_inner(
    state: &AppState,
    guild: &GuildRow,
    actor: &GuildMemberRow,
    actor_id: i64,
    user_id: i64,
) -> Result<()> {
    if !actor.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot remove members from this guild".to_string(),
        ));
    }
    if user_id == actor_id {
        return Err(AppError::BadRequest(
            "use leave to leave the guild".to_string(),
        ));
    }
    if user_id == guild.owner_id {
        return Err(AppError::Forbidden(
            "the owner cannot be removed".to_string(),
        ));
    }
    let target = state
        .store
        .guild_member(guild.id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    if actor.role() == ChatRole::Admin && target.role() >= ChatRole::Admin {
        return Err(AppError::Forbidden(
            "only the owner can remove an admin".to_string(),
        ));
    }
    state.store.remove_guild_member(guild.id, user_id).await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(guild.id).await? {
        state.store.remove_member(chat_id, user_id).await?;
    }
    if let Some((_, participant)) = state.voice.remove(&(guild.id, user_id)) {
        broadcast_guild(
            state,
            guild.id,
            events::voice_left(guild.id, participant.channel_id, user_id),
        )
        .await?;
    }
    broadcast_guild(
        state,
        guild.id,
        events::guild_member_removed(guild.id, user_id),
    )
    .await?;
    Ok(())
}

pub async fn remove_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    let guild = load_guild(&state, id).await?;
    kick_inner(&state, &guild, &member, auth.user.id, user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn kick_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    let guild = load_guild(&state, id).await?;
    kick_inner(&state, &guild, &member, auth.user.id, user_id).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn list_bans(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<Vec<GuildBanDto>>> {
    let actor = require_guild_member(&state, id, auth.user.id).await?;
    if !actor.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot view bans in this guild".to_string(),
        ));
    }
    let rows = state.store.guild_bans(id, now_ms()).await?;
    Ok(Json(rows.iter().map(guild_ban_dto).collect()))
}

pub async fn ban_member(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<CreateGuildBanRequest>,
) -> Result<StatusCode> {
    let actor = require_guild_member(&state, id, auth.user.id).await?;
    if !actor.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot ban members in this guild".to_string(),
        ));
    }
    if request.user_id == auth.user.id {
        return Err(AppError::BadRequest("you cannot ban yourself".to_string()));
    }
    let guild = load_guild(&state, id).await?;
    if request.user_id == guild.owner_id {
        return Err(AppError::Forbidden(
            "the owner cannot be banned".to_string(),
        ));
    }
    let target_user = state
        .store
        .user_by_id(request.user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
    let target_member = state.store.guild_member(id, request.user_id).await?;
    if let Some(target) = &target_member
        && actor.role() <= target.role()
    {
        return Err(AppError::Forbidden(
            "you cannot ban a member with an equal or higher role".to_string(),
        ));
    }
    let expires_at = resolve_ban_expiry(request.expires_at)?;
    let reason = request.reason.unwrap_or_default().trim().to_string();
    if reason.chars().count() > MAX_BAN_REASON_CHARS {
        return Err(AppError::BadRequest(format!(
            "reason must be at most {MAX_BAN_REASON_CHARS} characters"
        )));
    }
    state
        .store
        .ban_guild_member(id, target_user.id, auth.user.id, &reason, expires_at)
        .await?;
    if target_member.is_some() {
        state.store.remove_guild_member(id, target_user.id).await?;
        for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
            state.store.remove_member(chat_id, target_user.id).await?;
        }
        if let Some((_, participant)) = state.voice.remove(&(id, target_user.id)) {
            broadcast_guild(
                &state,
                id,
                events::voice_left(id, participant.channel_id, target_user.id),
            )
            .await?;
        }
        broadcast_guild(&state, id, events::guild_member_removed(id, target_user.id)).await?;
    }
    broadcast_guild(
        &state,
        id,
        events::guild_member_banned(id, target_user.id, auth.user.id, &reason, expires_at),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unban_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let actor = require_guild_member(&state, id, auth.user.id).await?;
    if !actor.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot unban members in this guild".to_string(),
        ));
    }
    state.store.unban_guild_member(id, user_id).await?;
    broadcast_guild(&state, id, events::guild_member_unbanned(id, user_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn leave(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if member.role().is_owner() {
        return Err(AppError::Conflict(
            "transfer ownership before leaving the guild".to_string(),
        ));
    }
    state.store.remove_guild_member(id, auth.user.id).await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state.store.remove_member(chat_id, auth.user.id).await?;
    }
    if let Some((_, participant)) = state.voice.remove(&(id, auth.user.id)) {
        broadcast_guild(
            &state,
            id,
            events::voice_left(id, participant.channel_id, auth.user.id),
        )
        .await?;
    }
    broadcast_guild(&state, id, events::guild_member_removed(id, auth.user.id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn set_role(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
    Json(request): Json<SetGuildRoleRequest>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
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
    state
        .store
        .guild_member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    state
        .store
        .set_guild_role(id, user_id, request.role)
        .await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state.store.set_role(chat_id, user_id, request.role).await?;
    }
    broadcast_guild(
        &state,
        id,
        events::guild_role_changed(id, user_id, request.role.as_str()),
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
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if user_id == auth.user.id {
        return Err(AppError::BadRequest("you cannot mute yourself".to_string()));
    }
    let target = state
        .store
        .guild_member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    crate::chats::ensure_can_mute(member.role(), target.role())?;
    let muted_until = crate::chats::resolve_mute_expiry(request.expires_at)?;
    state
        .store
        .set_guild_member_mute(id, user_id, muted_until)
        .await?;
    // Keep every backing text channel in sync so the write check applies.
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state
            .store
            .set_member_mute(chat_id, user_id, muted_until)
            .await?;
    }
    broadcast_guild(
        &state,
        id,
        events::guild_member_muted(id, user_id, muted_until),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unmute_member(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, user_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "you cannot unmute yourself; ask a moderator".to_string(),
        ));
    }
    let target = state
        .store
        .guild_member(id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    crate::chats::ensure_can_mute(member.role(), target.role())?;
    state.store.set_guild_member_mute(id, user_id, None).await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state.store.set_member_mute(chat_id, user_id, None).await?;
    }
    broadcast_guild(&state, id, events::guild_member_muted(id, user_id, None)).await?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Clone, Copy)]
enum VoiceToggle {
    Mute,
    Deafen,
}

#[allow(clippy::too_many_arguments)]
async fn apply_voice_toggle(
    state: &AppState,
    actor: &GuildMemberRow,
    actor_id: i64,
    guild_id: i64,
    channel_id: i64,
    user_id: i64,
    toggle: VoiceToggle,
    value: bool,
) -> Result<VoiceParticipantDto> {
    let channel = load_channel(state, guild_id, channel_id).await?;
    if !channel.kind().is_voice() {
        return Err(AppError::BadRequest(
            "this channel is not a voice channel".to_string(),
        ));
    }
    let mut participant = state
        .voice
        .get(&(guild_id, user_id))
        .map(|entry| entry.value().clone())
        .filter(|participant| participant.channel_id == channel_id)
        .ok_or_else(|| AppError::NotFound("user is not in this voice channel".to_string()))?;

    let server_controlled = match toggle {
        VoiceToggle::Mute => participant.muted_by,
        VoiceToggle::Deafen => participant.deafened_by,
    };
    if user_id == actor_id {
        // Self toggles; a server-controlled toggle cannot be lifted by the target.
        if server_controlled.is_some_and(|by| by != actor_id) {
            return Err(AppError::Forbidden(match toggle {
                VoiceToggle::Mute => "you are server-muted and cannot change it".to_string(),
                VoiceToggle::Deafen => "you are server-deafened and cannot change it".to_string(),
            }));
        }
        match toggle {
            VoiceToggle::Mute => {
                participant.muted = value;
                participant.muted_by = None;
            }
            VoiceToggle::Deafen => {
                participant.deafened = value;
                participant.deafened_by = None;
            }
        }
    } else {
        let target = state
            .store
            .guild_member(guild_id, user_id)
            .await?
            .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
        crate::chats::ensure_can_mute(actor.role(), target.role())?;
        let by = if value { Some(actor_id) } else { None };
        match toggle {
            VoiceToggle::Mute => {
                participant.muted = value;
                participant.muted_by = by;
            }
            VoiceToggle::Deafen => {
                participant.deafened = value;
                participant.deafened_by = by;
            }
        }
    }
    state.voice.insert((guild_id, user_id), participant.clone());

    let members = state.store.guild_members(guild_id).await?;
    let members_by_id = member_map(&members);
    let member = members_by_id
        .get(&user_id)
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    let response = voice_participant_dto(&participant, member, actor_id);
    // Broadcast with viewer 0 so other members' avatars respect privacy.
    let broadcast = voice_participant_dto(&participant, member, 0);
    broadcast_guild(
        state,
        guild_id,
        events::voice_updated(guild_id, channel_id, &broadcast),
    )
    .await?;
    Ok(response)
}

pub async fn voice_mute(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id, user_id)): Path<(i64, i64, i64)>,
    Json(request): Json<VoiceMuteRequest>,
) -> Result<Json<VoiceParticipantDto>> {
    let actor = require_guild_member(&state, id, auth.user.id).await?;
    let dto = apply_voice_toggle(
        &state,
        &actor,
        auth.user.id,
        id,
        channel_id,
        user_id,
        VoiceToggle::Mute,
        request.muted,
    )
    .await?;
    Ok(Json(dto))
}

pub async fn voice_deafen(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id, user_id)): Path<(i64, i64, i64)>,
    Json(request): Json<VoiceDeafenRequest>,
) -> Result<Json<VoiceParticipantDto>> {
    let actor = require_guild_member(&state, id, auth.user.id).await?;
    let dto = apply_voice_toggle(
        &state,
        &actor,
        auth.user.id,
        id,
        channel_id,
        user_id,
        VoiceToggle::Deafen,
        request.deafened,
    )
    .await?;
    Ok(Json(dto))
}

pub async fn transfer(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<TransferGuildRequest>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().is_owner() {
        return Err(AppError::Forbidden(
            "only the owner can transfer ownership".to_string(),
        ));
    }
    if request.user_id == auth.user.id {
        return Err(AppError::BadRequest(
            "you already own this guild".to_string(),
        ));
    }
    state
        .store
        .guild_member(id, request.user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("member not found".to_string()))?;
    state
        .store
        .transfer_guild_ownership(id, auth.user.id, request.user_id)
        .await?;
    for (_, chat_id) in state.store.guild_text_chat_ids(id).await? {
        state
            .store
            .transfer_ownership(chat_id, auth.user.id, request.user_id)
            .await?;
    }
    broadcast_guild(
        &state,
        id,
        events::guild_ownership_transferred(id, request.user_id),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn create_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<CreateGuildChannelRequest>,
) -> Result<(StatusCode, Json<GuildChannelDto>)> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot create channels in this guild".to_string(),
        ));
    }
    let guild = load_guild(&state, id).await?;
    let name = request.name.trim();
    validate_chat_title(name, true).map_err(AppError::BadRequest)?;
    let position = match request.position {
        Some(position) => position,
        None => state.store.next_guild_channel_position(id).await?,
    };

    let chat_id = if request.kind.is_voice() {
        None
    } else {
        let member_rows = state.store.guild_members(id).await?;
        let member_ids: Vec<i64> = member_rows
            .iter()
            .map(|row| row.user_id)
            .filter(|user_id| *user_id != guild.owner_id)
            .collect();
        let chat_id = state
            .store
            .create_chat("group", name, guild.owner_id, &member_ids, None, false)
            .await?;
        state.store.set_chat_guild(chat_id, Some(id)).await?;
        // Mirror guild roles and mutes onto the backing chat so message
        // moderation and pin/mute permissions stay consistent.
        for row in &member_rows {
            if row.user_id != guild.owner_id {
                state
                    .store
                    .set_role(chat_id, row.user_id, row.role())
                    .await?;
            }
            if row.muted_until.is_some() {
                state
                    .store
                    .set_member_mute(chat_id, row.user_id, row.muted_until)
                    .await?;
            }
        }
        Some(chat_id)
    };

    let channel_id = state
        .store
        .create_guild_channel(id, name, request.kind, chat_id, position)
        .await?;
    let channel = state
        .store
        .guild_channel_by_id(channel_id)
        .await?
        .ok_or_else(|| AppError::internal("channel insert returned no row"))?;
    let dto = guild_channel_dto(&channel);
    broadcast_guild(&state, id, events::guild_channel_created(id, &dto)).await?;
    Ok((StatusCode::CREATED, Json(dto)))
}

pub async fn update_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id)): Path<(i64, i64)>,
    Json(request): Json<UpdateGuildChannelRequest>,
) -> Result<Json<GuildChannelDto>> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot edit channels in this guild".to_string(),
        ));
    }
    let channel = load_channel(&state, id, channel_id).await?;
    if let Some(name) = &request.name {
        let name = name.trim();
        validate_chat_title(name, true).map_err(AppError::BadRequest)?;
        state.store.set_guild_channel_name(channel_id, name).await?;
        if let Some(chat_id) = channel.chat_id {
            state.store.set_chat_title(chat_id, name).await?;
        }
    }
    if let Some(position) = request.position {
        state
            .store
            .set_guild_channel_position(channel_id, position)
            .await?;
    }
    let channel = load_channel(&state, id, channel_id).await?;
    let dto = guild_channel_dto(&channel);
    broadcast_guild(&state, id, events::guild_channel_updated(id, &dto)).await?;
    Ok(Json(dto))
}

pub async fn delete_channel(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    let member = require_guild_member(&state, id, auth.user.id).await?;
    if !member.role().can_edit_chat() {
        return Err(AppError::Forbidden(
            "you cannot delete channels in this guild".to_string(),
        ));
    }
    let channel = load_channel(&state, id, channel_id).await?;
    if let Some(chat_id) = channel.chat_id {
        state.store.delete_chat_with_members(chat_id).await?;
    } else {
        clear_voice_for_channel(&state, id, channel_id).await?;
    }
    state.store.soft_delete_guild_channel(channel_id).await?;
    broadcast_guild(&state, id, events::guild_channel_deleted(id, channel_id)).await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn voice_roster(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id)): Path<(i64, i64)>,
) -> Result<Json<VoiceChannelStateDto>> {
    require_guild_member(&state, id, auth.user.id).await?;
    let channel = load_channel(&state, id, channel_id).await?;
    if !channel.kind().is_voice() {
        return Err(AppError::BadRequest(
            "this channel is not a voice channel".to_string(),
        ));
    }
    let members = state.store.guild_members(id).await?;
    let members_by_id = member_map(&members);
    Ok(Json(voice_state_dto(
        channel_id,
        collect_voice(&state, id, channel_id),
        &members_by_id,
        auth.user.id,
    )))
}

pub async fn voice_join(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id)): Path<(i64, i64)>,
) -> Result<Json<VoiceJoinResponseDto>> {
    require_guild_member(&state, id, auth.user.id).await?;
    let channel = load_channel(&state, id, channel_id).await?;
    if !channel.kind().is_voice() {
        return Err(AppError::BadRequest(
            "this channel is not a voice channel".to_string(),
        ));
    }

    // A user occupies at most one voice channel per guild.
    if let Some(previous) = state
        .voice
        .get(&(id, auth.user.id))
        .map(|entry| entry.value().clone())
        && previous.channel_id != channel_id
    {
        state.voice.remove(&(id, auth.user.id));
        broadcast_guild(
            &state,
            id,
            events::voice_left(id, previous.channel_id, auth.user.id),
        )
        .await?;
    }

    let participant = VoiceParticipant {
        guild_id: id,
        channel_id,
        user_id: auth.user.id,
        device_pk: auth.device_pk,
        joined_at: now_ms(),
        muted: false,
        muted_by: None,
        deafened: false,
        deafened_by: None,
    };
    state.voice.insert((id, auth.user.id), participant.clone());

    let members = state.store.guild_members(id).await?;
    let members_by_id = member_map(&members);
    if let Some(member) = members_by_id.get(&auth.user.id) {
        let dto = voice_participant_dto(&participant, member, 0);
        broadcast_guild(&state, id, events::voice_joined(id, channel_id, &dto)).await?;
    }

    let participants = voice_state_dto(
        channel_id,
        collect_voice(&state, id, channel_id),
        &members_by_id,
        auth.user.id,
    );
    let turn = crate::calls::turn_credentials_for(&state.settings, auth.user.id).ok();
    Ok(Json(VoiceJoinResponseDto {
        channel_id,
        participants: participants.participants,
        turn,
    }))
}

pub async fn voice_leave(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, channel_id)): Path<(i64, i64)>,
) -> Result<StatusCode> {
    require_guild_member(&state, id, auth.user.id).await?;
    load_channel(&state, id, channel_id).await?;
    let removed = state.voice.remove(&(id, auth.user.id));
    if let Some((_, participant)) = removed {
        broadcast_guild(
            &state,
            id,
            events::voice_left(id, participant.channel_id, auth.user.id),
        )
        .await?;
    }
    Ok(StatusCode::NO_CONTENT)
}
