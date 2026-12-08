//! Sealed-sender endpoints (Signal-style anonymous delivery).
//!
//! Two halves:
//!
//! * **Authenticated setup** — a user publishes the digest of an unidentified
//!   access key and fetches a server-signed sender certificate.
//! * **Anonymous delivery** — anyone holding a recipient's access key can
//!   submit opaque, pre-sealed envelopes without a bearer token. The server
//!   learns neither the sender nor the conversation; it only routes to the
//!   recipient's devices.
//!
//! The access key is derived on the clients from a shared profile key and is
//! shared out-of-band (Signal does this inside the encrypted channel). The
//! server stores only `SHA-256(key)`.

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::events;
use crate::ratelimit::ClientIp;
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use messenger_api::{
    AccessKeyUpload, RootKeyResponse, SealedMessageDto, SealedPendingQuery, SealedPendingResponse,
    SealedSendRequest, SenderCertificateResponse,
};
use messenger_crypto::{decode_base64, hash_access_key, verify_access_key};
use messenger_domain::{
    DEFAULT_SEALED_PENDING_LIMIT, MAX_DEVICE_ID_LEN, MAX_SEALED_ENVELOPE_BYTES,
    MAX_SEALED_ENVELOPES_PER_SEND, MAX_SEALED_PENDING_LIMIT, clamp_limit, now_ms,
    validate_client_id, validate_content_type,
};
use messenger_store::SealedInsert;
use std::collections::HashSet;
use std::time::Duration;

/// Content type used when a client does not specify one.
const SEALED_CONTENT_TYPE: &str = "sealed.signal.v1";

/// Length of an unidentified access key in bytes.
const ACCESS_KEY_LEN: usize = 32;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/v1/sealed/access-key",
            put(put_access_key).delete(delete_access_key),
        )
        .route("/v1/sealed/root-key", get(root_key))
        .route("/v1/sealed/sender-certificate", get(sender_certificate))
        .route("/v1/sealed/messages", post(send))
        .route("/v1/sealed/messages/pending", get(pending))
        .route("/v1/sealed/messages/{id}/ack", post(ack))
}

fn ensure_enabled(state: &AppState) -> Result<()> {
    if state.settings.sealed_sender_enabled {
        Ok(())
    } else {
        Err(AppError::NotFound("sealed sender is disabled".to_string()))
    }
}

fn decode_access_key(raw: &str) -> Result<Vec<u8>> {
    let bytes =
        decode_base64(raw).map_err(|error| AppError::BadRequest(format!("access_key: {error}")))?;
    if bytes.len() != ACCESS_KEY_LEN {
        return Err(AppError::BadRequest(format!(
            "access_key must decode to {ACCESS_KEY_LEN} bytes"
        )));
    }
    Ok(bytes)
}

fn validate_envelope(envelope: &messenger_api::SealedEnvelope) -> Result<()> {
    if envelope.device_id.is_empty() || envelope.device_id.len() > MAX_DEVICE_ID_LEN {
        return Err(AppError::BadRequest(format!(
            "device_id must be 1..={MAX_DEVICE_ID_LEN} bytes"
        )));
    }
    validate_client_id(&envelope.client_id).map_err(AppError::BadRequest)?;
    let content_type = envelope
        .content_type
        .as_deref()
        .unwrap_or(SEALED_CONTENT_TYPE);
    validate_content_type(content_type).map_err(AppError::BadRequest)?;
    messenger_crypto::validate_blob(&envelope.ciphertext, MAX_SEALED_ENVELOPE_BYTES)
        .map_err(|error| AppError::BadRequest(format!("ciphertext: {error}")))?;
    Ok(())
}

/// Publishes the digest of the caller's unidentified access key, enabling
/// sealed delivery to them.
pub async fn put_access_key(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<AccessKeyUpload>,
) -> Result<StatusCode> {
    ensure_enabled(&state)?;
    state.check_rate(
        &format!("e2ee:write:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let access_key = decode_access_key(&request.access_key)?;
    let digest = hash_access_key(&access_key);
    state
        .store
        .set_unidentified_access_key(auth.user.id, &digest)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// Disables inbound sealed delivery for the caller.
pub async fn delete_access_key(State(state): State<AppState>, auth: Auth) -> Result<StatusCode> {
    ensure_enabled(&state)?;
    state
        .store
        .clear_unidentified_access_key(auth.user.id)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The long-term root key clients pin to verify sender-certificate chains.
pub async fn root_key(State(state): State<AppState>) -> Result<Json<RootKeyResponse>> {
    ensure_enabled(&state)?;
    Ok(Json(RootKeyResponse {
        root_public_key: STANDARD.encode(state.sealed.root_public_key()),
    }))
}

/// Mints a short-lived sender certificate bound to the caller's device and
/// published identity key.
pub async fn sender_certificate(
    State(state): State<AppState>,
    auth: Auth,
) -> Result<Json<SenderCertificateResponse>> {
    ensure_enabled(&state)?;
    state.check_rate(
        &format!("e2ee:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let keys = state
        .store
        .device_keys_one(auth.user.id, auth.device_pk)
        .await?
        .ok_or_else(|| {
            AppError::BadRequest(
                "publish E2EE keys before requesting a sender certificate".to_string(),
            )
        })?;
    let identity_key = decode_base64(&keys.identity_key)
        .map_err(|error| AppError::BadRequest(format!("identity_key: {error}")))?;

    let now = now_ms();
    let ttl = state.settings.sealed_sender_cert_ttl_secs.max(1);
    let expires_at = now.saturating_add(ttl.saturating_mul(1000));
    let certificate = state
        .sealed
        .sender_certificate(
            auth.user.id,
            &auth.device_external_id,
            &identity_key,
            now,
            expires_at,
            state.settings.sealed_server_cert_ttl_secs,
        )
        .map_err(|error| AppError::Internal(format!("cannot build sender certificate: {error}")))?;

    Ok(Json(SenderCertificateResponse {
        certificate: STANDARD.encode(certificate),
        root_public_key: STANDARD.encode(state.sealed.root_public_key()),
        expires_at,
    }))
}

/// Anonymous submission. Authorised solely by the recipient's unidentified
/// access key; no bearer token is required or accepted.
pub async fn send(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(request): Json<SealedSendRequest>,
) -> Result<StatusCode> {
    ensure_enabled(&state)?;

    // Rate-limit by client IP. Unlike authenticated routes we cannot key on a
    // sender identity here (we never learn it).
    let ip_key = ip
        .map(|value| value.to_string())
        .unwrap_or_else(|| "unknown".to_string());
    state.check_rate(
        &format!("sealed:{ip_key}"),
        state.settings.rate_sealed_per_min,
        Duration::from_secs(60),
    )?;

    if request.envelopes.is_empty() || request.envelopes.len() > MAX_SEALED_ENVELOPES_PER_SEND {
        return Err(AppError::BadRequest(format!(
            "send between 1 and {MAX_SEALED_ENVELOPES_PER_SEND} envelopes"
        )));
    }

    let now = now_ms();
    let recipient = state
        .store
        .user_by_id(request.recipient_user_id)
        .await?
        .filter(|user| !user.is_deleted() && !user.is_suspended(now))
        .ok_or_else(|| AppError::NotFound("recipient not found".to_string()))?;

    // Unify "no access key published" and "wrong key" into one response so the
    // endpoint does not reveal whether a recipient has sealed delivery enabled.
    let stored_hash = state
        .store
        .unidentified_access_key_hash(recipient.id)
        .await?;
    let access_key = decode_access_key(&request.access_key)?;
    let authorized = stored_hash
        .as_deref()
        .map(|hash| verify_access_key(hash, &access_key))
        .unwrap_or(false);
    if !authorized {
        return Err(AppError::Forbidden(
            "invalid sealed sender credentials".to_string(),
        ));
    }

    let mut seen: HashSet<(String, String)> = HashSet::new();
    let mut inserts = Vec::with_capacity(request.envelopes.len());
    let mut device_ids = Vec::with_capacity(request.envelopes.len());
    for envelope in &request.envelopes {
        validate_envelope(envelope)?;
        if !seen.insert((envelope.device_id.clone(), envelope.client_id.clone())) {
            return Err(AppError::BadRequest(
                "duplicate client_id for a device".to_string(),
            ));
        }
        let device_pk = state
            .store
            .device_pk(recipient.id, &envelope.device_id)
            .await?
            .ok_or_else(|| AppError::NotFound("recipient device not found".to_string()))?;
        device_ids.push(envelope.device_id.clone());
        inserts.push(SealedInsert {
            recipient_device_pk: device_pk,
            client_id: envelope.client_id.clone(),
            content_type: envelope
                .content_type
                .clone()
                .unwrap_or_else(|| SEALED_CONTENT_TYPE.to_string()),
            ciphertext: envelope.ciphertext.clone(),
        });
    }

    // Bound the per-device queue so an anonymous sender cannot exhaust the
    // recipient's storage. Each request adds at most MAX_SEALED_ENVELOPES_PER_SEND
    // rows, so checking before insert keeps the queue near the cap.
    let cap = state.settings.max_sealed_pending_per_device;
    if cap > 0 {
        let mut checked = HashSet::new();
        for insert in &inserts {
            if checked.insert(insert.recipient_device_pk) {
                let pending = state
                    .store
                    .count_pending_sealed_messages(insert.recipient_device_pk)
                    .await?;
                if pending >= cap {
                    return Err(AppError::TooManyRequests(
                        "recipient sealed mailbox is full".to_string(),
                    ));
                }
            }
        }
    }

    let outcomes = state
        .store
        .insert_sealed_messages(recipient.id, now, &inserts)
        .await?;

    for ((outcome, insert), device_id) in outcomes.iter().zip(inserts.iter()).zip(device_ids.iter())
    {
        if !outcome.created {
            continue;
        }
        let dto = SealedMessageDto {
            id: outcome.id,
            device_id: device_id.clone(),
            client_id: insert.client_id.clone(),
            content_type: insert.content_type.clone(),
            ciphertext: insert.ciphertext.clone(),
            created_at: now,
        };
        events::broadcast_user(&state, recipient.id, events::sealed_new(&dto));
    }

    // Devices that just received a new sealed envelope are woken with a
    // generic data push when they have no live WebSocket.
    let push_devices: Vec<i64> = outcomes
        .iter()
        .zip(inserts.iter())
        .filter(|(outcome, _)| outcome.created)
        .map(|(_, insert)| insert.recipient_device_pk)
        .collect();
    state
        .push
        .spawn_notify_sealed(&state, recipient.id, push_devices);

    Ok(StatusCode::ACCEPTED)
}

/// Undelivered envelopes for the caller's device.
pub async fn pending(
    State(state): State<AppState>,
    auth: Auth,
    Query(query): Query<SealedPendingQuery>,
) -> Result<Json<SealedPendingResponse>> {
    ensure_enabled(&state)?;
    state.check_rate(
        &format!("sealed:read:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let limit = clamp_limit(
        query.limit,
        DEFAULT_SEALED_PENDING_LIMIT,
        MAX_SEALED_PENDING_LIMIT,
    );
    let mut rows = state
        .store
        .pending_sealed_messages(auth.device_pk, limit + 1)
        .await?;
    let has_more = rows.len() as i64 > limit;
    rows.truncate(limit as usize);
    let messages = rows
        .into_iter()
        .map(|row| SealedMessageDto {
            id: row.id,
            device_id: auth.device_external_id.clone(),
            client_id: row.client_id,
            content_type: row.content_type,
            ciphertext: row.ciphertext,
            created_at: row.created_at,
        })
        .collect();
    Ok(Json(SealedPendingResponse { messages, has_more }))
}

/// Acknowledges (removes from the queue) one of the caller's envelopes.
pub async fn ack(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    ensure_enabled(&state)?;
    state.check_rate(
        &format!("sealed:ack:{}", auth.user.id),
        state.settings.rate_e2ee_per_min,
        Duration::from_secs(60),
    )?;
    let acknowledged = state.store.ack_sealed_message(id, auth.device_pk).await?;
    if !acknowledged {
        return Err(AppError::NotFound("sealed message not found".to_string()));
    }
    Ok(StatusCode::NO_CONTENT)
}
