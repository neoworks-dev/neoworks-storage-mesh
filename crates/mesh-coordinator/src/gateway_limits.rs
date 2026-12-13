//! Limits on how much of the gateway one client may use, so a single address
//! cannot run up the coordinator's traffic without end.
//!
//! The coordinator counts the requests a client makes and the bytes they
//! carry, in the request and in the answer, over the last
//! [`WINDOW_SECONDS`]. A client that has used up either limit is refused
//! until enough of its use has slid out of the window.
//!
//! Clients are told apart by address ([`network_of`]), since the gateway
//! carries no credentials: everything it forwards is encrypted or signed.
//!
//! The counts live in memory, so a restart of the coordinator forgets them.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;

use crate::client_network::network_of;

/// How far back a client's use counts.
pub const WINDOW_SECONDS: u64 = 60;

/// What the gateway has carried for each client lately.
pub struct GatewayUsage {
    requests_per_window: u32,
    bytes_per_window: u64,
    /// Use per second, oldest first. A client has at most [`WINDOW_SECONDS`]
    /// entries, however many requests it makes.
    clients: HashMap<IpAddr, VecDeque<UsedInSecond>>,
    /// Dropping clients that went quiet walks the whole map, so it happens
    /// at most once per window rather than on every request.
    next_cleanup_at: u64,
}

/// What one client used in one second.
#[derive(Clone, Copy)]
struct UsedInSecond {
    at: u64,
    requests: u32,
    bytes: u64,
}

impl GatewayUsage {
    /// Nothing used yet, with these limits for every client's window.
    pub fn new(requests_per_window: u32, bytes_per_window: u64) -> Self {
        GatewayUsage {
            requests_per_window,
            bytes_per_window,
            clients: HashMap::new(),
            next_cleanup_at: 0,
        }
    }

    /// How many seconds `address` has to wait before its next request at
    /// `now`, or `None` when it may make one now.
    ///
    /// A client is refused once its use in the window has reached a limit.
    /// Bytes are only counted once they have passed, so one request can take
    /// a client past the byte limit, by at most a piece in each direction.
    pub fn wait(&self, address: IpAddr, now: u64) -> Option<u64> {
        let seconds = self.clients.get(&network_of(address))?;
        let mut requests = 0u32;
        let mut bytes = 0u64;
        for second in seconds.iter().filter(|second| second.is_current(now)) {
            requests = requests.saturating_add(second.requests);
            bytes = bytes.saturating_add(second.bytes);
        }
        if self.is_under_limits(requests, bytes) {
            return None;
        }
        // The client is back under both limits once enough of its oldest
        // seconds have left the window.
        for second in seconds.iter().filter(|second| second.is_current(now)) {
            requests = requests.saturating_sub(second.requests);
            bytes = bytes.saturating_sub(second.bytes);
            if self.is_under_limits(requests, bytes) {
                return Some(second.at + WINDOW_SECONDS - now);
            }
        }
        // Only limits of zero get here: nothing is ever allowed.
        Some(WINDOW_SECONDS)
    }

    /// Counts `requests` and `bytes` that `address` used at `now`.
    pub fn record(&mut self, address: IpAddr, requests: u32, bytes: u64, now: u64) {
        self.forget_quiet_clients(now);
        let seconds = self.clients.entry(network_of(address)).or_default();
        while seconds
            .front()
            .is_some_and(|second| !second.is_current(now))
        {
            seconds.pop_front();
        }
        // The clock can step back; the use then counts toward the newest
        // second rather than breaking the order.
        if let Some(newest) = seconds.back_mut().filter(|newest| newest.at >= now) {
            newest.requests = newest.requests.saturating_add(requests);
            newest.bytes = newest.bytes.saturating_add(bytes);
            return;
        }
        seconds.push_back(UsedInSecond {
            at: now,
            requests,
            bytes,
        });
    }

    fn is_under_limits(&self, requests: u32, bytes: u64) -> bool {
        requests < self.requests_per_window && bytes < self.bytes_per_window
    }

    /// Drops clients that used nothing for a whole window, so addresses seen
    /// once do not pile up in memory.
    fn forget_quiet_clients(&mut self, now: u64) {
        if now < self.next_cleanup_at {
            return;
        }
        self.clients
            .retain(|_, seconds| seconds.back().is_some_and(|newest| newest.is_current(now)));
        self.next_cleanup_at = now + WINDOW_SECONDS;
    }
}

impl UsedInSecond {
    fn is_current(&self, now: u64) -> bool {
        self.at + WINDOW_SECONDS > now
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const HOME: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    const ELSEWHERE: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));

    /// Three requests or 1,000 bytes per window.
    fn small_limits() -> GatewayUsage {
        GatewayUsage::new(3, 1_000)
    }

    #[test]
    fn requests_are_refused_once_the_limit_is_used_up() {
        let mut usage = small_limits();

        for second in 0..3 {
            assert_eq!(usage.wait(HOME, second), None);
            usage.record(HOME, 1, 0, second);
        }

        // The oldest request, from second 0, leaves the window at second 60.
        assert_eq!(usage.wait(HOME, 3), Some(57));
        assert_eq!(usage.wait(HOME, 59), Some(1));
        assert_eq!(usage.wait(HOME, 60), None);
    }

    #[test]
    fn bytes_are_refused_once_the_limit_is_used_up() {
        let mut usage = small_limits();

        usage.record(HOME, 1, 600, 0);
        assert_eq!(usage.wait(HOME, 1), None);
        usage.record(HOME, 0, 600, 1);

        assert_eq!(usage.wait(HOME, 2), Some(58));
    }

    #[test]
    fn the_wait_ends_when_enough_use_has_left_the_window() {
        let mut usage = small_limits();
        usage.record(HOME, 1, 900, 0);
        usage.record(HOME, 1, 0, 10);
        usage.record(HOME, 1, 200, 20);

        // Dropping second 0 frees the bytes, though a request is still
        // counted from seconds 10 and 20.
        assert_eq!(usage.wait(HOME, 30), Some(30));
        assert_eq!(usage.wait(HOME, 60), None);
    }

    #[test]
    fn use_slides_out_of_the_window_a_second_at_a_time() {
        let mut usage = small_limits();
        usage.record(HOME, 2, 0, 0);
        usage.record(HOME, 1, 0, 30);

        assert_eq!(usage.wait(HOME, 31), Some(29));
        // At second 60 only the request of second 30 is left.
        assert_eq!(usage.wait(HOME, 60), None);
        usage.record(HOME, 2, 0, 60);
        assert_eq!(usage.wait(HOME, 61), Some(29));
    }

    #[test]
    fn one_client_using_up_its_limits_does_not_refuse_another() {
        let mut usage = small_limits();

        usage.record(HOME, 3, 0, 0);

        assert!(usage.wait(HOME, 1).is_some());
        assert_eq!(usage.wait(ELSEWHERE, 1), None);
    }

    #[test]
    fn addresses_in_one_ipv6_network_use_one_limit() {
        let mut usage = small_limits();
        let first: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let second: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        let other_network: IpAddr = "2001:db8:1:3::1".parse().unwrap();

        usage.record(first, 3, 0, 0);

        assert!(usage.wait(second, 1).is_some());
        assert_eq!(usage.wait(other_network, 1), None);
    }

    #[test]
    fn a_client_that_went_quiet_is_forgotten() {
        let mut usage = small_limits();
        usage.record(HOME, 1, 0, 0);

        usage.record(ELSEWHERE, 1, 0, WINDOW_SECONDS);

        assert!(!usage.clients.contains_key(&HOME));
        assert!(usage.clients.contains_key(&ELSEWHERE));
    }

    #[test]
    fn a_client_keeps_at_most_one_entry_per_second_of_the_window() {
        let mut usage = small_limits();

        for second in 0..(3 * WINDOW_SECONDS) {
            usage.record(HOME, 1, 1, second);
            usage.record(HOME, 0, 1, second);
        }

        assert_eq!(usage.clients[&HOME].len() as u64, WINDOW_SECONDS);
    }

    #[test]
    fn a_clock_stepping_back_does_not_lose_use() {
        let mut usage = small_limits();
        usage.record(HOME, 2, 0, 100);

        usage.record(HOME, 1, 0, 90);

        assert_eq!(usage.wait(HOME, 100), Some(60));
    }
}
