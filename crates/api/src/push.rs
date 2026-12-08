//! Push-notification registration DTOs.

use serde::{Deserialize, Serialize};

/// Registers (or replaces) the push token of the current device.
///
/// The token is bound to the device from the access token, so a client cannot
/// accidentally attach one device's token to another device.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RegisterPushTokenRequest {
    /// Provider name (`fcm` or `ntfy`). Must match the server's active
    /// `PUSH_PROVIDER`; omitted means the active provider.
    #[serde(default)]
    pub provider: Option<String>,
    /// FCM registration token, or a ntfy topic / UnifiedPush endpoint.
    pub token: String,
}
