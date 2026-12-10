//! Shared numeric limits.
//!
//! Keeping them here stops magic numbers from drifting between HTTP handlers,
//! the store and the capability document.

/// Avatars a user may keep in their gallery.
pub const MAX_AVATARS_PER_USER: i64 = 20;

/// One-time prekeys accepted in a single `PUT /v1/e2ee/keys`.
pub const MAX_ONE_TIME_PREKEYS_PER_UPLOAD: usize = 1_000;

/// Sender-key distributions accepted in a single upload.
pub const MAX_SENDER_KEY_DISTRIBUTIONS: usize = 1_000;

/// Upper bound for one opaque sender-key blob.
pub const MAX_SENDER_KEY_BLOB_BYTES: usize = 64 * 1024;

/// Upper bound for a single sealed-sender envelope (opaque ciphertext).
pub const MAX_SEALED_ENVELOPE_BYTES: usize = 512 * 1024;

/// Envelopes accepted in a single anonymous sealed-sender submission.
pub const MAX_SEALED_ENVELOPES_PER_SEND: usize = 64;

/// Per-device ciphertext envelopes accepted in a single message POST. Larger
/// groups are delivered by repeating the POST with the same `client_id`, which
/// appends the remaining device envelopes to the same logical message.
pub const MAX_MESSAGE_ENVELOPES: usize = 1000;

/// Distinct messages a single message may reply to at once.
pub const MAX_REPLY_TARGETS: usize = 256;

/// Unidentified access keys are exactly 32 bytes (derived from a profile key).
pub const ACCESS_KEY_LEN: usize = 32;

/// Default and maximum number of sealed messages returned by `/pending`.
pub const DEFAULT_SEALED_PENDING_LIMIT: i64 = 100;
pub const MAX_SEALED_PENDING_LIMIT: i64 = 500;

/// Pinned messages returned per chat.
pub const MAX_PINNED_MESSAGES: i64 = 100;

pub const MAX_CLIENT_ID_LEN: usize = 128;
pub const MAX_DEVICE_ID_LEN: usize = 128;
pub const MAX_PUSH_TOKEN_LEN: usize = 4096;
pub const MAX_PUSH_PROVIDER_LEN: usize = 32;
pub const MAX_DEVICE_NAME_CHARS: usize = 64;
pub const MAX_CONTENT_TYPE_LEN: usize = 32;
pub const MAX_SENDER_KEY_ID_LEN: usize = 256;
pub const MAX_CHAT_TITLE_CHARS: usize = 64;
pub const MAX_SEARCH_QUERY_CHARS: usize = 64;
pub const MAX_BAN_REASON_CHARS: usize = 256;

pub const DEFAULT_PAGE_SIZE: i64 = 50;
pub const MAX_PAGE_SIZE: i64 = 100;

pub const DEFAULT_SEARCH_RESULTS: i64 = 20;
pub const MAX_SEARCH_RESULTS: i64 = 50;

pub const DEFAULT_PENDING_LIMIT: i64 = 100;
pub const MAX_PENDING_LIMIT: i64 = 500;

pub const MAX_ADMIN_LIST: i64 = 200;
