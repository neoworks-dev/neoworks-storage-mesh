//! Limits on mailbox key lookups, so a lookup cannot be used to make the
//! coordinator ask nodes for free.
//!
//! A lookup reads the places of every coordinator from ten nodes each, so
//! one request to the coordinator becomes dozens to nodes. The coordinator
//! therefore answers at most [`LOOKUPS_PER_ADDRESS`] lookups per address in
//! a minute, and [`LOOKUPS_IN_TOTAL`] from all addresses together, which
//! caps what a crowd of addresses can ask of the nodes. Every lookup counts,
//! whether the email has a key or not, so the limit tells nothing about
//! which emails do.
//!
//! The counts live in memory, so a restart of the coordinator forgets them.

use std::collections::HashMap;
use std::net::IpAddr;

use crate::sign_in_limits::counted_address;

/// How long a count runs before it starts again.
const WINDOW_SECONDS: u64 = 60;

/// Lookups one address may make in a window. A person looking up the people
/// they share with needs a handful.
const LOOKUPS_PER_ADDRESS: u32 = 20;

/// Lookups all addresses together may make in a window. About ten a second,
/// each of which asks the nodes for a few dozen records.
const LOOKUPS_IN_TOTAL: u32 = 600;

/// Lookups counted in the current window.
pub struct LookupLimits {
    window_started_at: u64,
    in_total: u32,
    per_address: HashMap<IpAddr, u32>,
}

impl LookupLimits {
    /// Nothing counted yet.
    pub fn new() -> Self {
        LookupLimits {
            window_started_at: 0,
            in_total: 0,
            per_address: HashMap::new(),
        }
    }

    /// Counts a lookup from `address` at `now`, or says how many seconds it
    /// has to wait because it or everyone together made too many.
    pub fn count(&mut self, address: IpAddr, now: u64) -> Result<(), u64> {
        if now >= self.window_started_at + WINDOW_SECONDS {
            // Starting over drops every address, so addresses seen once do
            // not pile up in memory.
            self.window_started_at = now;
            self.in_total = 0;
            self.per_address.clear();
        }
        let wait = self.window_started_at + WINDOW_SECONDS - now;
        if self.in_total >= LOOKUPS_IN_TOTAL {
            return Err(wait);
        }
        let by_address = self
            .per_address
            .entry(counted_address(address))
            .or_insert(0);
        if *by_address >= LOOKUPS_PER_ADDRESS {
            return Err(wait);
        }
        *by_address += 1;
        self.in_total += 1;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use std::net::Ipv4Addr;

    use super::*;

    const HOME: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 0, 2, 1));
    const ELSEWHERE: IpAddr = IpAddr::V4(Ipv4Addr::new(198, 51, 100, 7));

    #[test]
    fn an_address_gets_its_share_and_then_waits_out_the_window() {
        let mut limits = LookupLimits::new();

        for _ in 0..LOOKUPS_PER_ADDRESS {
            assert_eq!(limits.count(HOME, 1_000), Ok(()));
        }

        assert_eq!(limits.count(HOME, 1_010), Err(WINDOW_SECONDS - 10));
        assert_eq!(limits.count(ELSEWHERE, 1_010), Ok(()));
        assert_eq!(limits.count(HOME, 1_000 + WINDOW_SECONDS), Ok(()));
    }

    #[test]
    fn everyone_together_gets_a_total_too() {
        let mut limits = LookupLimits::new();
        for index in 0..LOOKUPS_IN_TOTAL {
            let address = IpAddr::V4(Ipv4Addr::from_bits(0x0a00_0000 + index));
            assert_eq!(limits.count(address, 1_000), Ok(()));
        }

        assert_eq!(limits.count(ELSEWHERE, 1_000), Err(WINDOW_SECONDS));
    }

    #[test]
    fn an_ipv6_subscribers_addresses_share_one_count() {
        let mut limits = LookupLimits::new();
        let first: IpAddr = "2001:db8:1:2::1".parse().unwrap();
        let second: IpAddr = "2001:db8:1:2:ffff::9".parse().unwrap();
        for _ in 0..LOOKUPS_PER_ADDRESS {
            assert_eq!(limits.count(first, 1_000), Ok(()));
        }

        assert_eq!(limits.count(second, 1_000), Err(WINDOW_SECONDS));
    }
}
