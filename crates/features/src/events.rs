//! WebSocket event builders and broadcast helpers.
//!
//! Keeping every frame shape in one module makes the wire protocol easy to
//! review: handlers only decide *who* receives an event, never how it is shaped.

use crate::error::Result;
use crate::state::AppState;
use messenger_api::{
    GuildChannelDto, GuildDto, GuildMemberDto, MemberDto, MessageDto, ReactionDto,
    SealedMessageDto, VoiceParticipantDto,
};
use messenger_domain::MessageStatus;
use serde_json::{Value, json};

/// Sends a frame to every member of a chat.
pub async fn broadcast_chat(state: &AppState, chat_id: i64, frame: Value) -> Result<()> {
    let members = state.store.member_ids(chat_id).await?;
    state.hub.broadcast(&members, &frame);
    Ok(())
}

/// Sends a frame to every member of a guild.
pub async fn broadcast_guild(state: &AppState, guild_id: i64, frame: Value) -> Result<()> {
    let members = state.store.guild_member_ids(guild_id).await?;
    state.hub.broadcast(&members, &frame);
    Ok(())
}

/// Sends a frame to a single user (all of their connections).
pub fn broadcast_user(state: &AppState, user_id: i64, frame: Value) {
    state.hub.send_to(user_id, &frame);
}

/// Sends a frame to one specific device of a user. Used for device-targeted
/// message ciphertexts, which must not reach the recipient's other devices.
pub fn broadcast_user_device(state: &AppState, user_id: i64, device_pk: i64, frame: Value) {
    state.hub.send_to_device(user_id, device_pk, &frame);
}

// ---------- messages ----------

/// A single new message frame.
pub fn message_new_single(message: &MessageDto) -> Value {
    json!({"type": "message.new", "message": message})
}

pub fn message_edited(message: &MessageDto) -> Value {
    json!({"type": "message.edited", "message": message})
}

/// A new comment on a channel post. Clients that only handle `message.new` can
/// still process it, since the payload shape is identical.
pub fn comment_new(message: &MessageDto) -> Value {
    json!({"type": "comment.new", "message": message})
}

pub fn message_deleted(chat_id: i64, message_id: i64) -> Value {
    json!({
        "type": "message.deleted",
        "chat_id": chat_id,
        "message_id": message_id,
    })
}

pub fn message_pinned(chat_id: i64, message_id: i64, pinned: bool) -> Value {
    json!({
        "type": "message.pinned",
        "chat_id": chat_id,
        "message_id": message_id,
        "pinned": pinned,
    })
}

/// Aggregate receipt status of a message changed. Sent to the message author
/// (all of their devices), so ticks update without polling.
pub fn message_receipt(chat_id: i64, message_id: i64, status: MessageStatus) -> Value {
    json!({
        "type": "message.receipt",
        "chat_id": chat_id,
        "message_id": message_id,
        "status": status,
    })
}

pub fn reaction_updated(chat_id: i64, message_id: i64, reactions: &[ReactionDto]) -> Value {
    json!({
        "type": "reaction.updated",
        "chat_id": chat_id,
        "message_id": message_id,
        "reactions": reactions,
    })
}

// ---------- sealed sender ----------

/// Delivers an opaque sealed envelope to the recipient's devices. The frame
/// carries no sender identity: only the recipient can unseal it.
pub fn sealed_new(message: &SealedMessageDto) -> Value {
    json!({"type": "sealed.new", "message": message})
}

// ---------- chats ----------

pub fn chat_created(
    id: i64,
    kind: &str,
    title: &str,
    owner_id: i64,
    username: Option<&str>,
) -> Value {
    json!({
        "type": "chat.new",
        "chat": {
            "id": id,
            "kind": kind,
            "title": title,
            "owner_id": owner_id,
            "username": username,
        },
    })
}

pub fn chat_updated(
    chat_id: i64,
    title: &str,
    avatar_id: Option<i64>,
    username: Option<&str>,
    comments_enabled: bool,
) -> Value {
    json!({
        "type": "chat.updated",
        "chat_id": chat_id,
        "title": title,
        "avatar_id": avatar_id,
        "username": username,
        "comments_enabled": comments_enabled,
    })
}

pub fn chat_deleted(chat_id: i64) -> Value {
    json!({"type": "chat.deleted", "chat_id": chat_id})
}

pub fn chat_member_added(chat_id: i64, member: &MemberDto) -> Value {
    json!({
        "type": "chat.member_added",
        "chat_id": chat_id,
        "member": member,
    })
}

pub fn chat_member_removed(chat_id: i64, user_id: i64) -> Value {
    json!({
        "type": "chat.member_removed",
        "chat_id": chat_id,
        "user_id": user_id,
    })
}

pub fn chat_role_changed(chat_id: i64, user_id: i64, role: &str) -> Value {
    json!({
        "type": "chat.role_changed",
        "chat_id": chat_id,
        "user_id": user_id,
        "role": role,
    })
}

pub fn chat_ownership_transferred(chat_id: i64, owner_id: i64) -> Value {
    json!({
        "type": "chat.ownership_transferred",
        "chat_id": chat_id,
        "owner_id": owner_id,
    })
}

/// `muted_until` is `null` when the member was unmuted or the mute is
/// indefinite; `muted` disambiguates the indefinite case.
pub fn chat_member_muted(chat_id: i64, user_id: i64, muted_until: Option<i64>) -> Value {
    let muted = muted_until.is_some();
    let muted_until = muted_until.filter(|until| *until != i64::MAX);
    json!({
        "type": "chat.member_muted",
        "chat_id": chat_id,
        "user_id": user_id,
        "muted": muted,
        "muted_until": muted_until,
    })
}

// ---------- guilds ----------

pub fn guild_created(guild: &GuildDto) -> Value {
    json!({"type": "guild.created", "guild": guild})
}

pub fn guild_updated(guild_id: i64, name: &str) -> Value {
    json!({"type": "guild.updated", "guild_id": guild_id, "name": name})
}

pub fn guild_deleted(guild_id: i64) -> Value {
    json!({"type": "guild.deleted", "guild_id": guild_id})
}

pub fn guild_member_added(guild_id: i64, member: &GuildMemberDto) -> Value {
    json!({
        "type": "guild.member_added",
        "guild_id": guild_id,
        "member": member,
    })
}

pub fn guild_member_removed(guild_id: i64, user_id: i64) -> Value {
    json!({
        "type": "guild.member_removed",
        "guild_id": guild_id,
        "user_id": user_id,
    })
}

pub fn guild_role_changed(guild_id: i64, user_id: i64, role: &str) -> Value {
    json!({
        "type": "guild.role_changed",
        "guild_id": guild_id,
        "user_id": user_id,
        "role": role,
    })
}

pub fn guild_ownership_transferred(guild_id: i64, owner_id: i64) -> Value {
    json!({
        "type": "guild.ownership_transferred",
        "guild_id": guild_id,
        "owner_id": owner_id,
    })
}

/// `muted_until` is `null` when the member was unmuted or the mute is
/// indefinite; `muted` disambiguates the indefinite case.
pub fn guild_member_muted(guild_id: i64, user_id: i64, muted_until: Option<i64>) -> Value {
    let muted = muted_until.is_some();
    let muted_until = muted_until.filter(|until| *until != i64::MAX);
    json!({
        "type": "guild.member_muted",
        "guild_id": guild_id,
        "user_id": user_id,
        "muted": muted,
        "muted_until": muted_until,
    })
}

pub fn guild_member_banned(
    guild_id: i64,
    user_id: i64,
    banned_by: i64,
    reason: &str,
    expires_at: Option<i64>,
) -> Value {
    json!({
        "type": "guild.member_banned",
        "guild_id": guild_id,
        "user_id": user_id,
        "banned_by": banned_by,
        "reason": reason,
        "expires_at": expires_at,
    })
}

pub fn guild_member_unbanned(guild_id: i64, user_id: i64) -> Value {
    json!({
        "type": "guild.member_unbanned",
        "guild_id": guild_id,
        "user_id": user_id,
    })
}

pub fn guild_channel_created(guild_id: i64, channel: &GuildChannelDto) -> Value {
    json!({
        "type": "guild.channel_created",
        "guild_id": guild_id,
        "channel": channel,
    })
}

pub fn guild_channel_updated(guild_id: i64, channel: &GuildChannelDto) -> Value {
    json!({
        "type": "guild.channel_updated",
        "guild_id": guild_id,
        "channel": channel,
    })
}

pub fn guild_channel_deleted(guild_id: i64, channel_id: i64) -> Value {
    json!({
        "type": "guild.channel_deleted",
        "guild_id": guild_id,
        "channel_id": channel_id,
    })
}

// ---------- guild voice ----------

pub fn voice_joined(guild_id: i64, channel_id: i64, participant: &VoiceParticipantDto) -> Value {
    json!({
        "type": "voice.joined",
        "guild_id": guild_id,
        "channel_id": channel_id,
        "participant": participant,
    })
}

pub fn voice_left(guild_id: i64, channel_id: i64, user_id: i64) -> Value {
    json!({
        "type": "voice.left",
        "guild_id": guild_id,
        "channel_id": channel_id,
        "user_id": user_id,
    })
}

pub fn voice_updated(guild_id: i64, channel_id: i64, participant: &VoiceParticipantDto) -> Value {
    json!({
        "type": "voice.updated",
        "guild_id": guild_id,
        "channel_id": channel_id,
        "participant": participant,
    })
}

// ---------- realtime misc ----------

pub fn typing(chat_id: i64, user_id: i64) -> Value {
    json!({"type": "typing", "chat_id": chat_id, "user_id": user_id})
}

/// A user's online status changed. Sent only on transitions (first connection
/// opened / last connection closed) and only to users sharing a chat or guild.
pub fn presence_updated(user_id: i64, online: bool) -> Value {
    json!({"type": "presence.updated", "user_id": user_id, "online": online})
}

pub fn subscribed(chat_ids: &[i64]) -> Value {
    json!({"type": "subscribed", "chat_ids": chat_ids})
}

pub fn pong(t: i64) -> Value {
    json!({"type": "pong", "t": t})
}

pub fn error(code: &str, message: &str) -> Value {
    json!({"type": "error", "code": code, "message": message})
}
