//! Pure domain types and policies. No I/O, no database, no HTTP.

mod envelope;
mod limits;

pub use envelope::*;
pub use limits::*;

use serde::{Deserialize, Serialize};
use std::time::{SystemTime, UNIX_EPOCH};

/// Current wall-clock time in milliseconds since the Unix epoch.
pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Milliseconds in a day.
pub const DAY_MS: i64 = 86_400_000;

/// The exact set of emoji reactions accepted by the server (revision 4, §7).
pub const ALLOWED_REACTIONS: [&str; 16] = [
    "❤", "👍", "👎", "😂", "😮", "😢", "😡", "🎉", "🔥", "👏", "🙏", "✅", "❌", "👀", "🤔", "💯",
];

/// Normalises `❤️` (U+2764 U+FE0F) to `❤`, strips variation selectors and
/// returns the canonical emoji if it is one of the allowed reactions.
pub fn normalize_reaction(input: &str) -> Option<&'static str> {
    let cleaned: String = input
        .chars()
        .filter(|c| *c != '\u{fe0f}' && *c != '\u{200d}')
        .collect();
    ALLOWED_REACTIONS
        .iter()
        .copied()
        .find(|&r| r == cleaned.as_str())
}

/// Kind of a chat. Only direct and group chats exist (channels are out of scope).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatKind {
    Direct,
    Group,
}

impl ChatKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ChatKind::Direct => "direct",
            ChatKind::Group => "group",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "direct" => Some(ChatKind::Direct),
            "group" => Some(ChatKind::Group),
            _ => None,
        }
    }
}

/// Role of a user inside a chat. Ordered from least to most privileged.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    Member,
    Moderator,
    Admin,
    Owner,
}

impl ChatRole {
    pub fn as_str(self) -> &'static str {
        match self {
            ChatRole::Member => "member",
            ChatRole::Moderator => "moderator",
            ChatRole::Admin => "admin",
            ChatRole::Owner => "owner",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "member" => Some(ChatRole::Member),
            "moderator" => Some(ChatRole::Moderator),
            "admin" => Some(ChatRole::Admin),
            "owner" => Some(ChatRole::Owner),
            _ => None,
        }
    }

    pub fn is_owner(self) -> bool {
        matches!(self, ChatRole::Owner)
    }

    pub fn can_edit_chat(self) -> bool {
        matches!(self, ChatRole::Owner | ChatRole::Admin)
    }

    pub fn can_add_members(self) -> bool {
        !matches!(self, ChatRole::Member)
    }

    pub fn can_remove_members(self) -> bool {
        matches!(self, ChatRole::Owner | ChatRole::Admin)
    }

    pub fn can_pin(self) -> bool {
        !matches!(self, ChatRole::Member)
    }

    pub fn is_privileged(self) -> bool {
        !matches!(self, ChatRole::Member)
    }
}

/// Normalised username plus the lower-cased form used for lookups.
///
/// Usernames are ASCII-only so that case folding is stable across databases.
pub fn normalize_username(raw: &str) -> Result<(String, String), String> {
    let name = raw.trim();
    let len = name.chars().count();
    if !(3..=32).contains(&len) {
        return Err("username must be 3 to 32 characters long".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
    {
        return Err("username may contain only letters, digits, '_' and '.'".into());
    }
    if !name
        .chars()
        .next()
        .map(|c| c.is_ascii_alphanumeric())
        .unwrap_or(false)
    {
        return Err("username must start with a letter or digit".into());
    }
    Ok((name.to_string(), name.to_ascii_lowercase()))
}

pub fn validate_password(password: &str) -> Result<(), String> {
    let len = password.chars().count();
    if len < 8 {
        return Err("password must be at least 8 characters long".into());
    }
    if len > 128 {
        return Err("password must be at most 128 characters long".into());
    }
    Ok(())
}

pub fn validate_display_name(name: &str) -> Result<(), String> {
    if name.chars().count() > 64 {
        return Err("display name must be at most 64 characters long".into());
    }
    Ok(())
}

pub fn validate_bio(bio: &str) -> Result<(), String> {
    if bio.chars().count() > 500 {
        return Err("bio must be at most 500 characters long".into());
    }
    Ok(())
}

/// Clamps a client-supplied page size into `1..=max`.
pub fn clamp_limit(limit: Option<i64>, default: i64, max: i64) -> i64 {
    limit.unwrap_or(default).clamp(1, max)
}

/// Escapes SQL `LIKE` wildcards for the `ESCAPE '!'` clause.
pub fn escape_like(input: &str) -> String {
    input
        .replace('!', "!!")
        .replace('%', "!%")
        .replace('_', "!_")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reaction_normalisation() {
        assert_eq!(normalize_reaction("❤️"), Some("❤"));
        assert_eq!(normalize_reaction("❤"), Some("❤"));
        assert_eq!(normalize_reaction("👍"), Some("👍"));
        assert_eq!(normalize_reaction("👍🏻"), None);
        assert_eq!(normalize_reaction("🍕"), None);
        assert_eq!(ALLOWED_REACTIONS.len(), 16);
    }

    #[test]
    fn role_ordering() {
        assert!(ChatRole::Owner > ChatRole::Admin);
        assert!(ChatRole::Moderator > ChatRole::Member);
        assert!(!ChatRole::Member.can_pin());
        assert!(ChatRole::Moderator.can_pin());
        assert!(ChatRole::Admin.can_edit_chat());
        assert!(!ChatRole::Member.can_edit_chat());
    }

    #[test]
    fn username_rules() {
        assert_eq!(
            normalize_username(" Alice ").unwrap(),
            ("Alice".to_string(), "alice".to_string())
        );
        assert!(normalize_username("ab").is_err());
        assert!(normalize_username("_alice").is_err());
        assert!(normalize_username("al ice").is_err());
        assert!(normalize_username("a".repeat(33).as_str()).is_err());
    }

    #[test]
    fn like_escaping() {
        assert_eq!(escape_like("100%_done"), "100!%!_done");
    }
}
