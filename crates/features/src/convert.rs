//! Store rows to wire DTOs.

use messenger_api::{
    ChannelInfoDto, ChatDetailDto, ChatDto, FileDto, MeDto, MemberDto, MessageDto, PrivacyDto,
    ReactionDto, UserDto,
};
use messenger_domain::{ChatKind, ChatRole, MessageStatus, now_ms};
use messenger_store::{ChatListRow, ChatRow, FileRow, MemberRow, MessageRow, ReactionRow, UserRow};
use std::collections::HashMap;

pub fn file_dto(file: &FileRow) -> FileDto {
    FileDto {
        id: file.id,
        kind: file.kind.clone(),
        content_type: file.content_type.clone(),
        size: file.size,
        original_name: file.original_name.clone(),
        url: format!("/v1/files/{}", file.id),
        created_at: file.created_at,
    }
}

pub fn grouped_reactions(rows: &[ReactionRow]) -> Vec<ReactionDto> {
    let mut order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<i64>> = HashMap::new();
    for row in rows {
        let users = grouped.entry(row.emoji.clone()).or_insert_with(|| {
            order.push(row.emoji.clone());
            Vec::new()
        });
        if !users.contains(&row.user_id) {
            users.push(row.user_id);
        }
    }
    order
        .into_iter()
        .map(|emoji| {
            let mut users = grouped.remove(&emoji).unwrap_or_default();
            users.sort_unstable();
            users.dedup();
            ReactionDto { emoji, users }
        })
        .collect()
}

pub fn message_dto(
    message: &MessageRow,
    sender_device_id: Option<String>,
    ciphertext: &str,
    attachments: Vec<FileDto>,
    reactions: Vec<ReactionDto>,
    reply_to_ids: Vec<i64>,
    comment_count: i64,
    status: Option<MessageStatus>,
) -> MessageDto {
    let deleted = message.is_deleted();
    MessageDto {
        id: message.id,
        chat_id: message.chat_id,
        sender_id: message.sender_id,
        sender_device_id,
        client_id: message.client_id.clone(),
        ciphertext: if deleted {
            String::new()
        } else {
            ciphertext.to_string()
        },
        content_type: message.content_type.clone(),
        sender_key_id: message.sender_key_id.clone(),
        reply_to: reply_to_ids.first().copied(),
        reply_to_ids,
        status,
        comment_on: message.comment_on,
        comment_count: if message.is_comment() {
            0
        } else {
            comment_count
        },
        attachments: if deleted { Vec::new() } else { attachments },
        reactions: if deleted { Vec::new() } else { reactions },
        created_at: message.created_at,
        edited_at: message.edited_at,
        deleted_at: message.deleted_at,
        pinned_at: message.pinned_at,
        pinned_by: message.pinned_by,
    }
}

pub fn privacy_dto(user: &UserRow) -> PrivacyDto {
    let privacy = user.privacy();
    PrivacyDto {
        avatar: privacy.avatar,
        bio: privacy.bio,
        presence: privacy.presence,
        last_seen: privacy.last_seen,
        read_receipts: privacy.read_receipts,
        search: privacy.search,
    }
}

pub fn user_dto(
    user: &UserRow,
    viewer: i64,
    online: Option<bool>,
    last_seen: Option<i64>,
    blocked: bool,
) -> UserDto {
    let privacy = user.privacy();
    let is_self = viewer == user.id;
    UserDto {
        id: user.id,
        username: user.username.clone(),
        display_name: user.display_name.clone(),
        bio: if privacy.bio || is_self {
            Some(user.bio.clone())
        } else {
            None
        },
        avatar_id: if privacy.avatar || is_self {
            user.avatar_id
        } else {
            None
        },
        online: if privacy.presence || is_self {
            online
        } else {
            None
        },
        last_seen: if privacy.last_seen || is_self {
            last_seen
        } else {
            None
        },
        created_at: user.created_at,
        blocked,
    }
}

pub fn me_dto(user: &UserRow, device_id: &str, online: bool) -> MeDto {
    MeDto {
        user: user_dto(user, user.id, Some(online), None, false),
        is_admin: user.is_admin(),
        suspended_until: user.suspended_until,
        privacy: privacy_dto(user),
        device_id: device_id.to_string(),
    }
}

pub fn member_dto(member: &MemberRow, viewer: i64, online: bool) -> MemberDto {
    let is_self = viewer == member.user_id;
    let now = now_ms();
    let muted = member.is_muted(now);
    // An indefinite mute (i64::MAX) is exposed as `muted: true, muted_until:
    // null`; finite mutes carry their deadline.
    let muted_until = member
        .muted_until
        .filter(|until| *until > now && *until != i64::MAX);
    let (username, display_name) = member_names(member);
    MemberDto {
        user_id: member.user_id,
        username,
        display_name,
        avatar_id: if member.privacy_avatar != 0 || is_self {
            member.avatar_id
        } else {
            None
        },
        role: member.role(),
        joined_at: member.joined_at,
        muted,
        muted_until,
        online: if member.privacy_presence != 0 || is_self {
            online
        } else {
            false
        },
    }
}

/// Direct-chat titles are derived from a member's `username` (falling back to
/// `display_name`), so an incomplete profile must never surface as blank. The
/// username is guaranteed non-empty at registration, but legacy/imported rows
/// may still be incomplete; resolve a deterministic fallback instead.
fn member_names(member: &MemberRow) -> (String, String) {
    let username = member.username.trim();
    let display_name = member.display_name.trim();
    let username = if username.is_empty() {
        if display_name.is_empty() {
            format!("user{}", member.user_id)
        } else {
            display_name.to_string()
        }
    } else {
        username.to_string()
    };
    let display_name = if display_name.is_empty() {
        username.clone()
    } else {
        display_name.to_string()
    };
    (username, display_name)
}

pub fn chat_list_dto(row: &ChatListRow, last_message: Option<MessageDto>) -> ChatDto {
    ChatDto {
        id: row.id,
        kind: row.kind(),
        title: row.title.clone(),
        avatar_id: row.avatar_id,
        owner_id: row.owner_id,
        username: row.username.clone(),
        comments_enabled: row.comments_enabled(),
        created_at: row.created_at,
        updated_at: row.updated_at,
        role: row.role(),
        member_count: row.member_count,
        last_message,
    }
}

pub fn chat_detail_dto(
    chat: &ChatRow,
    role: ChatRole,
    member_count: i64,
    last_message: Option<MessageDto>,
    members: Vec<MemberDto>,
) -> ChatDetailDto {
    ChatDetailDto {
        chat: ChatDto {
            id: chat.id,
            kind: chat.kind(),
            title: chat.title.clone(),
            avatar_id: chat.avatar_id,
            owner_id: chat.owner_id,
            username: chat.username.clone(),
            comments_enabled: chat.comments_enabled(),
            created_at: chat.created_at,
            updated_at: chat.updated_at,
            role,
            member_count,
            last_message,
        },
        members,
    }
}

pub fn channel_info_dto(chat: &ChatRow, member_count: i64, is_member: bool) -> ChannelInfoDto {
    ChannelInfoDto {
        id: chat.id,
        title: chat.title.clone(),
        username: chat.username.clone().unwrap_or_default(),
        avatar_id: chat.avatar_id,
        owner_id: chat.owner_id,
        created_at: chat.created_at,
        member_count,
        comments_enabled: chat.comments_enabled(),
        is_member,
    }
}

pub fn parse_chat_kind(kind: ChatKind) -> &'static str {
    kind.as_str()
}

#[cfg(test)]
mod tests {
    use super::*;
    use messenger_store::MemberRow;

    fn member(privacy_avatar: i64, privacy_presence: i64) -> MemberRow {
        MemberRow {
            chat_id: 1,
            user_id: 2,
            role: "member".to_string(),
            joined_at: 0,
            muted_until: None,
            username: "bob".to_string(),
            display_name: "Bob".to_string(),
            avatar_id: Some(7),
            privacy_avatar,
            privacy_presence,
        }
    }

    #[test]
    fn member_dto_fills_incomplete_profiles() {
        let mut incomplete = member(1, 1);
        incomplete.username = "  ".to_string();
        incomplete.display_name = "Bob".to_string();
        let dto = member_dto(&incomplete, 1, false);
        assert_eq!(dto.username, "Bob");
        assert_eq!(dto.display_name, "Bob");

        incomplete.display_name = String::new();
        let dto = member_dto(&incomplete, 1, false);
        assert_eq!(dto.username, "user2");
        assert_eq!(dto.display_name, "user2");

        incomplete.username = "bob".to_string();
        let dto = member_dto(&incomplete, 1, false);
        assert_eq!(dto.username, "bob");
        assert_eq!(dto.display_name, "bob");
    }

    #[test]
    fn member_dto_respects_privacy_for_other_viewers() {
        let hidden = member_dto(&member(0, 0), 1, true);
        assert_eq!(hidden.avatar_id, None);
        assert!(!hidden.online);

        // The member always sees their own fields.
        let own = member_dto(&member(0, 0), 2, true);
        assert_eq!(own.avatar_id, Some(7));
        assert!(own.online);

        let visible = member_dto(&member(1, 1), 1, true);
        assert_eq!(visible.avatar_id, Some(7));
        assert!(visible.online);
    }
}
