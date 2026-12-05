//! In-memory per-IP and per-user rate limiting.

use crate::error::AppError;
use crate::state::AppState;
use axum::extract::{ConnectInfo, FromRequestParts, Request, State};
use axum::http::HeaderMap;
use axum::http::request::Parts;
use axum::middleware::Next;
use axum::response::IntoResponse;
use axum::response::Response;
use dashmap::DashMap;
use ipnet::IpNet;
use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::{Duration, Instant};

struct Bucket {
    tokens: f64,
    last: Instant,
}

/// Simple in-memory token bucket keyed by an arbitrary string.
#[derive(Clone, Default)]
pub struct RateLimiter {
    buckets: Arc<DashMap<String, Bucket>>,
}

impl RateLimiter {
    pub fn new() -> Self {
        Self::default()
    }

    /// Returns `true` when the request is allowed.
    pub fn check(&self, key: &str, limit: u32, window: Duration) -> bool {
        if limit == 0 {
            return true;
        }
        let capacity = limit as f64;
        let now = Instant::now();
        let mut bucket = self
            .buckets
            .entry(key.to_string())
            .or_insert_with(|| Bucket {
                tokens: capacity,
                last: now,
            });
        let elapsed = now.saturating_duration_since(bucket.last).as_secs_f64();
        let refill = elapsed * capacity / window.as_secs_f64().max(0.001);
        bucket.tokens = (bucket.tokens + refill).min(capacity);
        bucket.last = now;
        if bucket.tokens >= 1.0 {
            bucket.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    fn prune(&self) {
        if self.buckets.len() > 50_000 {
            let cutoff = Instant::now()
                .checked_sub(Duration::from_secs(600))
                .unwrap_or_else(Instant::now);
            self.buckets.retain(|_, bucket| bucket.last > cutoff);
        }
    }
}

/// Resolves the client IP, honouring `X-Forwarded-For` only from trusted proxies.
///
/// The chain is walked from right to left, skipping trusted proxies, so a
/// client cannot spoof its address by prepending a fake entry when the proxy
/// appends the real peer.
pub fn resolve_ip(peer: Option<IpAddr>, headers: &HeaderMap, trusted: &[IpNet]) -> Option<IpAddr> {
    let peer = peer?;
    if !trusted.iter().any(|network| network.contains(&peer)) {
        return Some(peer);
    }
    if let Some(value) = headers
        .get("x-forwarded-for")
        .and_then(|value| value.to_str().ok())
    {
        let chain: Vec<IpAddr> = value
            .split(',')
            .filter_map(|part| part.trim().parse().ok())
            .collect();
        for ip in chain.iter().rev() {
            if trusted.iter().any(|network| network.contains(ip)) {
                continue;
            }
            return Some(*ip);
        }
        if let Some(first) = chain.first() {
            return Some(*first);
        }
    }
    if let Some(value) = headers
        .get("x-real-ip")
        .and_then(|value| value.to_str().ok())
        && let Ok(ip) = value.trim().parse::<IpAddr>()
    {
        return Some(ip);
    }
    Some(peer)
}

/// Extracts the connection peer address (if the server was started with
/// `ConnectInfo` support).
pub struct PeerAddr(pub Option<SocketAddr>);

impl FromRequestParts<AppState> for PeerAddr {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        _state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let address = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0);
        Ok(PeerAddr(address))
    }
}

/// Extracts the client IP for use in handlers.
pub struct ClientIp(pub Option<IpAddr>);

impl FromRequestParts<AppState> for ClientIp {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(
        parts: &mut Parts,
        state: &AppState,
    ) -> Result<Self, Self::Rejection> {
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|info| info.0.ip());
        Ok(ClientIp(resolve_ip(
            peer,
            &parts.headers,
            &state.settings.trusted_proxies,
        )))
    }
}

/// Global per-IP limiter applied to every route.
pub async fn ip_limit(
    State(state): State<AppState>,
    PeerAddr(peer): PeerAddr,
    request: Request,
    next: Next,
) -> Response {
    state.limiter.prune();
    let ip = resolve_ip(
        peer.map(|address| address.ip()),
        request.headers(),
        &state.settings.trusted_proxies,
    );
    let key = format!(
        "ip:{}",
        ip.map(|value| value.to_string())
            .unwrap_or_else(|| "unknown".to_string())
    );
    if !state.limiter.check(
        &key,
        state.settings.rate_ip_per_min,
        Duration::from_secs(60),
    ) {
        return AppError::TooManyRequests("rate limit exceeded".to_string()).into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    fn chain(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", HeaderValue::from_str(value).unwrap());
        headers
    }

    #[test]
    fn ignores_xff_from_untrusted_peer() {
        let ip = resolve_ip(
            Some("203.0.113.9".parse().unwrap()),
            &chain("1.2.3.4"),
            &["10.0.0.0/8".parse().unwrap()],
        );
        assert_eq!(ip, Some("203.0.113.9".parse().unwrap()));
    }

    #[test]
    fn walks_xff_from_the_right_and_skips_trusted_hops() {
        let trusted = ["10.0.0.0/8".parse().unwrap()];
        let peer = Some("10.0.0.5".parse().unwrap());
        assert_eq!(
            resolve_ip(peer, &chain("1.2.3.4, 10.0.0.7"), &trusted),
            Some("1.2.3.4".parse().unwrap())
        );
        assert_eq!(
            resolve_ip(peer, &chain("1.2.3.4, 5.6.7.8"), &trusted),
            Some("5.6.7.8".parse().unwrap())
        );
    }
}
