//! Guild (Discord-style server) and voice-channel DTOs.

use crate::calls::TurnCredentialsDto;
use messenger_domain::{ChatRole, GuildChannelKind};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGuildRequest {
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGuildRequest {
    #[serde(default)]
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGuildChannelRequest {
    pub name: String,
    pub kind: GuildChannelKind,
    #[serde(default)]
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGuildChannelRequest {
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub position: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddGuildMemberRequest {
    pub user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetGuildRoleRequest {
    pub role: ChatRole,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferGuildRequest {
    pub user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildDto {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub role: ChatRole,
    pub member_count: i64,
    pub channel_count: i64,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildChannelDto {
    pub id: i64,
    pub guild_id: i64,
    pub name: String,
    pub kind: GuildChannelKind,
    pub position: i64,
    /// Backing chat for a text channel; `null` for a voice channel.
    pub chat_id: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildMemberDto {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub avatar_id: Option<i64>,
    pub role: ChatRole,
    pub joined_at: i64,
    pub online: bool,
    /// Whether the member is currently muted.
    pub muted: bool,
    /// Mute deadline in Unix ms. `null` when not muted **or** when the mute is
    /// indefinite (see `muted`).
    pub muted_until: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceParticipantDto {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub avatar_id: Option<i64>,
    pub device_pk: i64,
    pub joined_at: i64,
    pub muted: bool,
    /// `Some(id)` when a moderator server-muted this participant; `None` for a
    /// self-mute (or no mute).
    pub muted_by: Option<i64>,
    pub deafened: bool,
    /// `Some(id)` when a moderator server-deafened this participant; `None` for
    /// a self-deafen (or no deafen).
    pub deafened_by: Option<i64>,
}

/// Toggle a voice participant's mute state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceMuteRequest {
    pub muted: bool,
}

/// Toggle a voice participant's incoming-audio (deafen) state.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceDeafenRequest {
    pub deafened: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildBanDto {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub banned_by: i64,
    pub reason: String,
    pub created_at: i64,
    /// `null` for an indefinite ban.
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGuildBanRequest {
    pub user_id: i64,
    #[serde(default)]
    pub expires_at: Option<i64>,
    #[serde(default)]
    pub reason: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceChannelStateDto {
    pub channel_id: i64,
    pub participants: Vec<VoiceParticipantDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VoiceJoinResponseDto {
    pub channel_id: i64,
    pub participants: Vec<VoiceParticipantDto>,
    /// TURN credentials when configured; clients otherwise use signalling only.
    pub turn: Option<TurnCredentialsDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct GuildDetailDto {
    #[serde(flatten)]
    pub guild: GuildDto,
    pub channels: Vec<GuildChannelDto>,
    pub members: Vec<GuildMemberDto>,
    /// Present for every voice channel (possibly with no participants).
    pub voice: Vec<VoiceChannelStateDto>,
}
