//! Row types mirroring the database schema.

use messenger_domain::{ChatKind, ChatRole, GuildChannelKind};

/// A mute is active when it has a deadline in the future.
fn mute_active(muted_until: Option<i64>, now: i64) -> bool {
    muted_until.is_some_and(|until| until > now)
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct UserRow {
    pub id: i64,
    pub username: String,
    pub username_lower: String,
    pub password_hash: String,
    pub display_name: String,
    pub bio: String,
    pub avatar_id: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub suspended_until: Option<i64>,
    pub is_admin: i64,
    pub privacy_avatar: i64,
    pub privacy_bio: i64,
    pub privacy_presence: i64,
    pub privacy_last_seen: i64,
    pub privacy_read_receipts: i64,
    pub privacy_search: i64,
}

#[derive(Debug, Clone, Copy)]
pub struct PrivacyFlags {
    pub avatar: bool,
    pub bio: bool,
    pub presence: bool,
    pub last_seen: bool,
    pub read_receipts: bool,
    pub search: bool,
}

impl UserRow {
    pub fn is_admin(&self) -> bool {
        self.is_admin != 0
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn is_suspended(&self, now: i64) -> bool {
        self.suspended_until
            .map(|until| until > now)
            .unwrap_or(false)
    }

    pub fn privacy(&self) -> PrivacyFlags {
        PrivacyFlags {
            avatar: self.privacy_avatar != 0,
            bio: self.privacy_bio != 0,
            presence: self.privacy_presence != 0,
            last_seen: self.privacy_last_seen != 0,
            read_receipts: self.privacy_read_receipts != 0,
            search: self.privacy_search != 0,
        }
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceRow {
    pub id: i64,
    pub user_id: i64,
    pub device_id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
}

/// One of the caller's own devices. `has_keys` is true once the device has
/// published E2EE keys and can therefore receive per-device envelopes.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MyDeviceRow {
    pub device_pk: i64,
    pub device_id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
    pub has_keys: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PushTokenRow {
    pub user_id: i64,
    pub device_pk: i64,
    pub provider: String,
    pub token: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionAuthRow {
    pub id: i64,
    pub user_id: i64,
    pub device_pk: i64,
    pub refresh_hash: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub revoked_at: Option<i64>,
    pub device_external_id: String,
    pub device_name: String,
    pub device_last_seen: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SessionListRow {
    pub id: i64,
    pub device_id: String,
    pub device_name: String,
    pub created_at: i64,
    pub expires_at: i64,
    pub last_seen: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChatRow {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub avatar_id: Option<i64>,
    pub owner_id: i64,
    pub username: Option<String>,
    pub comments_enabled: i64,
    /// Set when this chat backs a guild text channel; such chats are managed via
    /// the guild API and hidden from the normal chat list.
    pub guild_id: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl ChatRow {
    pub fn kind(&self) -> ChatKind {
        ChatKind::parse(&self.kind).unwrap_or(ChatKind::Group)
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn comments_enabled(&self) -> bool {
        self.comments_enabled != 0
    }

    pub fn is_guild_managed(&self) -> bool {
        self.guild_id.is_some()
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ChatListRow {
    pub id: i64,
    pub kind: String,
    pub title: String,
    pub avatar_id: Option<i64>,
    pub owner_id: i64,
    pub username: Option<String>,
    pub comments_enabled: i64,
    pub guild_id: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub role: String,
    pub member_count: i64,
}

impl ChatListRow {
    pub fn kind(&self) -> ChatKind {
        ChatKind::parse(&self.kind).unwrap_or(ChatKind::Group)
    }

    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }

    pub fn comments_enabled(&self) -> bool {
        self.comments_enabled != 0
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MemberOnlyRow {
    pub chat_id: i64,
    pub user_id: i64,
    pub role: String,
    pub joined_at: i64,
    pub muted_until: Option<i64>,
}

impl MemberOnlyRow {
    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        mute_active(self.muted_until, now)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MemberRow {
    pub chat_id: i64,
    pub user_id: i64,
    pub role: String,
    pub joined_at: i64,
    pub muted_until: Option<i64>,
    pub username: String,
    pub display_name: String,
    pub avatar_id: Option<i64>,
    pub privacy_avatar: i64,
    pub privacy_presence: i64,
}

impl MemberRow {
    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        mute_active(self.muted_until, now)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildRow {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl GuildRow {
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

/// A guild together with the caller's role and aggregate counts.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildListRow {
    pub id: i64,
    pub name: String,
    pub owner_id: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
    pub role: String,
    pub member_count: i64,
    pub channel_count: i64,
}

impl GuildListRow {
    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildMemberRow {
    pub guild_id: i64,
    pub user_id: i64,
    pub role: String,
    pub joined_at: i64,
    pub muted_until: Option<i64>,
}

impl GuildMemberRow {
    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        mute_active(self.muted_until, now)
    }
}

/// Guild member joined with the user profile fields needed for DTOs.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildMemberDetailRow {
    pub guild_id: i64,
    pub user_id: i64,
    pub role: String,
    pub joined_at: i64,
    pub muted_until: Option<i64>,
    pub username: String,
    pub display_name: String,
    pub avatar_id: Option<i64>,
    pub privacy_avatar: i64,
    pub privacy_presence: i64,
}

impl GuildMemberDetailRow {
    pub fn role(&self) -> ChatRole {
        ChatRole::parse(&self.role).unwrap_or(ChatRole::Member)
    }

    pub fn is_muted(&self, now: i64) -> bool {
        mute_active(self.muted_until, now)
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildBanRow {
    pub guild_id: i64,
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub banned_by: i64,
    pub reason: String,
    pub created_at: i64,
    pub expires_at: Option<i64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct GuildChannelRow {
    pub id: i64,
    pub guild_id: i64,
    pub name: String,
    pub kind: String,
    /// Backing chat for a text channel; `None` for voice channels.
    pub chat_id: Option<i64>,
    pub position: i64,
    pub created_at: i64,
    pub updated_at: i64,
    pub deleted_at: Option<i64>,
}

impl GuildChannelRow {
    pub fn kind(&self) -> GuildChannelKind {
        GuildChannelKind::parse(&self.kind).unwrap_or(GuildChannelKind::Text)
    }

    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MessageRow {
    pub id: i64,
    pub chat_id: i64,
    pub sender_id: i64,
    pub client_id: Option<String>,
    pub content_type: String,
    pub sender_key_id: Option<String>,
    /// `Some(post_id)` when this message is a comment on a channel post;
    /// `None` for top-level messages/posts.
    pub comment_on: Option<i64>,
    pub created_at: i64,
    pub edited_at: Option<i64>,
    pub deleted_at: Option<i64>,
    pub pinned_at: Option<i64>,
    pub pinned_by: Option<i64>,
}

impl MessageRow {
    pub fn is_deleted(&self) -> bool {
        self.deleted_at.is_some()
    }

    pub fn is_comment(&self) -> bool {
        self.comment_on.is_some()
    }
}

/// Delivery/read progress for one message, aggregated across distinct
/// recipient users (the sender is never counted).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ReceiptCounts {
    /// Number of distinct recipient users addressed by the message.
    pub recipients: i64,
    /// Recipient users with at least one acknowledged device.
    pub delivered: i64,
    /// Recipient users with a visible read receipt (privacy-aware).
    pub read: i64,
}

/// A sealed-sender envelope queued for one recipient device.
///
/// There is intentionally no `sender_id` (or even `chat_id`) column: the server
/// must not learn who sent a sealed message or which conversation it belongs
/// to. Chat association lives inside the opaque `ciphertext`.
#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SealedMessageRow {
    pub id: i64,
    pub recipient_user_id: i64,
    pub recipient_device_pk: i64,
    pub client_id: String,
    pub content_type: String,
    pub ciphertext: String,
    pub created_at: i64,
    pub delivered_at: Option<i64>,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MessageAttachmentRow {
    pub message_id: i64,
    pub file_id: i64,
    pub owner_id: i64,
    pub kind: String,
    pub storage_name: String,
    pub original_name: String,
    pub content_type: String,
    pub size: i64,
    pub chat_id: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct MessageReplyRow {
    pub message_id: i64,
    pub reply_to_message_id: i64,
    pub position: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct ReactionRow {
    pub message_id: i64,
    pub user_id: i64,
    pub emoji: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct FileRow {
    pub id: i64,
    pub owner_id: i64,
    pub kind: String,
    pub storage_name: String,
    pub original_name: String,
    pub content_type: String,
    pub size: i64,
    pub chat_id: Option<i64>,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct BlockRow {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct DeviceKeysRow {
    pub user_id: i64,
    pub device_pk: i64,
    pub device_id: String,
    pub identity_key: String,
    pub registration_id: i64,
    pub signed_prekey_id: i64,
    pub signed_prekey: String,
    pub signed_prekey_sig: String,
    pub kyber_prekey_id: Option<i64>,
    pub kyber_prekey: Option<String>,
    pub kyber_prekey_sig: Option<String>,
    pub updated_at: i64,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct PreKeyRow {
    pub key_id: i64,
    pub public_key: String,
}

#[derive(Debug, Clone, sqlx::FromRow)]
pub struct SenderKeyRow {
    pub sender_user_id: i64,
    pub sender_device_id: String,
    pub blob: String,
}
