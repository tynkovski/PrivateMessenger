//! Shared application state.

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::ratelimit::RateLimiter;
use crate::settings::Settings;
use dashmap::DashMap;
use messenger_realtime::Hub;
use messenger_store::Store;
use std::sync::Arc;
use std::time::Duration;

/// One-time ticket used to open a WebSocket without putting a token in the URL.
#[derive(Clone)]
pub struct WsTicket {
    pub auth: Auth,
    pub expires_at: i64,
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub hub: Hub,
    pub settings: Arc<Settings>,
    pub limiter: RateLimiter,
    pub ws_tickets: Arc<DashMap<String, WsTicket>>,
}

impl AppState {
    pub fn new(store: Store, settings: Settings) -> Self {
        let hub = Hub::with_limits(
            settings.ws_max_connections_per_user,
            settings.ws_max_connections_total,
        );
        Self {
            store: Arc::new(store),
            hub,
            settings: Arc::new(settings),
            limiter: RateLimiter::new(),
            ws_tickets: Arc::new(DashMap::new()),
        }
    }

    /// Checks an in-memory token bucket and maps failure to `429`.
    pub fn check_rate(&self, key: &str, limit: u32, window: Duration) -> Result<()> {
        if self.limiter.check(key, limit, window) {
            Ok(())
        } else {
            Err(AppError::TooManyRequests(
                "rate limit exceeded, try again later".to_string(),
            ))
        }
    }
}
