//! E2EE prekey and sender-key DTOs.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreKeyDto {
    pub id: i64,
    pub public_key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct KeyUploadRequest {
    pub identity_key: String,
    pub registration_id: i64,
    pub signed_prekey_id: i64,
    pub signed_prekey: String,
    pub signed_prekey_signature: String,
    /// PQXDH Kyber prekey (opaque serialized public key). Optional so older
    /// clients that only publish EC keys keep working.
    #[serde(default)]
    pub kyber_prekey_id: Option<i64>,
    #[serde(default)]
    pub kyber_prekey: Option<String>,
    #[serde(default)]
    pub kyber_prekey_signature: Option<String>,
    #[serde(default)]
    pub one_time_prekeys: Vec<PreKeyDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeviceKeysDto {
    pub user_id: i64,
    pub device_id: String,
    pub registration_id: i64,
    pub identity_key: String,
    pub signed_prekey_id: i64,
    pub signed_prekey: String,
    pub signed_prekey_signature: String,
    #[serde(default)]
    pub kyber_prekey_id: Option<i64>,
    #[serde(default)]
    pub kyber_prekey: Option<String>,
    #[serde(default)]
    pub kyber_prekey_signature: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BundleResponse {
    pub user_id: i64,
    pub device_id: String,
    pub registration_id: i64,
    pub identity_key: String,
    pub signed_prekey_id: i64,
    pub signed_prekey: String,
    pub signed_prekey_signature: String,
    #[serde(default)]
    pub kyber_prekey_id: Option<i64>,
    #[serde(default)]
    pub kyber_prekey: Option<String>,
    #[serde(default)]
    pub kyber_prekey_signature: Option<String>,
    pub one_time_prekey: Option<PreKeyDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SenderKeyDistributionDto {
    pub recipient_user_id: i64,
    pub recipient_device_id: String,
    pub blob: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SenderKeyUploadRequest {
    pub sender_device_id: String,
    #[serde(default)]
    pub distributions: Vec<SenderKeyDistributionDto>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SenderKeyDto {
    pub sender_user_id: i64,
    pub sender_device_id: String,
    pub blob: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SenderKeysResponse {
    pub chat_id: i64,
    pub sender_keys: Vec<SenderKeyDto>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PendingQuery {
    #[serde(default)]
    pub limit: Option<i64>,
}

/// One-time prekeys still available for the calling device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PreKeyCountDto {
    pub device_id: String,
    pub count: i64,
}
