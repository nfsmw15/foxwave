//! Abuse limits: configurable caps and token-bucket rate limiting.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Instant;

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
}

const FAILURE_BURST: f64 = 5.0;
/// One more attempt every 20 seconds after the burst is used up.
const FAILURE_REFILL_PER_SEC: f64 = 1.0 / 20.0;
const MAX_TRACKED_IPS: usize = 4096;

impl FailureLimiter {
    pub fn new() -> Self {
        Self {
            buckets: HashMap::new(),
        }
    }

    pub fn allowed(&mut self, ip: IpAddr) -> bool {
        self.buckets.get_mut(&ip).is_none_or(Bucket::has_token)
    }

    pub fn record_failure(&mut self, ip: IpAddr) {
        if self.buckets.len() >= MAX_TRACKED_IPS {
            // Forget addresses that have fully recovered.
            self.buckets.retain(|_, b| !b.is_full());
        }
        self.buckets
            .entry(ip)
            .or_insert_with(|| Bucket::new(FAILURE_REFILL_PER_SEC, FAILURE_BURST))
            .charge();
    }
}

/// Counts open connections in total and per IP.
#[derive(Default)]
pub struct ConnectionCounter {
    total: usize,
    per_ip: HashMap<IpAddr, usize>,
}

impl ConnectionCounter {
    pub fn try_acquire(&mut self, ip: IpAddr, max_total: usize, max_per_ip: usize) -> bool {
        let n = self.per_ip.get(&ip).copied().unwrap_or(0);
        if self.total >= max_total || n >= max_per_ip {
            return false;
        }
        self.total += 1;
        self.per_ip.insert(ip, n + 1);
        true
    }

    pub fn release(&mut self, ip: IpAddr) {
        self.total = self.total.saturating_sub(1);
        if let Some(n) = self.per_ip.get_mut(&ip) {
            *n -= 1;
            if *n == 0 {
                self.per_ip.remove(&ip);
            }
        }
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
    fn connection_counter_limits_per_ip_and_total() {
        let mut c = ConnectionCounter::default();
        let a: IpAddr = "198.51.100.1".parse().unwrap();
        let b: IpAddr = "198.51.100.2".parse().unwrap();
        assert!(c.try_acquire(a, 3, 2));
        assert!(c.try_acquire(a, 3, 2));
        assert!(!c.try_acquire(a, 3, 2), "per-IP cap");
        assert!(c.try_acquire(b, 3, 2));
        assert!(!c.try_acquire(b, 3, 2), "total cap");
        c.release(a);
        assert!(c.try_acquire(b, 3, 2));
    }
}
