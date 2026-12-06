//! Router assembly, body limits, timeouts and middleware.

use crate::state::AppState;
use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::http::StatusCode;
use axum::middleware;
use std::time::Duration;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::TraceLayer;

pub fn build(state: AppState) -> Router {
    let max_request_bytes = state.settings.max_request_bytes;
    let request_timeout = Duration::from_secs(state.settings.http_timeout_secs.max(1));

    // Everything except the WebSocket endpoints gets a request timeout. The
    // timeout is applied before the `/v1/ws` routes are merged in, because a
    // timeout around a long-lived upgraded socket would kill it.
    let base = Router::new()
        .merge(crate::meta::routes())
        .merge(crate::auth::routes())
        .merge(crate::users::routes())
        .merge(crate::chats::routes())
        .merge(crate::guilds::routes())
        .merge(crate::messages::routes())
        .merge(crate::reactions::routes())
        .merge(crate::files::routes())
        .merge(crate::e2ee::routes())
        .merge(crate::sealed::routes())
        .merge(crate::calls::routes())
        .merge(crate::moderation::routes())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::REQUEST_TIMEOUT,
            request_timeout,
        ));

    base.merge(crate::ws::routes())
        .layer(DefaultBodyLimit::max(max_request_bytes))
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
