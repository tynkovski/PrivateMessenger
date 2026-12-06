//! Online/offline presence broadcasting.
//!
//! Presence itself lives in the in-memory [`Hub`](messenger_realtime::Hub):
//! a user is online while they have at least one WebSocket connection. This
//! module only turns connection transitions into `presence.updated` frames;
//! the audience is limited to users sharing a chat or guild so unrelated
//! accounts never observe each other's activity.

use crate::state::AppState;

/// Announces that `user_id` came online (`online = true`) or went offline
/// (`online = false`) to everyone who shares a chat or guild with them.
///
/// The user's `privacy.presence` flag is honoured: when it is off, no frame is
/// sent at all (matching the HTTP DTOs, which hide the field). Presence is
/// best-effort, so storage failures are logged and dropped rather than failing
/// the socket that triggered the announcement.
pub async fn announce(state: &AppState, user_id: i64, online: bool) {
    announce_inner(state, user_id, online).await;
}

/// Announces offline for each user in `user_ids`, deduplicating repeats.
///
/// Used by the forced-disconnect paths (logout, session revocation, bans,
/// device removal), which drop hub connections directly instead of going
/// through [`Hub::unregister`](messenger_realtime::Hub::unregister).
pub async fn announce_offline(state: &AppState, user_ids: impl IntoIterator<Item = i64>) {
    let mut seen = std::collections::HashSet::new();
    for user_id in user_ids {
        if seen.insert(user_id) {
            announce_inner(state, user_id, false).await;
        }
    }
}

async fn announce_inner(state: &AppState, user_id: i64, online: bool) {
    let user = match state.store.user_by_id(user_id).await {
        Ok(Some(user)) => user,
        Ok(None) => return,
        Err(error) => {
            tracing::warn!(user_id, %error, "presence: failed to load user");
            return;
        }
    };
    if user.privacy_presence == 0 {
        return;
    }
    let recipients = match state.store.related_user_ids(user_id).await {
        Ok(recipients) => recipients,
        Err(error) => {
            tracing::warn!(user_id, %error, "presence: failed to load audience");
            return;
        }
    };
    state.hub.broadcast(
        &recipients,
        &crate::events::presence_updated(user_id, online),
    );
}
