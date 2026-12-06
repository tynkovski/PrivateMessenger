//! The fixed set of 16 emoji reactions.

use crate::auth::Auth;
use crate::convert::grouped_reactions;
use crate::error::{AppError, Result};
use crate::events::{self, broadcast_chat};
use crate::messages::require_visible_message;
use crate::state::AppState;
use axum::extract::{Path, State};
use axum::routing::{get, put};
use axum::{Json, Router};
use messenger_api::{MessageReactionsDto, ReactionDto};
use messenger_domain::normalize_reaction;
use messenger_store::MessageRow;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/messages/{id}/reactions", get(list))
        .route(
            "/v1/messages/{id}/reactions/{emoji}",
            put(add).delete(remove),
        )
}

async fn load_message(state: &AppState, id: i64) -> Result<MessageRow> {
    state
        .store
        .message_by_id(id)
        .await?
        .filter(|message| !message.is_deleted())
        .ok_or_else(|| AppError::NotFound("message not found".to_string()))
}

async fn reactions_for(state: &AppState, message_id: i64) -> Result<Vec<ReactionDto>> {
    let rows = state.store.reactions_for_message(message_id).await?;
    Ok(grouped_reactions(&rows))
}

pub async fn list(
    State(state): State<AppState>,
    auth: Auth,
    Path(id): Path<i64>,
) -> Result<Json<MessageReactionsDto>> {
    let message = load_message(&state, id).await?;
    require_visible_message(&state, message.chat_id, id, auth.user.id).await?;
    Ok(Json(MessageReactionsDto {
        message_id: id,
        reactions: reactions_for(&state, id).await?,
    }))
}

pub async fn add(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, emoji)): Path<(i64, String)>,
) -> Result<Json<MessageReactionsDto>> {
    let emoji = normalize_reaction(&emoji)
        .ok_or_else(|| AppError::BadRequest("unsupported reaction".to_string()))?;
    let message = load_message(&state, id).await?;
    let (_, member) = require_visible_message(&state, message.chat_id, id, auth.user.id).await?;
    crate::chats::ensure_not_muted(&member)?;
    state.store.add_reaction(id, auth.user.id, emoji).await?;
    let reactions = reactions_for(&state, id).await?;
    broadcast_chat(
        &state,
        message.chat_id,
        events::reaction_updated(message.chat_id, id, &reactions),
    )
    .await?;
    Ok(Json(MessageReactionsDto {
        message_id: id,
        reactions,
    }))
}

pub async fn remove(
    State(state): State<AppState>,
    auth: Auth,
    Path((id, emoji)): Path<(i64, String)>,
) -> Result<Json<MessageReactionsDto>> {
    let emoji = normalize_reaction(&emoji)
        .ok_or_else(|| AppError::BadRequest("unsupported reaction".to_string()))?;
    let message = load_message(&state, id).await?;
    require_visible_message(&state, message.chat_id, id, auth.user.id).await?;
    state.store.remove_reaction(id, auth.user.id, emoji).await?;
    let reactions = reactions_for(&state, id).await?;
    broadcast_chat(
        &state,
        message.chat_id,
        events::reaction_updated(message.chat_id, id, &reactions),
    )
    .await?;
    Ok(Json(MessageReactionsDto {
        message_id: id,
        reactions,
    }))
}
