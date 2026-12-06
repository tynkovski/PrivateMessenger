//! Message ingest, pagination, edits, pins and delivery acknowledgements.

use crate::auth::Auth;
use crate::chats::require_member;
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_chat};
use crate::render::{render_message, render_messages};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use messenger_api::{
    EditMessageRequest, MessageDto, MessageEnvelopeInput, MessagePageQuery, MessagesResponse,
    NewMessage, SendMessagesRequest,
};
use messenger_domain::{
    ChatKind, DEFAULT_PAGE_SIZE, MAX_DEVICE_ID_LEN, MAX_MESSAGE_ENVELOPES, MAX_PAGE_SIZE,
    MAX_PINNED_MESSAGES, clamp_limit, now_ms, validate_client_id, validate_content_type,
    validate_sender_key_id,
};
use messenger_store::{MemberOnlyRow, MessageEnvelopeRecord, MessageRow, NewMessageRecord};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/chats/{id}/messages", get(list).post(send))
        .route("/v1/chats/{id}/pins", get(pins))
        .route("/v1/messages/{id}", patch(edit).delete(delete_message))
        .route("/v1/messages/{id}/pin", post(pin).delete(unpin))
        .route("/v1/messages/{id}/ack", post(ack))
}

/// Loads a message together with the caller's membership and the chat.
///
/// A group member cannot see history created before they joined, so such a
/// message is reported as missing. Deleted messages and messages belonging to
/// another chat are missing as well. Message-scoped actions (reactions, pins,
/// replies, ack, edit, delete) go through this helper so they cannot reach
/// history the caller is not allowed to read.
pub(crate) async fn require_visible_message(
    state: &AppState,
    chat_id: i64,
    message_id: i64,
    user_id: i64,
) -> Result<(MessageRow, MemberOnlyRow)> {
    let chat = crate::chats::load_chat(state, chat_id).await?;
    let member = state
        .store
        .member(chat_id, user_id)
        .await?
        .ok_or_else(|| AppError::NotFound("chat not found".to_string()))?;
    let message = state
        .store
        .message_by_id(message_id)
        .await?
        .filter(|message| message.chat_id == chat_id && !message.is_deleted())
        .ok_or_else(|| AppError::NotFound("message not found".to_string()))?;
    if chat.kind() == ChatKind::Group && message.created_at < member.joined_at {
        return Err(AppError::NotFound("message not found".to_string()));
    }
    Ok((message, member))
}

/// Resolves the chat a message belongs to. Used by routes that only carry a
/// message id before delegating to [`require_visible_message`].
async fn message_chat_id(state: &AppState, message_id: i64) -> Result<i64> {
    state
        .store
        .message_by_id(message_id)
        .await?
        .map(|message| message.chat_id)
        .ok_or_else(|| AppError::NotFound("message not found".to_string()))
}

fn validate_ciphertext(state: &AppState, ciphertext: &str) -> Result<()> {
    if ciphertext.is_empty() {
        return Err(AppError::BadRequest(
            "ciphertext must not be empty".to_string(),
        ));
    }
    if ciphertext.len() > state.settings.max_message_bytes {
        return Err(AppError::PayloadTooLarge(format!(
            "message body exceeds {} bytes",
            state.settings.max_message_bytes
        )));
    }
    Ok(())
}

fn validate_new_message(state: &AppState, message: &NewMessage) -> Result<()> {
    // A message is either a single shared ciphertext (legacy/group path) or a
    // set of per-device envelopes, never both.
    if message.envelopes.is_empty() {
        return Err(AppError::BadRequest(
            "a message must address at least one device via envelopes".to_string(),
        ));
    }
    if message.envelopes.len() > MAX_MESSAGE_ENVELOPES {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_MESSAGE_ENVELOPES} envelopes per message"
        )));
    }
    validate_content_type(message.content_type.as_deref().unwrap_or("text"))
        .map_err(AppError::BadRequest)?;
    if let Some(client_id) = &message.client_id {
        validate_client_id(client_id).map_err(AppError::BadRequest)?;
    }
    if let Some(sender_key_id) = &message.sender_key_id {
        validate_sender_key_id(sender_key_id).map_err(AppError::BadRequest)?;
    }
    if message.attachment_ids.len() > state.settings.max_attachments {
        return Err(AppError::BadRequest(format!(
            "at most {} attachments per message",
            state.settings.max_attachments
        )));
    }
    Ok(())
}

/// Validates and resolves per-device ciphertext envelopes.
///
async fn resolve_envelopes(
    state: &AppState,
    chat_id: i64,
    inputs: &[MessageEnvelopeInput],
) -> Result<Vec<MessageEnvelopeRecord>> {
    if inputs.len() > MAX_MESSAGE_ENVELOPES {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_MESSAGE_ENVELOPES} envelopes per message"
        )));
    }
    if inputs.is_empty() {
        return Ok(Vec::new());
    }
    // One membership query for the whole batch.
    let members: HashSet<i64> = state.store.member_ids(chat_id).await?.into_iter().collect();
    let mut seen: HashSet<(i64, String)> = HashSet::new();
    let mut records = Vec::with_capacity(inputs.len());
    for input in inputs {
        if !members.contains(&input.recipient_user_id) {
            return Err(AppError::Forbidden(
                "envelope recipient is not a member of this chat".to_string(),
            ));
        }
        if input.device_id.is_empty() || input.device_id.len() > MAX_DEVICE_ID_LEN {
            return Err(AppError::BadRequest(
                "invalid envelope device_id".to_string(),
            ));
        }
        validate_ciphertext(state, &input.ciphertext)?;
        if !seen.insert((input.recipient_user_id, input.device_id.clone())) {
            return Err(AppError::BadRequest(
                "duplicate envelope for a device".to_string(),
            ));
        }
        let device_pk = state
            .store
            .device_pk(input.recipient_user_id, &input.device_id)
            .await?
            .ok_or_else(|| AppError::NotFound("recipient device not found".to_string()))?;
        records.push(MessageEnvelopeRecord {
            recipient_user_id: input.recipient_user_id,
            recipient_device_pk: device_pk,
            ciphertext: input.ciphertext.clone(),
        });
    }
    Ok(records)
}

pub async fn send(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
    Json(request): Json<SendMessagesRequest>,
) -> Result<Json<MessagesResponse>> {
    require_member(&state, chat_id, auth.user.id).await?;
    if !state.limiter.check(
        &format!("write:{}", auth.user.id),
        state.settings.rate_write_per_min,
        Duration::from_secs(60),
    ) {
        return Err(AppError::TooManyRequests(
            "you are sending messages too quickly".to_string(),
        ));
    }
    if request.messages.is_empty() || request.messages.len() > state.settings.max_bulk_messages {
        return Err(AppError::BadRequest(format!(
            "send between 1 and {} messages per request",
            state.settings.max_bulk_messages
        )));
    }
    let created_at = now_ms();
    let mut prepared: Vec<NewMessageRecord> = Vec::with_capacity(request.messages.len());

    for new_message in &request.messages {
        validate_new_message(&state, new_message)?;

        if let Some(reply_to) = new_message.reply_to {
            require_visible_message(&state, chat_id, reply_to, auth.user.id)
                .await
                .map_err(|error| match error {
                    AppError::NotFound(_) => {
                        AppError::BadRequest("reply target is not in this chat".to_string())
                    }
                    other => other,
                })?;
        }

        for file_id in &new_message.attachment_ids {
            let file = state
                .store
                .file_by_id(*file_id)
                .await?
                .ok_or_else(|| AppError::NotFound("attachment not found".to_string()))?;
            if file.owner_id != auth.user.id {
                return Err(AppError::Forbidden(
                    "you can only attach your own files".to_string(),
                ));
            }
            if let Some(bound_chat) = file.chat_id
                && bound_chat != chat_id
            {
                return Err(AppError::BadRequest(
                    "attachment belongs to another chat".to_string(),
                ));
            }
        }

        let envelopes = resolve_envelopes(&state, chat_id, &new_message.envelopes).await?;
        let content_type = new_message
            .content_type
            .clone()
            .unwrap_or_else(|| "text".to_string());
        prepared.push(NewMessageRecord {
            client_id: new_message.client_id.clone(),
            content_type,
            sender_key_id: new_message.sender_key_id.clone(),
            reply_to: new_message.reply_to,
            attachment_ids: new_message.attachment_ids.clone(),
            envelopes,
        });
    }

    // All writes happen in one transaction: either the whole batch lands or
    // nothing does.
    let outcomes = state
        .store
        .insert_messages_batch(chat_id, auth.user.id, created_at, &prepared)
        .await?;

    let mut seen = HashSet::new();
    let mut rows = Vec::new();
    for outcome in &outcomes {
        if seen.insert(outcome.id)
            && let Some(row) = state.store.message_by_id(outcome.id).await?
        {
            rows.push(row);
        }
    }
    let messages = render_messages(&state, rows, auth.device_pk).await?;

    // Only devices that received a new envelope in this call are pushed. A
    // chunked group delivery (same client_id) or a retried request therefore
    // never re-broadcasts to devices that already have the message.
    let by_id: HashMap<i64, MessageDto> = messages
        .iter()
        .cloned()
        .map(|message| (message.id, message))
        .collect();
    for (outcome, prepared_message) in outcomes.iter().zip(prepared.iter()) {
        let Some(base) = by_id.get(&outcome.id) else {
            continue;
        };
        for (recipient_user_id, device_pk) in &outcome.new_envelopes {
            if *device_pk == auth.device_pk {
                continue;
            }
            let Some(ciphertext) = prepared_message
                .envelopes
                .iter()
                .find(|envelope| envelope.recipient_device_pk == *device_pk)
                .map(|envelope| envelope.ciphertext.clone())
            else {
                continue;
            };
            let mut dto = base.clone();
            dto.ciphertext = ciphertext;
            events::broadcast_user_device(
                &state,
                *recipient_user_id,
                *device_pk,
                events::message_new_single(&dto),
            );
        }
    }

    Ok(Json(MessagesResponse {
        messages,
        has_more: false,
    }))
}

pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
    Query(query): Query<MessagePageQuery>,
) -> Result<Json<MessagesResponse>> {
    let member = require_member(&state, chat_id, auth.user.id).await?;
    if query.before.is_some() && query.after.is_some() {
        return Err(AppError::BadRequest(
            "use either 'before' or 'after', not both".to_string(),
        ));
    }
    let limit = clamp_limit(query.limit, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE);
    let chat = crate::chats::load_chat(&state, chat_id).await?;
    let since = if chat.kind() == ChatKind::Group {
        Some(member.joined_at)
    } else {
        None
    };
    let rows = state
        .store
        .messages_page(
            chat_id,
            limit + 1,
            query.before,
            query.after,
            since,
            auth.device_pk,
        )
        .await?;
    let mut rows = rows;
    let has_more = rows.len() as i64 > limit;
    if has_more {
        if query.after.is_some() {
            // Ascending page: drop the extra row from the end.
            rows.truncate(limit as usize);
        } else {
            // Descending page (reversed to ascending): drop the oldest extra.
            let excess = rows.len() - limit as usize;
            rows.drain(0..excess);
        }
    }
    let messages = render_messages(&state, rows, auth.device_pk).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

pub async fn edit(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<EditMessageRequest>,
) -> Result<Json<MessageDto>> {
    let chat_id = message_chat_id(&state, id).await?;
    let (message, _) = require_visible_message(&state, chat_id, id, auth.user.id).await?;
    if message.sender_id != auth.user.id {
        return Err(AppError::Forbidden(
            "you can only edit your own messages".to_string(),
        ));
    }
    let envelopes = resolve_envelopes(&state, chat_id, &request.envelopes).await?;
    if envelopes.is_empty() {
        return Err(AppError::BadRequest(
            "an edit must address at least one device via envelopes".to_string(),
        ));
    }
    let content_type = request
        .content_type
        .clone()
        .unwrap_or_else(|| "text".to_string());
    validate_content_type(&content_type).map_err(AppError::BadRequest)?;

    let updated = state
        .store
        .update_message(
            id,
            auth.user.id,
            &content_type,
            request.sender_key_id.as_deref(),
            &envelopes,
        )
        .await?;
    if !updated {
        return Err(AppError::NotFound("message not found".to_string()));
    }
    let row = state
        .store
        .message_by_id(id)
        .await?
        .ok_or_else(|| AppError::NotFound("message not found".to_string()))?;
    let dto = render_message(&state, row, auth.device_pk).await?;
    // Replace each addressed device's ciphertext.
    for envelope in &envelopes {
        if envelope.recipient_device_pk == auth.device_pk {
            continue;
        }
        let mut device_dto = dto.clone();
        device_dto.ciphertext = envelope.ciphertext.clone();
        events::broadcast_user_device(
            &state,
            envelope.recipient_user_id,
            envelope.recipient_device_pk,
            events::message_edited(&device_dto),
        );
    }
    Ok(Json(dto))
}

pub async fn delete_message(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let chat_id = message_chat_id(&state, id).await?;
    let (message, member) = require_visible_message(&state, chat_id, id, auth.user.id).await?;
    if message.sender_id != auth.user.id && !member.role().is_privileged() {
        return Err(AppError::Forbidden(
            "you cannot delete this message".to_string(),
        ));
    }
    state.store.soft_delete_message(id).await?;
    broadcast_chat(
        &state,
        message.chat_id,
        events::message_deleted(message.chat_id, id),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn pin(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let chat_id = message_chat_id(&state, id).await?;
    let (message, member) = require_visible_message(&state, chat_id, id, auth.user.id).await?;
    if !member.role().can_pin() {
        return Err(AppError::Forbidden(
            "you cannot pin messages in this chat".to_string(),
        ));
    }
    state.store.set_pinned(id, Some(auth.user.id)).await?;
    broadcast_chat(
        &state,
        message.chat_id,
        events::message_pinned(message.chat_id, id, true),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn unpin(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let chat_id = message_chat_id(&state, id).await?;
    let (message, member) = require_visible_message(&state, chat_id, id, auth.user.id).await?;
    if !member.role().can_pin() {
        return Err(AppError::Forbidden(
            "you cannot unpin messages in this chat".to_string(),
        ));
    }
    state.store.set_pinned(id, None).await?;
    broadcast_chat(
        &state,
        message.chat_id,
        events::message_pinned(message.chat_id, id, false),
    )
    .await?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn pins(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
) -> Result<Json<MessagesResponse>> {
    let member = require_member(&state, chat_id, auth.user.id).await?;
    let chat = crate::chats::load_chat(&state, chat_id).await?;
    let since = if chat.kind() == ChatKind::Group {
        Some(member.joined_at)
    } else {
        None
    };
    let mut rows = state
        .store
        .pinned_messages(chat_id, since, MAX_PINNED_MESSAGES + 1, auth.device_pk)
        .await?;
    let has_more = rows.len() as i64 > MAX_PINNED_MESSAGES;
    rows.truncate(MAX_PINNED_MESSAGES as usize);
    let messages = render_messages(&state, rows, auth.device_pk).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

pub async fn ack(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    let chat_id = message_chat_id(&state, id).await?;
    require_visible_message(&state, chat_id, id, auth.user.id).await?;
    state
        .store
        .ack_message(id, auth.user.id, auth.device_pk)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}
