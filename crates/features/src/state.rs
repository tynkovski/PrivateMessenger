//! Shared application state.

use crate::auth::Auth;
use crate::error::{AppError, Result};
use crate::push::PushService;
use crate::ratelimit::RateLimiter;
use crate::settings::Settings;
use dashmap::DashMap;
use messenger_crypto::SealedSenderKeys;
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

/// A user currently connected to a guild voice channel. Keyed by
/// `(guild_id, user_id)` so a user occupies at most one voice channel per guild.
#[derive(Clone, Debug)]
pub struct VoiceParticipant {
    pub guild_id: i64,
    pub channel_id: i64,
    pub user_id: i64,
    pub device_pk: i64,
    pub joined_at: i64,
    pub muted: bool,
    /// `Some(id)` means a moderator server-muted this participant; `None` means
    /// the mute (if any) is a self-mute.
    pub muted_by: Option<i64>,
    pub deafened: bool,
    /// `Some(id)` means a moderator server-deafened this participant.
    pub deafened_by: Option<i64>,
}

#[derive(Clone)]
pub struct AppState {
    pub store: Arc<Store>,
    pub hub: Hub,
    pub settings: Arc<Settings>,
    pub limiter: RateLimiter,
    pub ws_tickets: Arc<DashMap<String, WsTicket>>,
    /// Ephemeral guild voice-channel rosters.
    pub voice: Arc<DashMap<(i64, i64), VoiceParticipant>>,
    /// Root/signer keys used to mint sealed-sender certificates.
    pub sealed: Arc<SealedSenderKeys>,
    /// FCM push delivery (disabled unless configured).
    pub push: Arc<PushService>,
}

impl AppState {
    pub fn new(store: Store, settings: Settings) -> Self {
        let hub = Hub::with_limits(
            settings.ws_max_connections_per_user,
            settings.ws_max_connections_total,
        );
        let sealed = Arc::new(
            SealedSenderKeys::derive(&settings.secret_key)
                .expect("deriving sealed-sender keys from a 32-byte seed cannot fail"),
        );
        let push = Arc::new(PushService::from_settings(&settings));
        Self {
            store: Arc::new(store),
            hub,
            settings: Arc::new(settings),
            limiter: RateLimiter::new(),
            ws_tickets: Arc::new(DashMap::new()),
            voice: Arc::new(DashMap::new()),
            sealed,
            push,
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
