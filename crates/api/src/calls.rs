//! Calls / TURN DTOs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TurnCredentialsDto {
    pub urls: Vec<String>,
    pub username: String,
    pub credential: String,
    pub ttl: i64,
}
