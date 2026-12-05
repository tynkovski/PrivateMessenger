//! Access-token signing, refresh-token generation and hashing.

use crate::error::{AppError, Result};
use crate::settings::Settings;
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use jsonwebtoken::{Algorithm, DecodingKey, EncodingKey, Header, Validation, decode, encode};
use messenger_domain::now_ms;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct Claims {
    pub sub: i64,
    pub sid: i64,
    pub did: i64,
    pub iat: i64,
    pub exp: i64,
}

pub(super) fn sign_access(
    settings: &Settings,
    user_id: i64,
    session_id: i64,
    device_pk: i64,
) -> Result<String> {
    let now = now_ms() / 1000;
    let claims = Claims {
        sub: user_id,
        sid: session_id,
        did: device_pk,
        iat: now,
        exp: now + settings.access_ttl,
    };
    encode(
        &Header::default(),
        &claims,
        &EncodingKey::from_secret(settings.secret_key.as_bytes()),
    )
    .map_err(|error| AppError::internal(format!("jwt encode failed: {error}")))
}

pub(super) fn decode_access(settings: &Settings, token: &str) -> Result<Claims> {
    let mut validation = Validation::new(Algorithm::HS256);
    validation.leeway = 5;
    decode::<Claims>(
        token,
        &DecodingKey::from_secret(settings.secret_key.as_bytes()),
        &validation,
    )
    .map(|data| data.claims)
    .map_err(|_| AppError::Unauthorized("invalid or expired token".to_string()))
}

pub(super) fn random_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

pub(super) fn hash_token(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}
