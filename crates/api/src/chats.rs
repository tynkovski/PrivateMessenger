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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateChatRequest {
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub avatar_id: Option<i64>,
    #[serde(default)]
    pub clear_avatar: Option<bool>,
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
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatDto {
    pub id: i64,
    pub kind: ChatKind,
    pub title: String,
    pub avatar_id: Option<i64>,
    pub owner_id: i64,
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

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AddMemberRequest {
    pub user_id: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetRoleRequest {
    pub role: ChatRole,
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
