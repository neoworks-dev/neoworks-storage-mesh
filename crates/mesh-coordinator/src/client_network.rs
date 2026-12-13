//! Which clients count as one: the key under which the coordinator's limits
//! ([`sign_in_limits`], [`gateway_limits`]) count what an address does.
//!
//! [`sign_in_limits`]: crate::sign_in_limits
//! [`gateway_limits`]: crate::gateway_limits

use std::net::{IpAddr, Ipv6Addr};

/// The IPv4 address, or the /64 network of the IPv6 address, that `address`
/// is counted as.
///
/// One IPv6 subscriber usually holds a whole /64, so counting single
/// addresses would give them 2^64 fresh starts.
pub fn network_of(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V4(address) => IpAddr::V4(address),
        IpAddr::V6(address) => {
            let network = address.to_bits() & !u128::from(u64::MAX);
            IpAddr::V6(Ipv6Addr::from_bits(network))
        }
    }
}
