//! Public meta endpoints: health, root and the capability document.

use crate::error::{AppError, Result};
use crate::state::AppState;
use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use messenger_api::HealthDto;
use messenger_domain::ALLOWED_REACTIONS;
use serde_json::{Value, json};

/// Padding buckets from plan §10 (4 KiB ..= 48 MiB).
const PADDING_BUCKETS: [i64; 23] = [
    4_096, 8_192, 16_384, 32_768, 65_536, 131_072, 196_608, 262_144, 393_216, 524_288, 786_432,
    1_048_576, 1_572_864, 2_097_152, 3_145_728, 4_194_304, 6_291_456, 8_388_608, 12_582_912,
    16_777_216, 25_165_824, 33_554_432, 50_331_648,
];

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/", get(root))
        .route("/health", get(health))
        .route("/.well-known/messenger", get(capabilities))
}

fn version() -> &'static str {
    env!("CARGO_PKG_VERSION")
}

pub async fn root() -> Json<Value> {
    Json(json!({
        "name": "messenger",
        "version": version(),
        "status": "ok",
    }))
}

fn database_name(backend: messenger_store::Backend) -> &'static str {
    match backend {
        messenger_store::Backend::Sqlite => "sqlite",
        messenger_store::Backend::Postgres => "postgres",
    }
}

pub async fn health(State(state): State<AppState>) -> Result<Json<HealthDto>> {
    match state.store.ping().await {
        Ok(()) => Ok(Json(HealthDto {
            status: "ok".to_string(),
            version: version().to_string(),
            database: database_name(state.store.backend()).to_string(),
        })),
        Err(error) => {
            tracing::error!(%error, "health check failed");
            Err(AppError::Unavailable("database is unavailable".to_string()))
        }
    }
}

pub async fn capabilities(State(state): State<AppState>) -> Json<Value> {
    let turn_enabled = state.settings.turn_secret.is_some() && !state.settings.turn_urls.is_empty();
    // FCM can show a provider-generated fallback; ntfy topic mode shows a
    // generic text and UnifiedPush endpoints receive the raw data payload.
    let push_data_only =
        !(state.push.provider_name() == "fcm" && state.settings.push_fallback_notification);
    // ntfy clients need the server URL to subscribe to a topic.
    let push_endpoint = (state.push.provider_name() == "ntfy")
        .then(|| state.settings.ntfy_url.clone())
        .flatten();
    Json(json!({
        "name": "messenger",
        "version": version(),
        "rest": {
            "protocols": ["h2", "http/1.1"],
            "http3": false,
            "grpc": false
        },
        "grpc": null,
        "ws": { "url": "/v1/ws", "ticket_url": "/v1/ws/ticket" },
        "limits": {
            "upload_bytes": state.settings.max_upload_bytes,
            "max_attachments": state.settings.max_attachments,
            "max_message_bytes": state.settings.max_message_bytes,
            "max_bulk_messages": state.settings.max_bulk_messages,
            "bundles_per_hour_per_target": state.settings.rate_bundle_per_hour,
            "chat_create_per_hour": state.settings.rate_chat_create_per_hour,
            "avatar_uploads_per_hour": state.settings.rate_avatar_per_hour,
            "max_chat_members": state.settings.max_group_members,
            "padding_buckets": PADDING_BUCKETS,
        },
        "reactions": ALLOWED_REACTIONS,
        "channels": {
            "enabled": true,
            "public_usernames": true,
            "comments": true,
            "comments_reactions": true,
            "threaded_posts": true,
            "roles": ["member", "moderator", "admin", "owner"],
        },
        "guilds": {
            "enabled": true,
            "text_channels": true,
            "voice_channels": true,
            "voice_signaling": "websocket-call-relay",
            "roles": ["member", "moderator", "admin", "owner"],
        },
        "turn": { "enabled": turn_enabled },
        "e2ee": { "opaque_server": true, "client_crypto_required": true },
        "push": {
            "enabled": state.push.is_enabled(),
            "provider": state.push.provider_name(),
            "endpoint": push_endpoint,
            "data_only": push_data_only,
        },
        "sealed_sender": {
            "enabled": state.settings.sealed_sender_enabled,
            "sender_certificate_ttl_seconds": state.settings.sealed_sender_cert_ttl_secs,
            "server_certificate_ttl_seconds": state.settings.sealed_server_cert_ttl_secs,
            "root_key_url": "/v1/sealed/root-key",
            "sender_certificate_url": "/v1/sealed/sender-certificate",
        },
    }))
}
