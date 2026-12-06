//! WebSocket event builders and broadcast helpers.
//!
//! Keeping every frame shape in one module makes the wire protocol easy to
//! review: handlers only decide *who* receives an event, never how it is shaped.

use crate::error::Result;
use crate::state::AppState;
use messenger_api::{MemberDto, MessageDto, ReactionDto, SealedMessageDto};
use serde_json::{Value, json};

/// Sends a frame to every member of a chat.
pub async fn broadcast_chat(state: &AppState, chat_id: i64, frame: Value) -> Result<()> {
    let members = state.store.member_ids(chat_id).await?;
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

/// A single new message (kept for backwards compatibility with the old shape).
pub fn message_new_single(message: &MessageDto) -> Value {
    json!({"type": "message.new", "message": message})
}

pub fn message_edited(message: &MessageDto) -> Value {
    json!({"type": "message.edited", "message": message})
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

pub fn chat_created(id: i64, kind: &str, title: &str, owner_id: i64) -> Value {
    json!({
        "type": "chat.new",
        "chat": {"id": id, "kind": kind, "title": title, "owner_id": owner_id},
    })
}

pub fn chat_updated(chat_id: i64, title: &str, avatar_id: Option<i64>) -> Value {
    json!({
        "type": "chat.updated",
        "chat_id": chat_id,
        "title": title,
        "avatar_id": avatar_id,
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

// ---------- realtime misc ----------

pub fn typing(chat_id: i64, user_id: i64) -> Value {
    json!({"type": "typing", "chat_id": chat_id, "user_id": user_id})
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
