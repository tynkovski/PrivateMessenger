//! Sealed-sender DTOs.
//!
//! The wire shapes here are deliberately minimal: the server treats every
//! `ciphertext` as opaque and never learns the sender. See `docs/api.md`
//! ("Sealed sender") for the protocol overview.

use serde::{Deserialize, Serialize};

/// Publishes (or replaces) the caller's unidentified access key digest.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccessKeyUpload {
    pub access_key: String,
}

/// Public pin for verifying sender-certificate chains.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RootKeyResponse {
    pub root_public_key: String,
}

/// A freshly minted sender certificate for the caller's device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SenderCertificateResponse {
    pub certificate: String,
    pub root_public_key: String,
    pub expires_at: i64,
}

/// One opaque envelope addressed to a single recipient device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedEnvelope {
    pub device_id: String,
    pub client_id: String,
    #[serde(default)]
    pub content_type: Option<String>,
    pub ciphertext: String,
}

/// Anonymous submission: no bearer token, authorised only by `access_key`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedSendRequest {
    pub recipient_user_id: i64,
    pub access_key: String,
    #[serde(default)]
    pub envelopes: Vec<SealedEnvelope>,
}

/// A sealed message as delivered to its (authenticated) recipient device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedMessageDto {
    pub id: i64,
    pub device_id: String,
    pub client_id: String,
    pub content_type: String,
    pub ciphertext: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct SealedPendingQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SealedPendingResponse {
    pub messages: Vec<SealedMessageDto>,
    pub has_more: bool,
}
