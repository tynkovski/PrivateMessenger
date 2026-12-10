//! File and avatar DTOs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FileDto {
    pub id: i64,
    pub kind: String,
    pub content_type: String,
    pub size: i64,
    pub original_name: String,
    pub url: String,
    /// Upload time in Unix milliseconds.
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SetAvatarRequest {
    pub file_id: Option<i64>,
}
