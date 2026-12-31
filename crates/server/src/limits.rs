//! Abuse limits: configurable caps and token-bucket rate limiting.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr};
use std::time::Instant;

/// Key for per-address limits and bans. A single IPv6 host usually controls a
/// whole /64 (often more), so IPv6 is limited per /64 network, IPv4 per address.
pub fn limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V4(v4) => IpAddr::V4(v4),
        IpAddr::V6(v6) => {
            let s = v6.segments();
            IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
        }
    }
}

/// The larger network behind an IPv6 address: a /48 is what one customer can
/// get at most, and holds 65536 of the /64s above. `None` for IPv4.
fn wide_key(ip: IpAddr) -> Option<IpAddr> {
    match limit_key(ip) {
        IpAddr::V4(_) => None,
        IpAddr::V6(v6) => {
            let s = v6.segments();
            Some(IpAddr::V6(Ipv6Addr::new(s[0], s[1], s[2], 0, 0, 0, 0, 0)))
        }
    }
}

/// How an IP ban is stored and matched: the address for IPv4, the /64 for IPv6.
pub fn ban_key(ip: IpAddr) -> String {
    match limit_key(ip) {
        IpAddr::V4(v4) => v4.to_string(),
        IpAddr::V6(v6) => format!("{v6}/64"),
    }
}

/// Nesting depth of channels; top-level channels have depth 1.
pub const MAX_CHANNEL_DEPTH: usize = 5;

/// Initial limits for a new server; admins change them from the client later.
#[derive(Clone, Debug)]
pub struct Limits {
    /// Registered clients at once.
    pub max_clients: usize,
    /// Open connections (including handshakes) per remote IP.
    pub max_connections_per_ip: usize,
    pub max_channels: usize,
    /// Minimum identity proof of work, see `voicechat_protocol::security_level`.
    pub min_security_level: u8,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_clients: 64,
            max_connections_per_ip: 4,
            max_channels: 200,
            min_security_level: 18,
        }
    }
}

/// Classic token bucket: holds up to `burst` tokens, refilled at `per_sec`.
#[derive(Clone, Debug)]
pub struct Bucket {
    tokens: f64,
    burst: f64,
    per_sec: f64,
    last: Instant,
}

impl Bucket {
    pub fn new(per_sec: f64, burst: f64) -> Self {
        Self {
            tokens: burst,
            burst,
            per_sec,
            last: Instant::now(),
        }
    }

    fn refill(&mut self) {
        let now = Instant::now();
        let elapsed = now.duration_since(self.last).as_secs_f64();
        self.tokens = (self.tokens + elapsed * self.per_sec).min(self.burst);
        self.last = now;
    }

    /// Takes one token if available.
    pub fn take(&mut self) -> bool {
        self.refill();
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }

    /// True if a token is available, without taking it.
    pub fn has_token(&mut self) -> bool {
        self.refill();
        self.tokens >= 1.0
    }

    /// Consumes one token even if that drives the bucket negative, so
    /// repeated offenders wait longer.
    pub fn charge(&mut self) {
        self.refill();
        self.tokens = (self.tokens - 1.0).max(-self.burst);
    }

    fn is_full(&mut self) -> bool {
        self.refill();
        self.tokens >= self.burst
    }
}

/// Failed password / privilege-key attempts per IP, shared by all connections
/// from that address so reconnecting doesn't reset the counter.
pub struct FailureLimiter {
    buckets: HashMap<IpAddr, Bucket>,
    /// The same per IPv6 /48, with more room: hopping between the /64s of
    /// one network doesn't give endless attempts.
    wide: HashMap<IpAddr, Bucket>,
}

const FAILURE_BURST: f64 = 5.0;
/// One more attempt every 20 seconds after the burst is used up.
const FAILURE_REFILL_PER_SEC: f64 = 1.0 / 20.0;
const WIDE_FAILURE_BURST: f64 = 30.0;
const WIDE_FAILURE_REFILL_PER_SEC: f64 = 1.0 / 5.0;
const MAX_TRACKED_IPS: usize = 4096;

impl FailureLimiter {
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
            wide: HashMap::new(),
        }
    }

    pub fn allowed(&mut self, ip: IpAddr) -> bool {
        let wide_ok = wide_key(ip).is_none_or(|k| self.wide.get_mut(&k).is_none_or(Bucket::has_token));
        wide_ok && self.buckets.get_mut(&limit_key(ip)).is_none_or(Bucket::has_token)
    }

    pub fn record_failure(&mut self, ip: IpAddr) {
        if self.buckets.len() >= MAX_TRACKED_IPS {
            // Forget addresses that have fully recovered.
            self.buckets.retain(|_, b| !b.is_full());
        }
        if self.wide.len() >= MAX_TRACKED_IPS {
            self.wide.retain(|_, b| !b.is_full());
        }
        if let Some(key) = wide_key(ip) {
            self.wide
                .entry(key)
                .or_insert_with(|| Bucket::new(WIDE_FAILURE_REFILL_PER_SEC, WIDE_FAILURE_BURST))
                .charge();
        }
        self.buckets
            .entry(limit_key(ip))
            .or_insert_with(|| Bucket::new(FAILURE_REFILL_PER_SEC, FAILURE_BURST))
            .charge();
    }

    /// Charges an attempt before checking it, so parallel attempts from one
    /// network can't all slip through before the first failure is counted.
    /// Returns false if no attempt is allowed. Call [`Self::refund`] on success.
    pub fn begin_attempt(&mut self, ip: IpAddr) -> bool {
        if !self.allowed(ip) {
            return false;
        }
        self.record_failure(ip);
        true
    }

    pub fn refund(&mut self, ip: IpAddr) {
        let wide = wide_key(ip).and_then(|k| self.wide.get_mut(&k));
        for b in self.buckets.get_mut(&limit_key(ip)).into_iter().chain(wide) {
            b.refill();
            b.tokens = (b.tokens + 1.0).min(b.burst);
        }
    }
}

/// Handshakes at once from one IPv4 address or IPv6 /48, so a single network
/// can't take up all of them.
const MAX_HANDSHAKES_PER_NETWORK: usize = 16;

/// Open connections per network, and how many are still in the handshake.
#[derive(Default)]
pub struct ConnectionCounter {
    handshaking: usize,
    /// Of those, per IPv4 address or IPv6 /48.
    handshaking_per_network: HashMap<IpAddr, usize>,
    per_ip: HashMap<IpAddr, usize>,
}

fn decrement(map: &mut HashMap<IpAddr, usize>, key: IpAddr) {
    if let Some(n) = map.get_mut(&key) {
        *n -= 1;
        if *n == 0 {
            map.remove(&key);
        }
    }
}

impl ConnectionCounter {
    /// A new connection starts in the handshake; `max_handshaking` bounds
    /// those server-wide, `max_per_ip` all connections of one network.
    pub fn try_acquire(&mut self, ip: IpAddr, max_handshaking: usize, max_per_ip: usize) -> bool {
        let network = wide_key(ip).unwrap_or(limit_key(ip));
        let ip = limit_key(ip);
        let n = self.per_ip.get(&ip).copied().unwrap_or(0);
        let from_network = self.handshaking_per_network.get(&network).copied().unwrap_or(0);
        if self.handshaking >= max_handshaking || from_network >= MAX_HANDSHAKES_PER_NETWORK || n >= max_per_ip {
            return false;
        }
        self.handshaking += 1;
        self.handshaking_per_network.insert(network, from_network + 1);
        self.per_ip.insert(ip, n + 1);
        true
    }

    pub fn end_handshake(&mut self, ip: IpAddr) {
        self.handshaking = self.handshaking.saturating_sub(1);
        decrement(&mut self.handshaking_per_network, wide_key(ip).unwrap_or(limit_key(ip)));
    }

    pub fn release(&mut self, ip: IpAddr, still_handshaking: bool) {
        if still_handshaking {
            self.end_handshake(ip);
        }
        decrement(&mut self.per_ip, limit_key(ip));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bucket_allows_burst_then_blocks() {
        let mut b = Bucket::new(0.0, 3.0);
        assert!(b.take() && b.take() && b.take());
        assert!(!b.take());
    }

    #[test]
    fn failures_lock_out_ip() {
        let mut f = FailureLimiter::new();
        let ip: IpAddr = "203.0.113.7".parse().unwrap();
        let other: IpAddr = "203.0.113.8".parse().unwrap();
        for _ in 0..5 {
            assert!(f.allowed(ip));
            f.record_failure(ip);
        }
        assert!(!f.allowed(ip));
        assert!(f.allowed(other));
    }

    #[test]
    fn ipv6_is_limited_per_64() {
        let a: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let b: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other: IpAddr = "2001:db8:1:3::1".parse().unwrap();
        let mut c = ConnectionCounter::default();
        assert!(c.try_acquire(a, 10, 1));
        assert!(!c.try_acquire(b, 10, 1), "same /64");
        assert!(c.try_acquire(other, 10, 1));
        c.release(a, true);
        assert!(c.try_acquire(b, 10, 1), "slot freed");
        assert_eq!(ban_key(a), "2001:db8:1:2::/64");
        assert_eq!(ban_key(b), ban_key(a));
        let mapped: IpAddr = "::ffff:192.0.2.5".parse().unwrap();
        assert_eq!(ban_key(mapped), "192.0.2.5");
    }

    #[test]
    fn one_ipv6_network_cannot_hop_around_the_limits() {
        let host = |i: u16| IpAddr::V6(Ipv6Addr::new(0x2001, 0xdb8, 1, i, 0, 0, 0, 1));
        let elsewhere: IpAddr = "2001:db8:2::1".parse().unwrap();
        let mut f = FailureLimiter::new();
        assert_eq!((0..100).filter(|&i| f.begin_attempt(host(i))).count(), WIDE_FAILURE_BURST as usize);
        assert!(f.allowed(elsewhere));

        let mut c = ConnectionCounter::default();
        let accepted = (0..100).filter(|&i| c.try_acquire(host(i), 1000, 4)).count();
        assert_eq!(accepted, MAX_HANDSHAKES_PER_NETWORK);
        assert!(c.try_acquire(elsewhere, 1000, 4));
        c.release(host(0), true);
        assert!(c.try_acquire(host(200), 1000, 4), "slot freed");
    }

    #[test]
    fn attempts_are_charged_up_front() {
        let mut f = FailureLimiter::new();
        let ip: IpAddr = "203.0.113.9".parse().unwrap();
        for _ in 0..5 {
            assert!(f.begin_attempt(ip));
        }
        assert!(!f.begin_attempt(ip), "parallel attempts can't exceed the burst");
        f.refund(ip);
        assert!(f.begin_attempt(ip), "a successful attempt gives its token back");
    }

    #[test]
    fn connection_counter_limits_per_ip_and_handshakes() {
        let mut c = ConnectionCounter::default();
        let a: IpAddr = "198.51.100.1".parse().unwrap();
        let b: IpAddr = "198.51.100.2".parse().unwrap();
        assert!(c.try_acquire(a, 3, 2));
        assert!(c.try_acquire(a, 3, 2));
        assert!(!c.try_acquire(a, 3, 2), "per-IP cap");
        assert!(c.try_acquire(b, 3, 2));
        assert!(!c.try_acquire(b, 3, 2), "handshake cap");
        // Finished handshakes free handshake capacity but still count per IP.
        c.end_handshake(a);
        c.end_handshake(a);
        assert!(c.try_acquire(b, 3, 2));
        assert!(!c.try_acquire(a, 3, 2), "a's established connections still count");
        c.release(a, false);
        assert!(c.try_acquire(a, 3, 2));
    }
}
