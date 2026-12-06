//! Router assembly, body limits, timeouts and middleware.

use crate::state::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use messenger_domain::{MAX_SEALED_ENVELOPE_BYTES, MAX_SEALED_ENVELOPES_PER_SEND};
use std::time::Duration;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

pub fn build(state: AppState) -> Router {
    let max_request_bytes = state.settings.max_request_bytes;
    let request_timeout = Duration::from_secs(state.settings.http_timeout_secs.max(1));

    // Unauthenticated JSON endpoints must not accept an upload-sized body: cap
    // them so an anonymous request cannot force a huge allocation.
    const AUTH_BODY_LIMIT: usize = 64 * 1024;
    // Sealed submissions carry base64-encoded envelopes; bound them by the
    // protocol maximum (plus base64/JSON overhead) instead of the upload limit.
    let sealed_body_limit = MAX_SEALED_ENVELOPES_PER_SEND
        .saturating_mul(MAX_SEALED_ENVELOPE_BYTES * 4 / 3 + 256)
        .saturating_add(128 * 1024);

    // Routes that may legitimately carry a large (message/upload) body share the
    // full request limit; each subrouter carries exactly one body limit so there
    // is no ambiguity about which cap applies.
    let bulk = Router::new()
        .merge(crate::users::routes())
        .merge(crate::chats::routes())
        .merge(crate::guilds::routes())
        .merge(crate::messages::routes())
        .merge(crate::reactions::routes())
        .merge(crate::e2ee::routes())
        .merge(crate::calls::routes())
        .merge(crate::moderation::routes())
        .layer(DefaultBodyLimit::max(max_request_bytes));

    // Everything except the WebSocket endpoints gets a request timeout; the
    // timeout is applied before `/v1/ws` is merged in so a long-lived upgraded
    // socket is not killed.
    let base = Router::new()
        .merge(crate::meta::routes())
        .merge(crate::auth::routes().layer(DefaultBodyLimit::max(AUTH_BODY_LIMIT)))
        .merge(bulk)
        .merge(crate::files::routes().layer(DefaultBodyLimit::max(max_request_bytes)))
        .merge(crate::sealed::routes().layer(DefaultBodyLimit::max(sealed_body_limit)))
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            request_timeout,
        ));

    base.merge(crate::ws::routes())
        .layer(middleware::from_fn_with_state(
            state.clone(),
            crate::ratelimit::ip_limit,
        ))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(|request: &axum::http::Request<axum::body::Body>| {
                    tracing::debug_span!(
                        "http",
                        method = %request.method(),
                        path = %request.uri().path()
                    )
                })
                .on_request(()),
        )
        .with_state(state)
}
