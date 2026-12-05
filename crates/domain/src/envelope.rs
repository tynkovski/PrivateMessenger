//! Validation for the opaque message envelope and related metadata.
//!
//! The server never interprets `ciphertext`; it only bounds the structure of
//! the envelope so that clients cannot store arbitrary garbage.

use crate::limits::{
    MAX_CHAT_TITLE_CHARS, MAX_CLIENT_ID_LEN, MAX_CONTENT_TYPE_LEN, MAX_SEARCH_QUERY_CHARS,
    MAX_SENDER_KEY_ID_LEN,
};

/// Allowed `content_type`: `[a-zA-Z0-9._-]{1,32}`.
pub fn validate_content_type(value: &str) -> Result<(), String> {
    let valid = !value.is_empty()
        && value.len() <= MAX_CONTENT_TYPE_LEN
        && value
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-');
    if valid {
        Ok(())
    } else {
        Err(format!(
            "content type must be 1..={MAX_CONTENT_TYPE_LEN} characters of [a-zA-Z0-9._-]"
        ))
    }
}

/// Client-generated idempotency key for a message.
pub fn validate_client_id(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_CLIENT_ID_LEN {
        Err(format!(
            "client_id must be 1..={MAX_CLIENT_ID_LEN} characters long"
        ))
    } else {
        Ok(())
    }
}

/// Identifier of the sender key used to encrypt a group message.
pub fn validate_sender_key_id(value: &str) -> Result<(), String> {
    if value.is_empty() || value.len() > MAX_SENDER_KEY_ID_LEN {
        Err(format!(
            "sender_key_id must be 1..={MAX_SENDER_KEY_ID_LEN} characters long"
        ))
    } else {
        Ok(())
    }
}

/// Chat title: trimmed, at most 64 characters; groups require a non-empty one.
pub fn validate_chat_title(value: &str, require_non_empty: bool) -> Result<(), String> {
    let title = value.trim();
    if require_non_empty && title.is_empty() {
        return Err("title must not be empty".to_string());
    }
    if title.chars().count() > MAX_CHAT_TITLE_CHARS {
        return Err(format!(
            "title must be at most {MAX_CHAT_TITLE_CHARS} characters long"
        ));
    }
    Ok(())
}

/// User search term.
pub fn validate_search_query(value: &str) -> Result<(), String> {
    let query = value.trim();
    if query.is_empty() {
        return Err("query must not be empty".to_string());
    }
    if query.chars().count() > MAX_SEARCH_QUERY_CHARS {
        return Err(format!(
            "query must be at most {MAX_SEARCH_QUERY_CHARS} characters long"
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn content_types() {
        assert!(validate_content_type("text").is_ok());
        assert!(validate_content_type("application-signal").is_ok());
        assert!(validate_content_type("").is_err());
        assert!(validate_content_type("has space").is_err());
        assert!(validate_content_type("x".repeat(33).as_str()).is_err());
    }

    #[test]
    fn chat_titles() {
        assert!(validate_chat_title("Team", true).is_ok());
        assert!(validate_chat_title("   ", true).is_err());
        assert!(validate_chat_title("   ", false).is_ok());
        assert!(validate_chat_title("x".repeat(65).as_str(), false).is_err());
    }

    #[test]
    fn envelope_ids() {
        assert!(validate_client_id("abc").is_ok());
        assert!(validate_client_id("").is_err());
        assert!(validate_sender_key_id("key-1").is_ok());
        assert!(validate_sender_key_id("").is_err());
        assert!(validate_sender_key_id("k".repeat(257).as_str()).is_err());
    }
}
