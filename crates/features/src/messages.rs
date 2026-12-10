//! Message ingest, pagination, edits, pins and delivery acknowledgements.

use crate::auth::Auth;
use crate::chats::{load_chat, require_member};
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_chat};
use crate::push::NewMessagePush;
use crate::render::{render_message, render_messages, status_from_counts};
use crate::state::AppState;
use axum::extract::{Path, Query, State};
use axum::http::StatusCode;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use messenger_api::{
    EditMessageRequest, MessageAckRequest, MessageDto, MessageEnvelopeInput, MessagePageQuery,
    MessagesResponse, NewMessage, SendMessagesRequest,
};
use messenger_domain::{
    DEFAULT_PAGE_SIZE, MAX_DEVICE_ID_LEN, MAX_MESSAGE_ENVELOPES, MAX_PAGE_SIZE,
    MAX_PINNED_MESSAGES, MAX_REPLY_TARGETS, clamp_limit, now_ms, validate_client_id,
    validate_content_type, validate_sender_key_id,
};
use messenger_store::{
    ChatRow, MemberOnlyRow, MessageEnvelopeRecord, MessageRow, NewMessageRecord,
};
use std::collections::{HashMap, HashSet};
use std::time::Duration;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/chats/{id}/messages", get(list).post(send))
        .route("/v1/chats/{id}/pins", get(pins))
        .route(
            "/v1/chats/{id}/messages/{message_id}/comments",
            get(list_comments).post(add_comment),
        )
        .route("/v1/messages/receipts", post(receipts))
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
    if chat.kind().limits_history_to_join() && message.created_at < member.joined_at {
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
    if message.reply_targets().len() > MAX_REPLY_TARGETS {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_REPLY_TARGETS} reply targets per message"
        )));
    }
    Ok(())
}

/// Validates and resolves per-device ciphertext envelopes.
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
    // One membership query and one device query for the whole batch, instead of
    // a lookup per envelope.
    let members: HashSet<i64> = state.store.member_ids(chat_id).await?.into_iter().collect();
    let recipient_ids: Vec<i64> = inputs
        .iter()
        .map(|input| input.recipient_user_id)
        .filter(|user_id| members.contains(user_id))
        .collect();
    let device_map: HashMap<(i64, String), i64> = state
        .store
        .device_pks_for_users(&recipient_ids)
        .await?
        .into_iter()
        .map(|(user_id, device_id, device_pk)| ((user_id, device_id), device_pk))
        .collect();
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
        let device_pk = *device_map
            .get(&(input.recipient_user_id, input.device_id.clone()))
            .ok_or_else(|| AppError::NotFound("recipient device not found".to_string()))?;
        records.push(MessageEnvelopeRecord {
            recipient_user_id: input.recipient_user_id,
            recipient_device_pk: device_pk,
            ciphertext: input.ciphertext.clone(),
        });
    }
    Ok(records)
}

/// Resolves a visible top-level post in a channel.
async fn require_channel_post(
    state: &AppState,
    chat: &ChatRow,
    member: &MemberOnlyRow,
    post_id: i64,
) -> Result<MessageRow> {
    let post = state
        .store
        .message_by_id(post_id)
        .await?
        .filter(|message| {
            message.chat_id == chat.id && !message.is_deleted() && message.comment_on.is_none()
        })
        .ok_or_else(|| {
            AppError::BadRequest("comment target is not a post in this channel".to_string())
        })?;
    // Channels hide pre-join history (E2EE keys are not shared with later
    // subscribers), so a post created before the member joined is not visible.
    if post.created_at < member.joined_at {
        return Err(AppError::BadRequest(
            "comment target is not a post in this channel".to_string(),
        ));
    }
    Ok(post)
}

/// Validates a comment on `post_id`, including optional replies to other
/// comments in the same thread (or the post itself).
async fn validate_comment_target(
    state: &AppState,
    chat: &ChatRow,
    member: &MemberOnlyRow,
    post_id: i64,
    reply_to_ids: &[i64],
) -> Result<()> {
    if !chat.kind().is_channel() {
        return Err(AppError::BadRequest(
            "comments are only available in channel chats".to_string(),
        ));
    }
    if !chat.comments_enabled() {
        return Err(AppError::Forbidden(
            "comments are disabled for this channel".to_string(),
        ));
    }
    require_channel_post(state, chat, member, post_id).await?;
    for &reply_id in reply_to_ids {
        if reply_id == post_id {
            continue;
        }
        state
            .store
            .message_by_id(reply_id)
            .await?
            .filter(|message| {
                message.chat_id == chat.id
                    && !message.is_deleted()
                    && message.comment_on == Some(post_id)
                    && message.created_at >= member.joined_at
            })
            .ok_or_else(|| {
                AppError::BadRequest("reply target is not in this comment thread".to_string())
            })?;
    }
    Ok(())
}

/// Validates that a channel post replies to another visible post.
async fn validate_post_reply(
    state: &AppState,
    chat: &ChatRow,
    member: &MemberOnlyRow,
    reply_to_ids: &[i64],
) -> Result<()> {
    for &reply_id in reply_to_ids {
        state
            .store
            .message_by_id(reply_id)
            .await?
            .filter(|message| {
                message.chat_id == chat.id
                    && !message.is_deleted()
                    && message.comment_on.is_none()
                    && message.created_at >= member.joined_at
            })
            .ok_or_else(|| {
                AppError::BadRequest("reply target is not a post in this channel".to_string())
            })?;
    }
    Ok(())
}

/// Validates replies in a direct or group chat (any visible message).
async fn validate_reply(
    state: &AppState,
    chat_id: i64,
    user_id: i64,
    reply_to_ids: &[i64],
) -> Result<()> {
    for &reply_id in reply_to_ids {
        require_visible_message(state, chat_id, reply_id, user_id)
            .await
            .map_err(|error| match error {
                AppError::NotFound(_) => {
                    AppError::BadRequest("reply target is not in this chat".to_string())
                }
                other => other,
            })?;
    }
    Ok(())
}

pub async fn send(
    State(state): State<AppState>,
    auth: Auth,
    Path(chat_id): Path<i64>,
    Json(request): Json<SendMessagesRequest>,
) -> Result<Json<MessagesResponse>> {
    send_inner(&state, &auth, chat_id, request, None).await
}

/// Shared by `POST /messages` and `POST /messages/{post}/comments`; the latter
/// forces `comment_on` for every message in the batch.
async fn send_inner(
    state: &AppState,
    auth: &Auth,
    chat_id: i64,
    request: SendMessagesRequest,
    forced_comment_on: Option<i64>,
) -> Result<Json<MessagesResponse>> {
    let member = require_member(state, chat_id, auth.user.id).await?;
    crate::chats::ensure_not_muted(&member)?;
    let chat = load_chat(state, chat_id).await?;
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
        validate_new_message(state, new_message)?;
        let reply_to_ids = new_message.reply_targets();

        let comment_on = forced_comment_on.or(new_message.comment_on);
        match comment_on {
            Some(post_id) => {
                validate_comment_target(state, &chat, &member, post_id, &reply_to_ids).await?;
            }
            None if chat.kind().is_channel() => {
                if !member.role().can_post_in_channel() {
                    return Err(AppError::Forbidden(
                        "only the owner or an admin can post in this channel".to_string(),
                    ));
                }
                validate_post_reply(state, &chat, &member, &reply_to_ids).await?;
            }
            None => {
                validate_reply(state, chat_id, auth.user.id, &reply_to_ids).await?;
            }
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

        let envelopes = resolve_envelopes(state, chat_id, &new_message.envelopes).await?;
        let content_type = new_message
            .content_type
            .clone()
            .unwrap_or_else(|| "text".to_string());
        prepared.push(NewMessageRecord {
            sender_device_pk: auth.device_pk,
            client_id: new_message.client_id.clone(),
            content_type,
            sender_key_id: new_message.sender_key_id.clone(),
            reply_to_ids,
            comment_on,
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
    let messages = render_messages(state, rows, auth.device_pk, auth.user.id).await?;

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
        let mut pushed_devices = Vec::new();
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
            // `status` is author-facing; the author's other devices keep it,
            // recipients get no aggregate status.
            if *recipient_user_id != auth.user.id {
                dto.status = None;
            }
            let frame = if prepared_message.comment_on.is_some() {
                events::comment_new(&dto)
            } else {
                events::message_new_single(&dto)
            };
            events::broadcast_user_device(state, *recipient_user_id, *device_pk, frame);
            pushed_devices.push((*recipient_user_id, *device_pk));
        }

        if pushed_devices.is_empty() || !state.push.is_enabled() {
            continue;
        }
        // Comments are only pushed to the post author and the author of the
        // comment being replied to; notifying every channel subscriber for
        // every comment would be far too noisy.
        let only_user_ids = if let Some(post_id) = prepared_message.comment_on {
            let mut users = Vec::new();
            if let Some(post) = state.store.message_by_id(post_id).await? {
                users.push(post.sender_id);
            }
            for reply_id in &prepared_message.reply_to_ids {
                if let Some(reply) = state.store.message_by_id(*reply_id).await? {
                    users.push(reply.sender_id);
                }
            }
            users.sort_unstable();
            users.dedup();
            Some(users)
        } else {
            None
        };
        state.push.spawn_notify_new_message(
            state,
            NewMessagePush {
                chat_id,
                message_id: base.id,
                sender_id: auth.user.id,
                created_at: base.created_at,
                comment_on: prepared_message.comment_on,
                reply_to: prepared_message.reply_to_ids.clone(),
                devices: pushed_devices,
                only_user_ids,
            },
        );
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
    let since = if chat.kind().limits_history_to_join() {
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
    let messages = render_messages(&state, rows, auth.device_pk, auth.user.id).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

/// Ensures `post_id` is a top-level post in a channel the caller can see.
async fn require_post_for_comments(
    state: &AppState,
    chat_id: i64,
    member: &MemberOnlyRow,
    post_id: i64,
) -> Result<()> {
    let chat = load_chat(state, chat_id).await?;
    if !chat.kind().is_channel() {
        return Err(AppError::BadRequest(
            "comments are only available in channel chats".to_string(),
        ));
    }
    require_channel_post(state, &chat, member, post_id).await?;
    Ok(())
}

/// `GET /v1/chats/{id}/messages/{post_id}/comments`
pub async fn list_comments(
    State(state): State<AppState>,
    auth: Auth,
    Path((chat_id, post_id)): Path<(i64, i64)>,
    Query(query): Query<MessagePageQuery>,
) -> Result<Json<MessagesResponse>> {
    let member = require_member(&state, chat_id, auth.user.id).await?;
    if query.before.is_some() && query.after.is_some() {
        return Err(AppError::BadRequest(
            "use either 'before' or 'after', not both".to_string(),
        ));
    }
    require_post_for_comments(&state, chat_id, &member, post_id).await?;

    let limit = clamp_limit(query.limit, DEFAULT_PAGE_SIZE, MAX_PAGE_SIZE);
    // Channels hide pre-join history, so comments before `joined_at` are not
    // returned (their ciphertext envelopes do not exist for this device anyway).
    let mut rows = state
        .store
        .comments_page(
            chat_id,
            post_id,
            limit + 1,
            query.before,
            query.after,
            Some(member.joined_at),
            auth.device_pk,
        )
        .await?;
    let has_more = rows.len() as i64 > limit;
    if has_more {
        if query.after.is_some() {
            rows.truncate(limit as usize);
        } else {
            let excess = rows.len() - limit as usize;
            rows.drain(0..excess);
        }
    }
    let messages = render_messages(&state, rows, auth.device_pk, auth.user.id).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

/// `POST /v1/chats/{id}/messages/{post_id}/comments`
///
/// Accepts a single message (same shape as one entry of `messages` in
/// `POST /v1/chats/{id}/messages`); `comment_on` is forced to `post_id`.
pub async fn add_comment(
    State(state): State<AppState>,
    auth: Auth,
    Path((chat_id, post_id)): Path<(i64, i64)>,
    Json(new_message): Json<NewMessage>,
) -> Result<Json<MessagesResponse>> {
    send_inner(
        &state,
        &auth,
        chat_id,
        SendMessagesRequest {
            messages: vec![NewMessage {
                comment_on: Some(post_id),
                ..new_message
            }],
        },
        Some(post_id),
    )
    .await
}

pub async fn edit(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
    Json(request): Json<EditMessageRequest>,
) -> Result<Json<MessageDto>> {
    let chat_id = message_chat_id(&state, id).await?;
    let (message, member) = require_visible_message(&state, chat_id, id, auth.user.id).await?;
    crate::chats::ensure_not_muted(&member)?;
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
    let dto = render_message(&state, row, auth.device_pk, auth.user.id).await?;
    // Replace each addressed device's ciphertext.
    for envelope in &envelopes {
        if envelope.recipient_device_pk == auth.device_pk {
            continue;
        }
        let mut device_dto = dto.clone();
        device_dto.ciphertext = envelope.ciphertext.clone();
        if envelope.recipient_user_id != auth.user.id {
            device_dto.status = None;
        }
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
    let chat = load_chat(&state, chat_id).await?;
    if chat.kind().is_channel() && message.is_comment() {
        return Err(AppError::BadRequest(
            "only posts can be pinned in a channel".to_string(),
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
    let since = if chat.kind().limits_history_to_join() {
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
    let messages = render_messages(&state, rows, auth.device_pk, auth.user.id).await?;
    Ok(Json(MessagesResponse { messages, has_more }))
}

/// Upper bound on a single receipts batch; well above any realistic backlog.
const MAX_RECEIPT_BATCH: usize = 500;

fn dedupe_ids(ids: Vec<i64>) -> Vec<i64> {
    let mut seen = HashSet::new();
    ids.into_iter().filter(|id| seen.insert(*id)).collect()
}

/// `POST /v1/messages/receipts`
///
/// Batched delivery/read acknowledgements for the current device. Each id is
/// validated against the caller's visible history; unknown ids reject the whole
/// batch. Status changes are pushed to the corresponding senders.
pub async fn receipts(
    State(state): State<AppState>,
    auth: Auth,
    Json(request): Json<MessageAckRequest>,
) -> Result<StatusCode> {
    let mut delivered = dedupe_ids(request.delivered);
    let mut read = dedupe_ids(request.read);
    // Honour the privacy flag: read receipts are never exposed when disabled.
    // They still prove delivery, so downgrade them to plain delivery instead of
    // dropping the acknowledgement entirely.
    if !auth.user.privacy().read_receipts {
        delivered.append(&mut read);
        delivered = dedupe_ids(delivered);
    }
    if delivered.len() + read.len() > MAX_RECEIPT_BATCH {
        return Err(AppError::BadRequest(format!(
            "at most {MAX_RECEIPT_BATCH} receipts per request"
        )));
    }
    state.check_rate(
        &format!("receipts:{}", auth.user.id),
        state.settings.rate_write_per_min,
        Duration::from_secs(60),
    )?;
    record_receipts(&state, &auth, &delivered, &read).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn record_receipts(
    state: &AppState,
    auth: &Auth,
    delivered: &[i64],
    read: &[i64],
) -> Result<()> {
    if delivered.is_empty() && read.is_empty() {
        return Ok(());
    }

    // Validate every id against visible history before touching any state, so
    // a bad id in the batch rejects it wholesale.
    let mut messages = Vec::new();
    let mut seen = HashSet::new();
    for id in delivered.iter().chain(read.iter()) {
        if !seen.insert(*id) {
            continue;
        }
        let chat_id = message_chat_id(state, *id).await?;
        let (message, _member) = require_visible_message(state, chat_id, *id, auth.user.id).await?;
        messages.push(message);
    }
    let ids: Vec<i64> = messages.iter().map(|message| message.id).collect();

    // Snapshot before the write so we only push actual transitions.
    let before = state.store.receipt_counts(&ids).await?;
    state
        .store
        .record_receipts(delivered, read, auth.user.id, auth.device_pk, now_ms())
        .await?;
    let after = state.store.receipt_counts(&ids).await?;

    for message in &messages {
        if message.sender_id == auth.user.id {
            continue;
        }
        let old = status_from_counts(before.get(&message.id));
        let new = status_from_counts(after.get(&message.id));
        if old != new {
            events::broadcast_user(
                state,
                message.sender_id,
                events::message_receipt(message.chat_id, message.id, new),
            );
        }
    }
    Ok(())
}

/// `POST /v1/messages/{id}/ack`
///
/// Single-message delivery ack kept for E2EE clients; equivalent to one entry
/// in [`receipts`].
pub async fn ack(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<StatusCode> {
    record_receipts(&state, &auth, &[id], &[]).await?;
    Ok(StatusCode::NO_CONTENT)
}
