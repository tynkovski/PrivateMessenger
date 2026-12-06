//! Sealed-sender primitives: sender-certificate signing and unidentified access.
//!
//! Signal's "sealed sender" relies on a small certificate chain that lets a
//! recipient prove *who* sent an end-to-end encrypted message without the
//! server ever learning that identity:
//!
//! ```text
//! root key (pinned by clients)
//!     └── signs  ServerCertificate { validity, signer_public_key }
//!                     └── signs  SenderCertificate { sender, device, identity_key, expiry }
//! ```
//!
//! The sender certificate is placed *inside* the sealed envelope, so the relay
//! never sees it. Clients pin [`SealedSenderKeys::root_public_key`] and verify
//! the chain with [`verify_sender_certificate`] after unsealing.
//!
//! The server-side keys are derived deterministically from the deployment
//! secret, so every instance (and every restart) presents the same root and
//! signer keys without extra key management. Rotating the deployment secret
//! rotates the chain; clients re-pin the root key.
//!
//! The wire format is a simple length-prefixed binary encoding (documented on
//! each builder) rather than protobuf, so a client in any language can
//! implement it without a schema toolchain.

use aws_lc_rs::signature::{ED25519, Ed25519KeyPair, KeyPair, UnparsedPublicKey};
use sha2::{Digest, Sha256};

use crate::CryptoError;

/// Version byte prefixed to every certificate.
pub const SEALED_SENDER_CERT_VERSION: u8 = 1;

const CERT_TYPE_SENDER: u8 = 1;
const CERT_TYPE_SERVER: u8 = 2;
const PUBLIC_KEY_LEN: usize = 32;
const SIGNATURE_LEN: usize = 64;
const CLOCK_SKEW_MS: i64 = 3_600_000;
const DOMAIN_ROOT: &[u8] = b"messenger/sealed-sender/root/v1";
const DOMAIN_SIGNER: &[u8] = b"messenger/sealed-sender/signer/v1";

fn bad(context: &str) -> CryptoError {
    CryptoError::BadCertificate(context.to_string())
}

fn derive_seed(master_secret: &str, domain: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(domain);
    hasher.update(master_secret.as_bytes());
    let digest = hasher.finalize();
    let mut seed = [0u8; 32];
    seed.copy_from_slice(&digest);
    seed
}

/// Root and signer key pairs used to mint sender certificates.
pub struct SealedSenderKeys {
    root: Ed25519KeyPair,
    signer: Ed25519KeyPair,
}

impl std::fmt::Debug for SealedSenderKeys {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SealedSenderKeys")
            .field("root_public_key", &hex::encode(self.root_public_key()))
            .field("signer_public_key", &hex::encode(self.signer_public_key()))
            .finish()
    }
}

impl SealedSenderKeys {
    /// Derives the root and signer keys from the deployment secret.
    pub fn derive(master_secret: &str) -> Result<Self, CryptoError> {
        let root_seed = derive_seed(master_secret, DOMAIN_ROOT);
        let signer_seed = derive_seed(master_secret, DOMAIN_SIGNER);
        let root = Ed25519KeyPair::from_seed_unchecked(&root_seed)
            .map_err(|error| CryptoError::KeyRejected(error.to_string()))?;
        let signer = Ed25519KeyPair::from_seed_unchecked(&signer_seed)
            .map_err(|error| CryptoError::KeyRejected(error.to_string()))?;
        Ok(Self { root, signer })
    }

    /// The long-term key clients pin. Verify every chain against this.
    pub fn root_public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        let mut key = [0u8; PUBLIC_KEY_LEN];
        key.copy_from_slice(self.root.public_key().as_ref());
        key
    }

    /// The (rotatable) key that signs individual sender certificates.
    pub fn signer_public_key(&self) -> [u8; PUBLIC_KEY_LEN] {
        let mut key = [0u8; PUBLIC_KEY_LEN];
        key.copy_from_slice(self.signer.public_key().as_ref());
        key
    }

    /// Builds a root-signed `ServerCertificate`:
    ///
    /// ```text
    /// version:u8 | type=2:u8 | not_before:i64 | not_after:i64 |
    /// signer_public_key:[32] | signature:[64]
    /// ```
    pub fn server_certificate(&self, now_ms: i64, ttl_secs: i64) -> Vec<u8> {
        let not_before = now_ms.saturating_sub(CLOCK_SKEW_MS);
        let not_after = now_ms.saturating_add(ttl_secs.max(1).saturating_mul(1000));
        let mut body = Vec::with_capacity(2 + 16 + PUBLIC_KEY_LEN + SIGNATURE_LEN);
        body.push(SEALED_SENDER_CERT_VERSION);
        body.push(CERT_TYPE_SERVER);
        body.extend_from_slice(&not_before.to_be_bytes());
        body.extend_from_slice(&not_after.to_be_bytes());
        body.extend_from_slice(&self.signer_public_key());
        let signature = self.root.sign(&body);
        body.extend_from_slice(signature.as_ref());
        body
    }

    /// Builds a signer-signed `SenderCertificate` that embeds the server
    /// certificate, so recipients receive the whole chain:
    ///
    /// ```text
    /// version:u8 | type=1:u8 | server_cert_len:u32 | server_cert |
    /// sender_user_id:i64 | device_id_len:u16 | device_id |
    /// identity_key_len:u16 | identity_key | expires_at:i64 | signature:[64]
    /// ```
    #[allow(clippy::too_many_arguments)]
    pub fn sender_certificate(
        &self,
        sender_user_id: i64,
        device_id: &str,
        identity_key: &[u8],
        now_ms: i64,
        expires_at_ms: i64,
        server_cert_ttl_secs: i64,
    ) -> Result<Vec<u8>, CryptoError> {
        let server_cert = self.server_certificate(now_ms, server_cert_ttl_secs);
        let mut body = Vec::with_capacity(2 + 4 + server_cert.len() + 8 + 2 + 2 + 8 + 64);
        body.push(SEALED_SENDER_CERT_VERSION);
        body.push(CERT_TYPE_SENDER);
        body.extend_from_slice(&(server_cert.len() as u32).to_be_bytes());
        body.extend_from_slice(&server_cert);
        body.extend_from_slice(&sender_user_id.to_be_bytes());
        push_bytes_u16(&mut body, device_id.as_bytes())?;
        push_bytes_u16(&mut body, identity_key)?;
        body.extend_from_slice(&expires_at_ms.to_be_bytes());
        let signature = self.signer.sign(&body);
        body.extend_from_slice(signature.as_ref());
        Ok(body)
    }
}

fn push_bytes_u16(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), CryptoError> {
    let len = u16::try_from(bytes.len()).map_err(|_| bad("certificate field is too long"))?;
    out.extend_from_slice(&len.to_be_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

/// The identity carried by a verified sender certificate.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SenderCertificate {
    pub sender_user_id: i64,
    pub device_id: String,
    pub identity_key: Vec<u8>,
    pub expires_at: i64,
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, position: 0 }
    }

    fn remaining(&self) -> usize {
        self.data.len() - self.position
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], CryptoError> {
        let end = self
            .position
            .checked_add(len)
            .ok_or_else(|| bad("length overflow"))?;
        if end > self.data.len() {
            return Err(bad("truncated certificate"));
        }
        let slice = &self.data[self.position..end];
        self.position = end;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, CryptoError> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, CryptoError> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, CryptoError> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn i64(&mut self) -> Result<i64, CryptoError> {
        let bytes = self.take(8)?;
        let mut raw = [0u8; 8];
        raw.copy_from_slice(bytes);
        Ok(i64::from_be_bytes(raw))
    }
}

fn verify_signature(
    public_key: &[u8],
    message: &[u8],
    signature: &[u8],
) -> Result<(), CryptoError> {
    UnparsedPublicKey::new(&ED25519, public_key)
        .verify(message, signature)
        .map_err(|_| bad("signature verification failed"))
}

/// Verifies the embedded `ServerCertificate` against the pinned root key and
/// returns the signer public key it vouches for.
fn verify_server_certificate(
    root_public_key: &[u8],
    certificate: &[u8],
    now_ms: i64,
) -> Result<Vec<u8>, CryptoError> {
    if certificate.len() < 2 + 16 + PUBLIC_KEY_LEN + SIGNATURE_LEN {
        return Err(bad("server certificate is too short"));
    }
    let (body, signature) = certificate.split_at(certificate.len() - SIGNATURE_LEN);
    verify_signature(root_public_key, body, signature)?;

    let mut reader = Reader::new(body);
    if reader.u8()? != SEALED_SENDER_CERT_VERSION {
        return Err(bad("unsupported server certificate version"));
    }
    if reader.u8()? != CERT_TYPE_SERVER {
        return Err(bad("not a server certificate"));
    }
    let not_before = reader.i64()?;
    let not_after = reader.i64()?;
    let signer = reader.take(PUBLIC_KEY_LEN)?.to_vec();
    if reader.remaining() != 0 {
        return Err(bad("trailing bytes in server certificate"));
    }
    if now_ms < not_before || now_ms > not_after {
        return Err(bad("server certificate is not valid now"));
    }
    Ok(signer)
}

/// Verifies a full sender certificate against the pinned root key.
///
/// Returns the sender identity only after both signatures, the validity
/// windows and the expiry have all checked out.
pub fn verify_sender_certificate(
    root_public_key: &[u8],
    certificate: &[u8],
    now_ms: i64,
) -> Result<SenderCertificate, CryptoError> {
    let mut reader = Reader::new(certificate);
    if reader.u8()? != SEALED_SENDER_CERT_VERSION {
        return Err(bad("unsupported sender certificate version"));
    }
    if reader.u8()? != CERT_TYPE_SENDER {
        return Err(bad("not a sender certificate"));
    }
    let server_cert_len = reader.u32()? as usize;
    let server_cert = reader.take(server_cert_len)?;
    let signer_public_key = verify_server_certificate(root_public_key, server_cert, now_ms)?;

    let sender_user_id = reader.i64()?;
    let device_id_len = reader.u16()? as usize;
    let device_id = String::from_utf8(reader.take(device_id_len)?.to_vec())
        .map_err(|_| bad("device id is not valid UTF-8"))?;
    let identity_key_len = reader.u16()? as usize;
    let identity_key = reader.take(identity_key_len)?.to_vec();
    let expires_at = reader.i64()?;

    // The signature covers everything before it.
    let signed = &certificate[..reader.position];
    let signature = reader.take(SIGNATURE_LEN)?;
    if reader.remaining() != 0 {
        return Err(bad("trailing bytes in sender certificate"));
    }
    verify_signature(&signer_public_key, signed, signature)?;

    if expires_at <= now_ms {
        return Err(bad("sender certificate has expired"));
    }

    Ok(SenderCertificate {
        sender_user_id,
        device_id,
        identity_key,
        expires_at,
    })
}

/// SHA-256 of an unidentified access key, hex encoded.
///
/// Only this digest is stored server-side; the raw key never leaves the
/// clients that derive it from a shared profile key.
pub fn hash_access_key(access_key: &[u8]) -> String {
    hex::encode(Sha256::digest(access_key))
}

/// Constant-time check of a presented access key against a stored digest.
pub fn verify_access_key(stored_hash_hex: &str, presented: &[u8]) -> bool {
    let Ok(expected) = hex::decode(stored_hash_hex) else {
        return false;
    };
    let actual = Sha256::digest(presented);
    constant_time_eq(&expected, actual.as_slice())
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (a, b) in left.iter().zip(right.iter()) {
        difference |= a ^ b;
    }
    difference == 0
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(secret: &str) -> SealedSenderKeys {
        SealedSenderKeys::derive(secret).unwrap()
    }

    #[test]
    fn derivation_is_deterministic() {
        let first = keys("a-very-long-and-stable-deployment-secret");
        let second = keys("a-very-long-and-stable-deployment-secret");
        assert_eq!(first.root_public_key(), second.root_public_key());
        assert_eq!(first.signer_public_key(), second.signer_public_key());
        assert_ne!(first.root_public_key(), first.signer_public_key());
    }

    #[test]
    fn sender_certificate_chain_verifies() {
        let keys = keys("deployment-secret-for-tests-only-1234");
        let now = 1_700_000_000_000;
        let identity_key = vec![9u8; 33];
        let certificate = keys
            .sender_certificate(42, "device-abc", &identity_key, now, now + 60_000, 86_400)
            .unwrap();

        let verified =
            verify_sender_certificate(&keys.root_public_key(), &certificate, now).unwrap();
        assert_eq!(verified.sender_user_id, 42);
        assert_eq!(verified.device_id, "device-abc");
        assert_eq!(verified.identity_key, identity_key);
        assert_eq!(verified.expires_at, now + 60_000);
    }

    #[test]
    fn rejects_tampered_certificate() {
        let keys = keys("deployment-secret-for-tests-only-1234");
        let now = 1_700_000_000_000;
        let mut certificate = keys
            .sender_certificate(42, "device-abc", &[1u8; 32], now, now + 60_000, 86_400)
            .unwrap();
        // Flip a byte inside the signed region (the sender user id).
        let index = certificate.len() - SIGNATURE_LEN - 8;
        certificate[index] ^= 0xff;
        assert!(verify_sender_certificate(&keys.root_public_key(), &certificate, now).is_err());
    }

    #[test]
    fn rejects_wrong_root_key() {
        let signer = keys("deployment-secret-for-tests-only-1234");
        let other = keys("a-different-deployment-secret-5678");
        let now = 1_700_000_000_000;
        let certificate = signer
            .sender_certificate(7, "device", &[2u8; 32], now, now + 60_000, 86_400)
            .unwrap();
        assert!(verify_sender_certificate(&other.root_public_key(), &certificate, now).is_err());
    }

    #[test]
    fn rejects_expired_certificate() {
        let keys = keys("deployment-secret-for-tests-only-1234");
        let now = 1_700_000_000_000;
        let certificate = keys
            .sender_certificate(7, "device", &[2u8; 32], now, now + 1_000, 86_400)
            .unwrap();
        assert!(
            verify_sender_certificate(&keys.root_public_key(), &certificate, now + 10_000).is_err()
        );
    }

    #[test]
    fn access_key_round_trip() {
        let access_key = [5u8; 32];
        let hash = hash_access_key(&access_key);
        assert!(verify_access_key(&hash, &access_key));
        assert!(!verify_access_key(&hash, &[6u8; 32]));
        assert!(!verify_access_key("not-hex", &access_key));
    }
}
