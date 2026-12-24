//! Limits per client address, for requests that name no account yet.

use std::{
    net::{IpAddr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use axum::{
    extract::{ConnectInfo, State},
    http::{HeaderMap, Request},
    middleware::Next,
    response::{IntoResponse, Response},
};

use crate::{error::ApiError, infra::throttle::Throttle};

pub struct RateLimiter {
    clients: Throttle<IpAddr>,
    trusted_proxy_hops: usize,
}

impl RateLimiter {
    pub fn per_minute(limit: u32) -> Self {
        Self::new(limit, Duration::from_secs(60))
    }

    pub fn per_hour(limit: u32) -> Self {
        Self::new(limit, Duration::from_secs(60 * 60))
    }

    fn new(limit: u32, window: Duration) -> Self {
        Self {
            clients: Throttle::new(limit, window),
            trusted_proxy_hops: 0,
        }
    }

    /// Behind a reverse proxy every connection comes from the proxy, so all
    /// clients would share one bucket. With `hops` proxies in front, the
    /// client is read from `X-Forwarded-For` instead, skipping the entries
    /// those proxies appended. Entries further left are client-supplied and
    /// never trusted.
    pub fn trusting_proxy_hops(mut self, hops: usize) -> Self {
        self.trusted_proxy_hops = hops;
        self
    }

    fn client_ip(&self, headers: &HeaderMap, peer: IpAddr) -> IpAddr {
        if self.trusted_proxy_hops == 0 {
            return peer;
        }
        // The chain as the last proxy saw it: forwarded entries, then the peer.
        let forwarded: Vec<&str> = headers
            .get_all("x-forwarded-for")
            .iter()
            .filter_map(|value| value.to_str().ok())
            .flat_map(|value| value.split(','))
            .map(str::trim)
            .collect();
        let index = forwarded.len().saturating_sub(self.trusted_proxy_hops);
        // Parsed only once chosen. Skipping entries that do not parse would
        // shift the count and land on one the client wrote.
        forwarded
            .get(index)
            .and_then(|entry| parse_address(entry))
            .unwrap_or(peer)
    }

    fn allow(&self, ip: IpAddr) -> bool {
        self.clients.take(network_of(ip))
    }
}

/// Some proxies append the port as well.
fn parse_address(entry: &str) -> Option<IpAddr> {
    entry
        .parse::<IpAddr>()
        .ok()
        .or_else(|| entry.parse::<SocketAddr>().ok().map(|socket| socket.ip()))
}

/// What counts as one client. An IPv6 connection comes with a /64 of its own,
/// so counting single addresses would hand each client 2^64 allowances.
fn network_of(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(address) => {
            let [a, b, c, d, ..] = address.segments();
            IpAddr::V6(Ipv6Addr::new(a, b, c, d, 0, 0, 0, 0))
        }
        address => address,
    }
}

pub async fn enforce(
    State(limiter): State<Arc<RateLimiter>>,
    request: Request<axum::body::Body>,
    next: Next,
) -> Response {
    let peer = request
        .extensions()
        .get::<ConnectInfo<SocketAddr>>()
        .map(|value| value.0.ip())
        .unwrap_or(IpAddr::from([127, 0, 0, 1]));
    let ip = limiter.client_ip(request.headers(), peer);
    // For checking ENVBYTE_TRUSTED_PROXY_HOPS: with debug logging on, this
    // must show your own address and not a proxy's.
    tracing::debug!(client = %ip, "request from");
    if !limiter.allow(ip) {
        return ApiError::too_many(
            "too many requests from your network",
            limiter.clients.window(),
        )
        .into_response();
    }
    next.run(request).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_requests_above_limit() {
        let limiter = RateLimiter::per_minute(2);
        let ip = IpAddr::from([127, 0, 0, 1]);
        assert!(limiter.allow(ip));
        assert!(limiter.allow(ip));
        assert!(!limiter.allow(ip));
    }

    #[test]
    fn one_ipv6_network_is_one_client() {
        let limiter = RateLimiter::per_minute(1);
        let address = |value: &str| value.parse::<IpAddr>().unwrap();
        assert!(limiter.allow(address("2001:db8:1:2::1")));
        assert!(!limiter.allow(address("2001:db8:1:2:ffff:ffff:ffff:ffff")));
        assert!(limiter.allow(address("2001:db8:1:3::1")));
        // The same IPv4 client, however it is written.
        assert!(limiter.allow(address("203.0.113.9")));
        assert!(!limiter.allow(address("::ffff:203.0.113.9")));
        assert!(limiter.allow(address("203.0.113.10")));
    }

    fn forwarded(value: &str) -> HeaderMap {
        let mut headers = HeaderMap::new();
        headers.insert("x-forwarded-for", value.parse().unwrap());
        headers
    }

    #[test]
    fn ignores_forwarded_header_unless_proxies_are_trusted() {
        let limiter = RateLimiter::per_minute(1);
        let peer = IpAddr::from([10, 0, 0, 1]);
        assert_eq!(limiter.client_ip(&forwarded("203.0.113.9"), peer), peer);
    }

    #[test]
    fn reads_the_client_appended_by_the_trusted_proxy() {
        let limiter = RateLimiter::per_minute(1).trusting_proxy_hops(1);
        let peer = IpAddr::from([10, 0, 0, 1]);
        let client = IpAddr::from([203, 0, 113, 9]);
        assert_eq!(limiter.client_ip(&forwarded("203.0.113.9"), peer), client);
        assert_eq!(
            limiter.client_ip(&forwarded("203.0.113.9:4711"), peer),
            client
        );
        // A spoofed entry prepended by the client is skipped.
        assert_eq!(
            limiter.client_ip(&forwarded("1.2.3.4, 203.0.113.9"), peer),
            client
        );
    }

    #[test]
    fn an_unreadable_entry_never_exposes_one_the_client_wrote() {
        let limiter = RateLimiter::per_minute(1).trusting_proxy_hops(1);
        let peer = IpAddr::from([10, 0, 0, 1]);
        assert_eq!(
            limiter.client_ip(&forwarded("1.2.3.4, unknown"), peer),
            peer
        );
    }

    #[test]
    fn falls_back_to_the_leftmost_address_when_the_chain_is_short() {
        let limiter = RateLimiter::per_minute(1).trusting_proxy_hops(2);
        let peer = IpAddr::from([10, 0, 0, 1]);
        assert_eq!(limiter.client_ip(&HeaderMap::new(), peer), peer);
        assert_eq!(
            limiter.client_ip(&forwarded("203.0.113.9"), peer),
            IpAddr::from([203, 0, 113, 9])
        );
    }
}
