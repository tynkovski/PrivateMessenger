//! Message and reaction DTOs.

use crate::files::FileDto;
use messenger_domain::MessageStatus;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct NewMessage {
    #[serde(default)]
    pub client_id: Option<String>,
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub sender_key_id: Option<String>,
    /// Legacy single reply target. New clients should use [`Self::reply_to_ids`],
    /// which supports replying to several messages at once. Both fields are
    /// merged (duplicates removed) when present.
    #[serde(default)]
    pub reply_to: Option<i64>,
    /// Messages this message replies to. May reference several messages in the
    /// same chat (or, for comments, several comments in the same thread).
    #[serde(default)]
    pub reply_to_ids: Vec<i64>,
    /// When set, this message is a comment on the given channel post. Comments
    /// are only accepted in channel chats that have comments enabled.
    #[serde(default)]
    pub comment_on: Option<i64>,
    #[serde(default)]
    pub attachment_ids: Vec<i64>,
    /// Per-recipient-device ciphertexts. Every message must address at least one
    /// device; the server stores one opaque copy per device and never a shared
    /// ciphertext.
    #[serde(default)]
    pub envelopes: Vec<MessageEnvelopeInput>,
}

impl NewMessage {
    /// Distinct reply targets in order: the legacy single `reply_to` first,
    /// followed by `reply_to_ids` with duplicates removed.
    pub fn reply_targets(&self) -> Vec<i64> {
        let mut targets = Vec::with_capacity(self.reply_to_ids.len() + 1);
        if let Some(id) = self.reply_to {
            targets.push(id);
        }
        for &id in &self.reply_to_ids {
            if !targets.contains(&id) {
                targets.push(id);
            }
        }
        targets
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SendMessagesRequest {
    pub messages: Vec<NewMessage>,
}

/// Batch delivery/read acknowledgements from one device.
///
/// `delivered` marks messages that reached this device. `read` additionally
/// marks them as read and implies delivery; it is ignored when the caller has
/// disabled read receipts in their privacy settings.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct MessageAckRequest {
    #[serde(default)]
    pub delivered: Vec<i64>,
    #[serde(default)]
    pub read: Vec<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EditMessageRequest {
    #[serde(default)]
    pub content_type: Option<String>,
    #[serde(default)]
    pub sender_key_id: Option<String>,
    /// Replacement per-device ciphertexts (mirrors [`NewMessage::envelopes`]).
    #[serde(default)]
    pub envelopes: Vec<MessageEnvelopeInput>,
}

/// One ciphertext addressed to a specific recipient device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MessageEnvelopeInput {
    pub recipient_user_id: i64,
    pub device_id: String,
    pub ciphertext: String,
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
    /// External device id (`devices.device_id`) of the device that created the
    /// message. Recipients use it to address the sender's Signal session when
    /// decrypting. `null` for pre-migration messages and deleted devices.
    pub sender_device_id: Option<String>,
    pub client_id: Option<String>,
    pub ciphertext: String,
    pub content_type: String,
    pub sender_key_id: Option<String>,
    /// First reply target, kept for clients that predate multi-reply support.
    /// Equal to `reply_to_ids.first()`.
    pub reply_to: Option<i64>,
    /// Every message this message replies to, in reply order.
    pub reply_to_ids: Vec<i64>,
    /// Aggregate receipt state for a message the viewer sent. `null` for
    /// messages sent by someone else (and for deleted messages).
    pub status: Option<MessageStatus>,
    /// `Some(post_id)` when this message is a comment on a channel post.
    pub comment_on: Option<i64>,
    /// Number of non-deleted comments on this top-level post (0 for comments).
    pub comment_count: i64,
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
