//! WebSocket upgrade and client frame handling.

use crate::auth::{Auth, authenticate_session, authenticate_token, token_from_headers};
use crate::chats::require_member;
use crate::error::{AppError, Result};
use crate::events;
use crate::state::{AppState, WsTicket};
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{Query, State};
use axum::http::HeaderMap;
use axum::response::Response;
use axum::routing::{get, post};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt, StreamExt};
use messenger_domain::now_ms;
use messenger_realtime::Outgoing;
use rand::RngCore;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;
use tokio::sync::mpsc;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/v1/ws", get(upgrade))
        .route("/v1/ws/ticket", post(issue_ticket))
}

#[derive(Debug, Default, Deserialize)]
pub struct WsQuery {
    #[serde(default)]
    pub ticket: Option<String>,
    #[serde(default)]
    pub token: Option<String>,
}

#[derive(Debug, Serialize)]
pub struct WsTicketResponse {
    pub ticket: String,
    pub expires_in: i64,
}

/// Issues a short-lived, single-use ticket for the WebSocket handshake.
async fn issue_ticket(State(state): State<AppState>, auth: Auth) -> Result<Json<WsTicketResponse>> {
    state.check_rate(
        &format!("ws-ticket:{}", auth.user.id),
        60,
        Duration::from_secs(60),
    )?;
    let now = now_ms();
    state.ws_tickets.retain(|_, ticket| ticket.expires_at > now);

    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    let ticket = URL_SAFE_NO_PAD.encode(bytes);
    let ttl = state.settings.ws_ticket_ttl.max(1);
    state.ws_tickets.insert(
        ticket.clone(),
        WsTicket {
            auth,
            expires_at: now + ttl * 1000,
        },
    );
    Ok(Json(WsTicketResponse {
        ticket,
        expires_in: ttl,
    }))
}

pub async fn upgrade(
    State(state): State<AppState>,
    Query(query): Query<WsQuery>,
    headers: HeaderMap,
    upgrade: WebSocketUpgrade,
) -> Result<Response> {
    let now = now_ms();
    let auth = if let Some(ticket) = query.ticket {
        let entry = state.ws_tickets.remove(&ticket).map(|(_, value)| value);
        let ticket =
            entry.ok_or_else(|| AppError::Unauthorized("invalid websocket ticket".to_string()))?;
        if ticket.expires_at <= now {
            return Err(AppError::Unauthorized(
                "websocket ticket expired".to_string(),
            ));
        }
        authenticate_session(&state, ticket.auth.session.id, ticket.auth.device_pk).await?
    } else if let Some(token) = token_from_headers(&headers) {
        authenticate_token(&state, &token).await?
    } else if query.token.is_some() {
        return Err(AppError::BadRequest(
            "access tokens are not accepted in the URL; use POST /v1/ws/ticket or the Authorization header"
                .to_string(),
        ));
    } else {
        return Err(AppError::Unauthorized(
            "missing websocket ticket or bearer token".to_string(),
        ));
    };

    // Bound upgrade attempts regardless of how the client authenticated.
    state.check_rate(
        &format!("ws-upgrade:{}", auth.user.id),
        30,
        Duration::from_secs(60),
    )?;

    let _ = state.store.touch_device(auth.device_pk).await;
    Ok(upgrade
        .max_message_size(256 * 1024)
        .max_frame_size(64 * 1024)
        .on_upgrade(move |socket| handle_socket(state, auth, socket)))
}

async fn handle_socket(state: AppState, auth: Auth, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let capacity = state.settings.ws_channel_capacity.max(1);
    let (tx, mut rx) = mpsc::channel::<Outgoing>(capacity);
    let Some(registration) = state
        .hub
        .register(auth.user.id, auth.session.id, auth.device_pk, tx)
    else {
        let _ = sink
            .send(Message::Close(Some(CloseFrame {
                code: 1013,
                reason: "too many connections".into(),
            })))
            .await;
        return;
    };
    let connection_id = registration.id;

    let writer = tokio::spawn(async move {
        while let Some(outgoing) = rx.recv().await {
            match outgoing {
                Outgoing::Json(value) => {
                    if sink
                        .send(Message::Text(value.to_string().into()))
                        .await
                        .is_err()
                    {
                        break;
                    }
                }
                Outgoing::Close { code, reason } => {
                    let _ = sink
                        .send(Message::Close(Some(CloseFrame {
                            code,
                            reason: reason.into(),
                        })))
                        .await;
                    break;
                }
            }
        }
    });

    // Announce outside the socket loop so a slow presence query never delays
    // the first frames. This is a transition, not every connection.
    if registration.first_connection {
        crate::presence::announce(&state, auth.user.id, true).await;
    }

    let idle = Duration::from_secs(state.settings.ws_idle_timeout_secs.max(1));
    loop {
        let message = match tokio::time::timeout(idle, stream.next()).await {
            Ok(Some(message)) => message,
            Ok(None) => break,
            // Idle timeout: the client sent nothing for too long.
            Err(_) => break,
        };
        match message {
            Ok(Message::Text(text)) => {
                if let Err(error) = handle_frame(&state, &auth, text.as_str()).await {
                    // Use the client-safe message so internal/store details are
                    // never leaked over the socket (matching the HTTP path).
                    state.hub.send_to(
                        auth.user.id,
                        &events::error(error.code(), &error.client_message()),
                    );
                }
            }
            Ok(Message::Close(_)) => break,
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let went_offline = state.hub.unregister(auth.user.id, connection_id);
    writer.abort();
    if went_offline {
        // A user who drops offline leaves every guild voice channel.
        let _ = crate::guilds::clear_voice_for_user(&state, auth.user.id).await;
        crate::presence::announce(&state, auth.user.id, false).await;
    }
}

async fn handle_frame(state: &AppState, auth: &Auth, text: &str) -> Result<()> {
    state.check_rate(
        &format!("ws-frame:{}", auth.user.id),
        state.settings.rate_ws_frames_per_min,
        Duration::from_secs(60),
    )?;
    let value: Value = serde_json::from_str(text)
        .map_err(|_| AppError::BadRequest("invalid JSON frame".to_string()))?;
    let kind = value
        .get("type")
        .and_then(Value::as_str)
        .unwrap_or_default();

    match kind {
        "ping" => {
            state.hub.send_to(auth.user.id, &events::pong(now_ms()));
        }
        "subscribe" => {
            let requested: Vec<i64> = value
                .get("chat_ids")
                .and_then(Value::as_array)
                .map(|items| items.iter().filter_map(Value::as_i64).take(200).collect())
                .unwrap_or_default();
            // One batched membership query instead of one per chat id.
            let allowed: std::collections::HashSet<i64> = state
                .store
                .member_chat_ids(auth.user.id, &requested)
                .await?
                .into_iter()
                .collect();
            let subscribed: Vec<i64> = requested
                .into_iter()
                .filter(|chat_id| allowed.contains(chat_id))
                .collect();
            state
                .hub
                .send_to(auth.user.id, &events::subscribed(&subscribed));
        }
        "typing" => {
            let chat_id = value
                .get("chat_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| AppError::BadRequest("chat_id is required".to_string()))?;
            let member = require_member(state, chat_id, auth.user.id).await?;
            crate::chats::ensure_not_muted(&member)?;
            let members = state.store.member_ids(chat_id).await?;
            let recipients: Vec<i64> = members
                .into_iter()
                .filter(|user_id| *user_id != auth.user.id)
                .collect();
            state
                .hub
                .broadcast(&recipients, &events::typing(chat_id, auth.user.id));
        }
        kind if kind.starts_with("call.") => {
            state.check_rate(
                &format!("call:{}", auth.user.id),
                120,
                Duration::from_secs(60),
            )?;
            let to_user_id = value
                .get("to_user_id")
                .and_then(Value::as_i64)
                .ok_or_else(|| AppError::BadRequest("to_user_id is required".to_string()))?;
            state
                .store
                .user_by_id(to_user_id)
                .await?
                .filter(|user| !user.is_deleted())
                .ok_or_else(|| AppError::NotFound("user not found".to_string()))?;
            if !state.store.share_chat(auth.user.id, to_user_id).await?
                && !state.store.share_guild(auth.user.id, to_user_id).await?
            {
                return Err(AppError::Forbidden(
                    "call signalling requires a shared chat or guild".to_string(),
                ));
            }
            let mut frame = value.clone();
            if let Some(object) = frame.as_object_mut() {
                object.insert("from_user_id".to_string(), Value::from(auth.user.id));
            }
            state.hub.send_to(to_user_id, &frame);
        }
        _ => {
            return Err(AppError::BadRequest("unknown frame type".to_string()));
        }
    }
    Ok(())
}
