//! Chat, membership and role DTOs.

use crate::messages::MessageDto;
use messenger_domain::{ChatKind, ChatRole};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateChatRequest {
    pub kind: ChatKind,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub member_ids: Vec<i64>,
    /// Public @username for a channel. Setting it makes the channel discoverable
    /// and joinable via `/v1/channels/{username}/join`.
    #[serde(default)]
    pub username: Option<String>,
    /// Channel comments toggle (defaults to on). Ignored for non-channel chats.
    #[serde(default)]
    pub comments_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateChatRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub avatar_id: Option<i64>,
    #[serde(default)]
    pub clear_avatar: Option<bool>,
    /// Set or change the public @username of a channel.
    #[serde(default)]
    pub username: Option<String>,
    #[serde(default)]
    pub clear_username: Option<bool>,
    /// Enable or disable comments on a channel.
    #[serde(default)]
    pub comments_enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MemberDto {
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
pub struct ChatDto {
    pub id: i64,
    pub kind: ChatKind,
    pub title: String,
    pub avatar_id: Option<i64>,
    pub owner_id: i64,
    /// Public @username (channels only, lowercase, without the leading `@`).
    pub username: Option<String>,
    /// Whether subscribers may comment on channel posts.
    pub comments_enabled: bool,
    pub created_at: i64,
    pub updated_at: i64,
    pub role: ChatRole,
    pub member_count: i64,
    pub last_message: Option<MessageDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatDetailDto {
    #[serde(flatten)]
    pub chat: ChatDto,
    pub members: Vec<MemberDto>,
}

/// Public channel information returned by `GET /v1/channels/{username}`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelInfoDto {
    pub id: i64,
    pub title: String,
    pub username: String,
    pub avatar_id: Option<i64>,
    pub owner_id: i64,
    pub created_at: i64,
    pub member_count: i64,
    pub comments_enabled: bool,
    /// Whether the caller is already subscribed.
    pub is_member: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddMemberRequest {
    pub user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetRoleRequest {
    pub role: ChatRole,
}

/// Mute a member until `expires_at` (Unix ms). A `null` expiry means the mute
/// is indefinite; use the `DELETE` variant to lift a mute.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MuteMemberRequest {
    #[serde(default)]
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TransferOwnershipRequest {
    pub user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ListChatsQuery {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub before_ts: Option<i64>,
    #[serde(default)]
    pub before_id: Option<i64>,
}
