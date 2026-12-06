//! User profile, privacy and search DTOs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PrivacyDto {
    pub avatar: bool,
    pub bio: bool,
    pub presence: bool,
    pub last_seen: bool,
    pub read_receipts: bool,
    pub search: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UserDto {
    pub id: i64,
    pub username: String,
    pub display_name: String,
    pub bio: Option<String>,
    pub avatar_id: Option<i64>,
    pub online: Option<bool>,
    pub last_seen: Option<i64>,
    pub created_at: i64,
    pub blocked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MeDto {
    #[serde(flatten)]
    pub user: UserDto,
    pub is_admin: bool,
    pub suspended_until: Option<i64>,
    pub privacy: PrivacyDto,
    pub device_id: String,
}

/// One of the caller's own devices.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MyDeviceDto {
    pub device_id: String,
    pub name: String,
    pub created_at: i64,
    pub last_seen: i64,
    /// True for the device backing the current session.
    pub current: bool,
    /// True once the device has published E2EE keys and can receive envelopes.
    pub has_keys: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BlockedUserDto {
    pub user_id: i64,
    pub username: String,
    pub display_name: String,
    pub blocked_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateMeRequest {
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub bio: Option<String>,
    #[serde(default)]
    pub avatar_id: Option<i64>,
    #[serde(default)]
    pub clear_avatar: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PrivacyRequest {
    #[serde(default)]
    pub avatar: Option<bool>,
    #[serde(default)]
    pub bio: Option<bool>,
    #[serde(default)]
    pub presence: Option<bool>,
    #[serde(default)]
    pub last_seen: Option<bool>,
    #[serde(default)]
    pub read_receipts: Option<bool>,
    #[serde(default)]
    pub search: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SearchQuery {
    #[serde(default)]
    pub q: String,
    #[serde(default)]
    pub limit: Option<i64>,
}
