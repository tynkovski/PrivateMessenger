//! Key distribution for the opaque-server E2EE model (no server-side decryption).

use crate::auth::Auth;
use crate::chats::require_member;
use crate::error::{AppError, Result};
use crate::render::render_messages;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, put};
use axum::{Json, Router};
use messenger_api::{
    BundleResponse, DeviceKeysDto, KeyUploadRequest, MessagesResponse, PendingQuery,
    PreKeyCountDto, PreKeyDto, SenderKeyDto, SenderKeyUploadRequest, SenderKeysResponse,
};
use messenger_domain::{
    DEFAULT_PENDING_LIMIT, MAX_ONE_TIME_PREKEYS_PER_UPLOAD, MAX_PENDING_LIMIT,
    MAX_SENDER_KEY_BLOB_BYTES, MAX_SENDER_KEY_DISTRIBUTIONS, clamp_limit,
};
use serde::Deserialize;
use std::time::Duration;

/// Rejects access to another user's device keys unless you share a chat with
/// them (self-access is always allowed). Prevents enumerating strangers.
async fn require_device_access(state: &AppState, auth: &Auth, user_id: i64) -> Result<()> {
    let target = state
        .store
        .user_by_id(user_id)
        .await?
        .filter(|user| !user.is_deleted())
        .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
    if target.id == auth.user.id {
        return Ok(());
    }
    if !state.store.share_chat(auth.user.id, target.id).await? {
        return Err(AppError::Forbidden(
            "you do not share a chat with this user".to_string(),
        ));
    }
    Ok(())
}

/// PQXDH Kyber public prekeys are much larger than EC keys; accept the
/// libsignal serialized sizes (Kyber768 / Kyber1024 / ML-KEM-1024) and reject
/// anything obviously wrong.
fn validate_kyber_public(value: &str) -> Result<()> {
    let bytes = messenger_crypto::decode_base64(value)
        .map_err(|error| AppError::BadRequest(format!("kyber_prekey: {error}")))?;
    if !(1000..=2000).contains(&bytes.len()) {
        return Err(AppError::BadRequest(
            "kyber_prekey has an unexpected length".to_string(),
        ));
    }
    Ok(())
}

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/e2ee/keys", put(put_keys))
        .route("/v1/e2ee/devices/{user_id}", get(devices))
        .route("/v1/e2ee/bundle/{user_id}", get(bundle))
        .route(
            "/v1/e2ee/chats/{chat_id}/sender-keys",
            get(get_sender_keys).put(put_sender_keys),
        )
        .route("/v1/e2ee/prekeys/count", get(prekey_count))
        .route("/v1/e2ee/pending", get(pending))
}

#[derive(Debug, Deserialize)]
pub struct DeviceQuery {
    pub device_id: String,
}

#[derive(Debug, Deserialize)]
pub struct SenderKeysQuery {
    pub device_id: String,
}

pub async fn put_keys(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<KeyUploadRequest>,
) -> Result<StatusCode> {
    state.check_rate(
        &format!("e2ee:write:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    messenger_crypto::validate_identity_key(&request.identity_key)
        .map_err(|error| AppError::BadRequest(format!("identity_key: {error}")))?;
    messenger_crypto::validate_prekey(&request.signed_prekey)
        .map_err(|error| AppError::BadRequest(format!("signed_prekey: {error}")))?;
    messenger_crypto::validate_signature(&request.signed_prekey_signature)
        .map_err(|error| AppError::BadRequest(format!("signed_prekey_signature: {error}")))?;
    if request.registration_id < 0 || request.registration_id > u32::MAX as i64 {
        return Err(AppError::BadRequest(
            "registration_id is out of range".to_string(),
        ));
    }
    if request.one_time_prekeys.len() > MAX_ONE_TIME_PREKEYS_PER_UPLOAD {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_ONE_TIME_PREKEYS_PER_UPLOAD} one-time prekeys per upload"
        )));
    }
    for prekey in &request.one_time_prekeys {
        if prekey.id < 0 {
            return Err(AppError::BadRequest(
                "prekey ids must be non-negative".to_string(),
            ));
        }
        messenger_crypto::validate_prekey(&prekey.public_key)
            .map_err(|error| AppError::BadRequest(format!("one_time_prekey: {error}")))?;
    }

    match (
        request.kyber_prekey.as_deref(),
        request.kyber_prekey_id,
        request.kyber_prekey_signature.as_deref(),
    ) {
        (None, None, None) => {}
        (Some(public), Some(_id), Some(signature)) => {
            validate_kyber_public(public)?;
            messenger_crypto::validate_signature(signature).map_err(|error| {
                AppError::BadRequest(format!("kyber_prekey_signature: {error}"))
            })?;
        }
        _ => {
            return Err(AppError::BadRequest(
                "kyber prekey fields must be provided together".to_string(),
            ));
        }
    }

    state
        .store
        .upsert_device_keys(
            auth.user.id,
            auth.device_pk,
            &request.identity_key,
            request.registration_id,
            request.signed_prekey_id,
            &request.signed_prekey,
            &request.signed_prekey_signature,
            request.kyber_prekey_id,
            request.kyber_prekey.as_deref(),
            request.kyber_prekey_signature.as_deref(),
        )
        .await?;
    let keys: Vec<(i64, String)> = request
        .one_time_prekeys
        .into_iter()
        .map(|prekey| (prekey.id, prekey.public_key))
        .collect();
    state
        .store
        .add_one_time_prekeys(auth.user.id, auth.device_pk, &keys)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn devices(
    State(state): State<AppState>,
    auth: Auth,
    Path(user_id): Path<i64>,
) -> Result<Json<Vec<DeviceKeysDto>>> {
    state.check_rate(
        &format!("e2ee:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    require_device_access(&state, &auth, user_id).await?;
    let rows = state.store.device_keys_for_user(user_id).await?;
    let response = rows
        .into_iter()
        .map(|row| DeviceKeysDto {
            user_id: row.user_id,
            device_id: row.device_id,
            registration_id: row.registration_id,
            identity_key: row.identity_key,
            signed_prekey_id: row.signed_prekey_id,
            signed_prekey: row.signed_prekey,
            signed_prekey_signature: row.signed_prekey_sig,
            kyber_prekey_id: row.kyber_prekey_id,
            kyber_prekey: row.kyber_prekey,
            kyber_prekey_signature: row.kyber_prekey_sig,
        })
        .collect();
    Ok(Json(response))
}

pub async fn bundle(
    State(state): State<AppState>,
    auth: Auth,
    Path(user_id): Path<i64>,
    Query(query): Query<DeviceQuery>,
) -> Result<Json<BundleResponse>> {
    state.check_rate(
        &format!("e2ee:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    // Bound prekey exhaustion: one bundle fetch consumes one one-time prekey.
    state.check_rate(
        &format!("bundle:{}:{}", auth.user.id, user_id),
        state.settings.rate_bundle_per_hour,
        Duration::from_secs(3600),
    )?;
    require_device_access(&state, &auth, user_id).await?;
    let device_pk = state
        .store
        .device_pk(user_id, &query.device_id)
        .await?
        .ok_or_else(|| AppError::NotFound("device not found".to_string()))?;
    let keys = state
        .store
        .device_keys_one(user_id, device_pk)
        .await?
        .ok_or_else(|| AppError::NotFound("device has no published keys".to_string()))?;
    let one_time_prekey = state
        .store
        .consume_one_time_prekey(user_id, device_pk)
        .await?
        .map(|prekey| PreKeyDto {
            id: prekey.key_id,
            public_key: prekey.public_key,
        });
    Ok(Json(BundleResponse {
        user_id: keys.user_id,
        device_id: keys.device_id,
        registration_id: keys.registration_id,
        identity_key: keys.identity_key,
        signed_prekey_id: keys.signed_prekey_id,
        signed_prekey: keys.signed_prekey,
        signed_prekey_signature: keys.signed_prekey_sig,
        kyber_prekey_id: keys.kyber_prekey_id,
        kyber_prekey: keys.kyber_prekey,
        kyber_prekey_signature: keys.kyber_prekey_sig,
        one_time_prekey,
    }))
}

pub async fn put_sender_keys(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
    Json(request): Json<SenderKeyUploadRequest>,
) -> Result<StatusCode> {
    state.check_rate(
        &format!("e2ee:write:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    require_member(&state, chat_id, auth.user.id).await?;
    // Sender keys must be published by the device that owns the session; a
    // compromised session cannot overwrite another device's keys.
    if request.sender_device_id != auth.device_external_id {
        return Err(AppError::Forbidden(
            "sender device does not match the session".to_string(),
        ));
    }
    if request.distributions.len() > MAX_SENDER_KEY_DISTRIBUTIONS {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_SENDER_KEY_DISTRIBUTIONS} distributions per upload"
        )));
    }
    let sender_device_pk = auth.device_pk;
    // One query for membership instead of one per recipient.
    let members: std::collections::HashSet<i64> =
        state.store.member_ids(chat_id).await?.into_iter().collect();

    let mut distributions = Vec::with_capacity(request.distributions.len());
    for distribution in request.distributions {
        if !members.contains(&distribution.recipient_user_id) {
            return Err(AppError::Forbidden(
                "recipient is not a member of this chat".to_string(),
            ));
        }
        let recipient_device_pk = state
            .store
            .device_pk(
                distribution.recipient_user_id,
                &distribution.recipient_device_id,
            )
            .await?
            .ok_or_else(|| AppError::NotFound("recipient device not found".to_string()))?;
        messenger_crypto::validate_blob(&distribution.blob, MAX_SENDER_KEY_BLOB_BYTES)
            .map_err(|error| AppError::BadRequest(format!("sender key blob: {error}")))?;
        distributions.push((
            distribution.recipient_user_id,
            recipient_device_pk,
            distribution.blob,
        ));
    }

    state
        .store
        .put_sender_keys(chat_id, auth.user.id, sender_device_pk, &distributions)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn get_sender_keys(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
    Query(query): Query<SenderKeysQuery>,
) -> Result<Json<SenderKeysResponse>> {
    state.check_rate(
        &format!("e2ee:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    require_member(&state, chat_id, auth.user.id).await?;
    // Only the session's own device may read its sender keys.
    if query.device_id != auth.device_external_id {
        return Err(AppError::Forbidden(
            "device does not match the session".to_string(),
        ));
    }
    let device_pk = auth.device_pk;
    let rows = state
        .store
        .sender_keys_for_device(chat_id, auth.user.id, device_pk)
        .await?;
    let sender_keys = rows
        .into_iter()
        .map(|row| SenderKeyDto {
            sender_user_id: row.sender_user_id,
            sender_device_id: row.sender_device_id,
            blob: row.blob,
        })
        .collect();
    Ok(Json(SenderKeysResponse {
        chat_id,
        sender_keys,
    }))
}

pub async fn pending(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<PendingQuery>,
) -> Result<Json<MessagesResponse>> {
    let limit = clamp_limit(query.limit, DEFAULT_PENDING_LIMIT, MAX_PENDING_LIMIT);
    let mut rows = state
        .store
        .pending_messages(auth.user.id, auth.device_pk, limit + 1)
        .await?;
    let has_more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let messages = render_messages(&state, rows, auth.device_pk, auth.user.id).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

/// Remaining one-time prekeys for the calling device, so clients know when to
/// top them up with `PUT /v1/e2ee/keys`.
pub async fn prekey_count(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<PreKeyCountDto>> {
    state.check_rate(
        &format!("e2ee:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let count = state
        .store
        .one_time_prekey_count(auth.user.id, auth.device_pk)
        .await?;
    Ok(Json(PreKeyCountDto {
        device_id: auth.device_external_id.clone(),
        count,
    }))
}
