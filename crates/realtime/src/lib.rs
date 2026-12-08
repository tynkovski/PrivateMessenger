//! In-memory WebSocket hub: maps users to their live connections.
//!
//! Each connection has a **bounded** outgoing queue. When a slow client stops
//! reading, the queue fills up and the connection is dropped instead of
//! growing memory without bound. The hub also enforces upper bounds on the
//! number of connections per user and in total.

use dashmap::DashMap;
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use tokio::sync::mpsc;

#[derive(Debug, Clone)]
pub enum Outgoing {
    Json(Value),
    Close { code: u16, reason: String },
}

struct Connection {
    id: u64,
    session_id: i64,
    device_pk: i64,
    tx: mpsc::Sender<Outgoing>,
}

/// Outcome of a successful [`Hub::register`] call.
#[derive(Debug, Clone, Copy)]
pub struct Registration {
    pub id: u64,
    /// `true` when this connection made the user online (their first one).
    pub first_connection: bool,
}

#[derive(Clone)]
pub struct Hub {
    inner: Arc<DashMap<i64, Vec<Connection>>>,
    max_per_user: usize,
    max_total: usize,
}

impl Default for Hub {
    fn default() -> Self {
        Self::with_limits(usize::MAX, usize::MAX)
    }
}

impl Hub {
    /// Unbounded (in practice) hub used by tests and small deployments.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_limits(max_per_user: usize, max_total: usize) -> Self {
        Self {
            inner: Arc::new(DashMap::new()),
            max_per_user: max_per_user.max(1),
            max_total: max_total.max(1),
        }
    }

    /// Registers a connection.
    ///
    /// Returns `None` when the per-user or global connection limit is reached;
    /// the caller must then close the socket. `first_connection` reports the
    /// online transition atomically, so concurrent connections cannot both
    /// claim to be the first one.
    pub fn register(
        &self,
        user_id: i64,
        session_id: i64,
        device_pk: i64,
        tx: mpsc::Sender<Outgoing>,
    ) -> Option<Registration> {
        if self.connection_count() >= self.max_total {
            return None;
        }
        let mut connections = self.inner.entry(user_id).or_default();
        if connections.len() >= self.max_per_user {
            return None;
        }
        let first_connection = connections.is_empty();
        static NEXT_ID: AtomicU64 = AtomicU64::new(1);
        let connection_id = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        connections.push(Connection {
            id: connection_id,
            session_id,
            device_pk,
            tx,
        });
        Some(Registration {
            id: connection_id,
            first_connection,
        })
    }

    /// Removes a connection; returns `true` when the user has no connections
    /// left (the offline transition).
    pub fn unregister(&self, user_id: i64, connection_id: u64) -> bool {
        use dashmap::mapref::entry::Entry;
        match self.inner.entry(user_id) {
            Entry::Occupied(mut entry) => {
                entry
                    .get_mut()
                    .retain(|connection| connection.id != connection_id);
                if entry.get().is_empty() {
                    entry.remove();
                    true
                } else {
                    false
                }
            }
            Entry::Vacant(_) => false,
        }
    }

    pub fn is_online(&self, user_id: i64) -> bool {
        self.inner
            .get(&user_id)
            .map(|connections| !connections.is_empty())
            .unwrap_or(false)
    }

    /// Whether a specific device has at least one live WebSocket. Pushes are
    /// skipped for devices that already receive the frame in real time.
    pub fn is_device_online(&self, user_id: i64, device_pk: i64) -> bool {
        self.inner
            .get(&user_id)
            .map(|connections| {
                connections
                    .iter()
                    .any(|connection| connection.device_pk == device_pk)
            })
            .unwrap_or(false)
    }

    /// Sends a frame to every connection of a single user.
    ///
    /// Connections whose queue is full or closed are dropped, which shuts the
    /// socket down. Returns whether at least one connection is still alive.
    pub fn send_to(&self, user_id: i64, frame: &Value) -> bool {
        let empty = match self.inner.get_mut(&user_id) {
            Some(mut connections) => {
                connections.retain(|connection| {
                    connection
                        .tx
                        .try_send(Outgoing::Json(frame.clone()))
                        .is_ok()
                });
                connections.is_empty()
            }
            None => false,
        };
        if empty {
            self.inner.remove(&user_id);
        }
        !empty
    }

    /// Sends the same frame to each distinct user once.
    pub fn broadcast(&self, user_ids: &[i64], frame: &Value) {
        let mut seen = HashSet::with_capacity(user_ids.len());
        for user_id in user_ids {
            if seen.insert(*user_id) {
                self.send_to(*user_id, frame);
            }
        }
    }

    /// Sends a frame only to the connections of a specific device.
    ///
    /// Device-targeted messages must not reach the recipient's other devices
    /// (their ciphertext would not decrypt anyway, but it also leaks routing).
    pub fn send_to_device(&self, user_id: i64, device_pk: i64, frame: &Value) -> bool {
        let empty = match self.inner.get_mut(&user_id) {
            Some(mut connections) => {
                connections.retain(|connection| {
                    connection.device_pk != device_pk
                        || connection
                            .tx
                            .try_send(Outgoing::Json(frame.clone()))
                            .is_ok()
                });
                connections.is_empty()
            }
            None => false,
        };
        if empty {
            self.inner.remove(&user_id);
        }
        !empty
    }

    /// Closes and drops every connection belonging to a specific device
    /// (used when the device is removed).
    ///
    /// Returns `true` when this removed the user's last connection, i.e. they
    /// went offline.
    pub fn close_device(&self, user_id: i64, device_pk: i64, code: u16, reason: &str) -> bool {
        use dashmap::mapref::entry::Entry;
        match self.inner.entry(user_id) {
            Entry::Occupied(mut entry) => {
                let closing: Vec<_> = entry
                    .get()
                    .iter()
                    .filter(|connection| connection.device_pk == device_pk)
                    .map(|connection| connection.tx.clone())
                    .collect();
                entry
                    .get_mut()
                    .retain(|connection| connection.device_pk != device_pk);
                for tx in closing {
                    let _ = tx.try_send(Outgoing::Close {
                        code,
                        reason: reason.to_string(),
                    });
                }
                if entry.get().is_empty() {
                    entry.remove();
                    true
                } else {
                    false
                }
            }
            Entry::Vacant(_) => false,
        }
    }

    /// Closes and drops every connection belonging to a session.
    ///
    /// Returns the users who lost their last connection and are now offline.
    pub fn close_session(&self, session_id: i64, code: u16, reason: &str) -> Vec<i64> {
        use dashmap::mapref::entry::Entry;
        let mut offline = Vec::new();
        let users: Vec<i64> = self.inner.iter().map(|entry| *entry.key()).collect();
        for user_id in users {
            let went_offline = match self.inner.entry(user_id) {
                Entry::Occupied(mut entry) => {
                    let closing: Vec<_> = entry
                        .get()
                        .iter()
                        .filter(|connection| connection.session_id == session_id)
                        .map(|connection| connection.tx.clone())
                        .collect();
                    if closing.is_empty() {
                        false
                    } else {
                        entry
                            .get_mut()
                            .retain(|connection| connection.session_id != session_id);
                        for tx in closing {
                            let _ = tx.try_send(Outgoing::Close {
                                code,
                                reason: reason.to_string(),
                            });
                        }
                        if entry.get().is_empty() {
                            entry.remove();
                            true
                        } else {
                            false
                        }
                    }
                }
                Entry::Vacant(_) => false,
            };
            if went_offline {
                offline.push(user_id);
            }
        }
        offline
    }

    /// Closes every connection of a user (logout-all, suspension, deletion).
    ///
    /// Returns `true` when the user had connections and is now offline.
    pub fn close_user(&self, user_id: i64, code: u16, reason: &str) -> bool {
        use dashmap::mapref::entry::Entry;
        match self.inner.entry(user_id) {
            Entry::Occupied(mut entry) => {
                let had_connections = !entry.get().is_empty();
                for connection in entry.get().iter() {
                    let _ = connection.tx.try_send(Outgoing::Close {
                        code,
                        reason: reason.to_string(),
                    });
                }
                entry.get_mut().clear();
                entry.remove();
                had_connections
            }
            Entry::Vacant(_) => false,
        }
    }

    /// Closes every connection of a user except the given session.
    ///
    /// Returns `true` when the user is now offline.
    pub fn close_user_except_session(&self, user_id: i64, except_session: i64) -> bool {
        use dashmap::mapref::entry::Entry;
        match self.inner.entry(user_id) {
            Entry::Occupied(mut entry) => {
                let closing: Vec<_> = entry
                    .get()
                    .iter()
                    .filter(|connection| connection.session_id != except_session)
                    .map(|connection| connection.tx.clone())
                    .collect();
                entry
                    .get_mut()
                    .retain(|connection| connection.session_id == except_session);
                for tx in closing {
                    let _ = tx.try_send(Outgoing::Close {
                        code: 1000,
                        reason: "session revoked".to_string(),
                    });
                }
                if entry.get().is_empty() {
                    entry.remove();
                    true
                } else {
                    false
                }
            }
            Entry::Vacant(_) => false,
        }
    }

    /// Sends a close frame to every connection (graceful shutdown).
    pub fn close_all(&self, code: u16, reason: &str) {
        for entry in self.inner.iter() {
            for connection in entry.value() {
                let _ = connection.tx.try_send(Outgoing::Close {
                    code,
                    reason: reason.to_string(),
                });
            }
        }
        self.inner.clear();
    }

    pub fn online_users(&self) -> Vec<i64> {
        self.inner
            .iter()
            .filter(|entry| !entry.value().is_empty())
            .map(|entry| *entry.key())
            .collect()
    }

    pub fn connection_count(&self) -> usize {
        self.inner.iter().map(|entry| entry.value().len()).sum()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn channel() -> (mpsc::Sender<Outgoing>, mpsc::Receiver<Outgoing>) {
        mpsc::channel(8)
    }

    #[test]
    fn registers_and_broadcasts_once_per_user() {
        let hub = Hub::new();
        let (tx, mut rx) = channel();
        let registration = hub.register(1, 10, 0, tx).unwrap();
        assert!(registration.first_connection);
        let frame = json!({"type": "ping"});
        hub.broadcast(&[1, 1, 2], &frame);
        assert!(hub.is_online(1));
        assert!(matches!(rx.try_recv(), Ok(Outgoing::Json(_))));
    }

    #[test]
    fn unregister_removes_offline_user() {
        let hub = Hub::new();
        let (tx, _rx) = channel();
        let registration = hub.register(7, 70, 0, tx).unwrap();
        assert!(registration.first_connection);
        assert!(hub.unregister(7, registration.id));
        assert!(!hub.is_online(7));
        // Removing an unknown connection is a no-op and does not report an
        // offline transition.
        assert!(!hub.unregister(7, registration.id));
    }

    #[test]
    fn only_the_last_connection_reports_offline() {
        let hub = Hub::new();
        let (first_tx, _first_rx) = channel();
        let (second_tx, _second_rx) = channel();
        let first = hub.register(5, 50, 0, first_tx).unwrap();
        assert!(first.first_connection);
        let second = hub.register(5, 51, 0, second_tx).unwrap();
        assert!(!second.first_connection);
        assert!(!hub.unregister(5, first.id));
        assert!(hub.is_online(5));
        assert!(hub.unregister(5, second.id));
        assert!(!hub.is_online(5));
    }

    #[test]
    fn closes_only_the_revoked_session() {
        let hub = Hub::new();
        let (old_tx, mut old_rx) = channel();
        let (new_tx, mut new_rx) = channel();
        hub.register(1, 10, 100, old_tx).unwrap();
        hub.register(1, 11, 101, new_tx).unwrap();
        let offline = hub.close_session(10, 1000, "revoked");
        assert!(matches!(old_rx.try_recv(), Ok(Outgoing::Close { .. })));
        assert!(new_rx.try_recv().is_err());
        assert!(
            offline.is_empty(),
            "the second session keeps the user online"
        );
        assert!(hub.is_online(1));
    }

    #[test]
    fn forced_close_helpers_report_offline() {
        let hub = Hub::new();
        let (phone_tx, _phone_rx) = channel();
        let (tablet_tx, _tablet_rx) = channel();
        hub.register(1, 10, 100, phone_tx).unwrap();
        hub.register(1, 11, 101, tablet_tx).unwrap();
        // Removing one device leaves the other connection online.
        assert!(!hub.close_device(1, 100, 1000, "device removed"));
        assert!(hub.is_online(1));
        // Revoking every other session drops the last connection.
        assert!(hub.close_user_except_session(1, 999));
        assert!(!hub.is_online(1));
    }

    #[test]
    fn close_user_reports_offline_once() {
        let hub = Hub::new();
        let (tx, _rx) = channel();
        hub.register(1, 10, 0, tx).unwrap();
        assert!(hub.close_user(1, 1000, "account suspended"));
        assert!(!hub.is_online(1));
        assert!(!hub.close_user(1, 1000, "again"));
    }

    #[test]
    fn full_channel_drops_the_connection() {
        let hub = Hub::new();
        // Capacity 1 is filled by the first send; the second one overflows and
        // the connection is dropped instead of buffering without bound.
        let (tx, mut rx) = mpsc::channel(1);
        hub.register(1, 10, 0, tx).unwrap();
        assert!(hub.send_to(1, &json!({"n": 1})));
        // Not reading: the next send finds the queue full and drops the client.
        hub.send_to(1, &json!({"n": 2}));
        assert!(!hub.is_online(1));
        assert!(matches!(rx.try_recv(), Ok(Outgoing::Json(_))));
    }

    #[test]
    fn enforces_per_user_and_total_limits() {
        let hub = Hub::with_limits(1, 2);
        let (tx, _rx) = channel();
        assert!(hub.register(1, 10, 0, tx).is_some());
        let (tx, _rx) = channel();
        assert!(hub.register(1, 11, 0, tx).is_none(), "per-user limit");
        let (tx, _rx) = channel();
        assert!(hub.register(2, 20, 0, tx).is_some());
        let (tx, _rx) = channel();
        assert!(hub.register(3, 30, 0, tx).is_none(), "global limit");
    }

    #[test]
    fn device_targeting_only_reaches_the_addressed_device() {
        let hub = Hub::new();
        let (phone_tx, mut phone_rx) = channel();
        let (tablet_tx, mut tablet_rx) = channel();
        hub.register(1, 10, 100, phone_tx).unwrap();
        hub.register(1, 11, 101, tablet_tx).unwrap();
        hub.send_to_device(1, 101, &json!({"for": "tablet"}));
        assert!(matches!(tablet_rx.try_recv(), Ok(Outgoing::Json(_))));
        assert!(phone_rx.try_recv().is_err());
        assert!(hub.is_online(1));
    }
}
