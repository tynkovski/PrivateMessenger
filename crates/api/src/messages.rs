//! Message and reaction DTOs.

use crate::files::FileDto;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewMessage {
    #[serde(default)]
    pub client_id: Option<String>,
    pub ciphertext: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub sender_key_id: Option<String>,
    #[serde(default)]
    pub reply_to: Option<i64>,
    #[serde(default)]
    pub attachment_ids: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessagesRequest {
    pub messages: Vec<NewMessage>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditMessageRequest {
    pub ciphertext: String,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub sender_key_id: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MessagePageQuery {
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub before: Option<i64>,
    #[serde(default)]
    pub after: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessagesResponse {
    pub messages: Vec<MessageDto>,
    pub has_more: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ReactionDto {
    pub emoji: String,
    pub users: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageDto {
    pub id: i64,
    pub chat_id: i64,
    pub sender_id: i64,
    pub client_id: Option<String>,
    pub ciphertext: String,
    pub content_type: String,
    pub sender_key_id: Option<String>,
    pub reply_to: Option<i64>,
    pub attachments: Vec<FileDto>,
    pub reactions: Vec<ReactionDto>,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub deleted_at: Option<i64>,
    pub pinned_at: Option<i64>,
    pub pinned_by: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageReactionsDto {
    pub message_id: i64,
    pub reactions: Vec<ReactionDto>,
}
