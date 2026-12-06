//! Structural validation for opaque E2EE material.
//!
//! The server is an "opaque server" (plan §1): it never holds private keys and
//! never decrypts anything. It only checks that what clients upload looks like
//! well-formed public key material, so that a buggy client cannot poison the
//! prekey store. Actual Signal protocol work happens on the clients.

use base64::Engine;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};

mod sealed;

pub use sealed::{
    SEALED_SENDER_CERT_VERSION, SealedSenderKeys, SenderCertificate, hash_access_key,
    verify_access_key, verify_sender_certificate,
};

#[derive(Debug, thiserror::Error)]
pub enum CryptoError {
    #[error("invalid base64: {0}")]
    Base64(String),
    #[error("invalid key length: expected {expected} bytes, got {actual}")]
    Length { expected: usize, actual: usize },
    #[error("blob is too large: {0} bytes (max {1})")]
    TooLarge(usize, usize),
    #[error("value is empty")]
    Empty,
    #[error("key rejected: {0}")]
    KeyRejected(String),
    #[error("invalid certificate: {0}")]
    BadCertificate(String),
}

/// Decodes base64 accepting both the standard and URL-safe alphabets, with or
/// without padding. Clients in the wild use all four flavours.
pub fn decode_base64(input: &str) -> Result<Vec<u8>, CryptoError> {
    let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
    if cleaned.is_empty() {
        return Err(CryptoError::Empty);
    }
    for engine in [&STANDARD, &STANDARD_NO_PAD, &URL_SAFE, &URL_SAFE_NO_PAD] {
        if let Ok(bytes) = engine.decode(cleaned.as_bytes()) {
            return Ok(bytes);
        }
    }
    Err(CryptoError::Base64(input.chars().take(16).collect()))
}

fn check_len(bytes: Vec<u8>, expected: &[usize]) -> Result<Vec<u8>, CryptoError> {
    if expected.contains(&bytes.len()) {
        Ok(bytes)
    } else {
        Err(CryptoError::Length {
            expected: expected[0],
            actual: bytes.len(),
        })
    }
}

/// Signal identity keys are 33 bytes (type byte + 32-byte Curve25519 key), but
/// some clients send the bare 32-byte key. Accept both.
pub fn validate_identity_key(input: &str) -> Result<Vec<u8>, CryptoError> {
    check_len(decode_base64(input)?, &[32, 33])
}

/// Prekeys, signed prekeys and sender-key payload public parts: 32 bytes.
pub fn validate_prekey(input: &str) -> Result<Vec<u8>, CryptoError> {
    check_len(decode_base64(input)?, &[32])
}

/// ECDSA/XEdDSA signatures: 64 bytes.
pub fn validate_signature(input: &str) -> Result<Vec<u8>, CryptoError> {
    check_len(decode_base64(input)?, &[64])
}

/// Generic opaque blob (sender-key distribution message, ciphertext envelope).
pub fn validate_blob(input: &str, max_bytes: usize) -> Result<Vec<u8>, CryptoError> {
    let bytes = decode_base64(input)?;
    if bytes.len() > max_bytes {
        return Err(CryptoError::TooLarge(bytes.len(), max_bytes));
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_urlsafe_and_standard() {
        let raw = [7u8; 32];
        let standard = base64::engine::general_purpose::STANDARD.encode(raw);
        let urlsafe = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(raw);
        assert_eq!(validate_prekey(&standard).unwrap(), raw.to_vec());
        assert_eq!(validate_prekey(&urlsafe).unwrap(), raw.to_vec());
    }

    #[test]
    fn rejects_wrong_length() {
        let raw = [1u8; 10];
        let encoded = base64::engine::general_purpose::STANDARD.encode(raw);
        assert!(validate_prekey(&encoded).is_err());
    }

    #[test]
    fn identity_accepts_32_and_33() {
        let short = base64::engine::general_purpose::STANDARD.encode([1u8; 32]);
        let long = base64::engine::general_purpose::STANDARD.encode([1u8; 33]);
        assert!(validate_identity_key(&short).is_ok());
        assert!(validate_identity_key(&long).is_ok());
    }
}
