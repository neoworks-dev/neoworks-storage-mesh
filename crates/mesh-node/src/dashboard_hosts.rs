//! Which names the dashboard answers to, against DNS rebinding.
//!
//! A web page on some other site can make the visitor's browser talk to an
//! address on the visitor's own network. With rebinding, the page's site
//! first resolves to the attacker's server, so the browser accepts the page,
//! and then resolves to the dashboard's address, so the page's requests reach
//! the dashboard as if they were from its own origin. The browser still puts
//! the attacker's name in the `Host` header, and that is what the dashboard
//! checks: it answers only to `localhost`, to an IP address, which no
//! rebinding can stand behind since there is no name to resolve, and to the
//! names the operator allowed with `--dashboard-allow-host`.

use std::net::IpAddr;
use std::str::FromStr;

use axum::http::uri::Authority;

/// The `Host` names the dashboard answers to, besides `localhost` and IP
/// addresses.
#[derive(Clone, Debug, Default)]
pub(crate) struct AllowedHosts {
    /// Allowed names, in lowercase and without a port.
    names: Vec<String>,
}

impl AllowedHosts {
    /// `localhost`, IP addresses and `allowed_names`, such as `nas.local`.
    pub(crate) fn new(allowed_names: &[String]) -> Self {
        AllowedHosts {
            names: allowed_names
                .iter()
                .map(|name| name.trim().trim_end_matches('.').to_ascii_lowercase())
                .collect(),
        }
    }

    /// Whether a request whose `Host` header is `host` may be answered. The
    /// port does not matter: rebinding can use any port the attacker's page
    /// was served on, and the name is what the attacker cannot choose.
    pub(crate) fn allows(&self, host: &str) -> bool {
        let Ok(authority) = Authority::from_str(host) else {
            return false;
        };
        // A browser never sends a user name in `Host`.
        if host.contains('@') {
            return false;
        }
        // An IPv6 address comes in brackets.
        let name = authority
            .host()
            .trim_start_matches('[')
            .trim_end_matches(']');
        if name.parse::<IpAddr>().is_ok() {
            return true;
        }
        // A trailing dot makes a name absolute and means the same host.
        let name = name.trim_end_matches('.').to_ascii_lowercase();
        name == "localhost" || self.names.contains(&name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn localhost_and_addresses_are_allowed_with_any_port() {
        let hosts = AllowedHosts::new(&[]);

        for host in [
            "localhost",
            "LocalHost:7002",
            "localhost.:7002",
            "127.0.0.1:7002",
            "192.168.1.20:7002",
            "[::1]:7002",
            "[fe80::1]",
        ] {
            assert!(hosts.allows(host), "{host}");
        }
    }

    #[test]
    fn other_names_are_refused_unless_allowed() {
        let strict = AllowedHosts::new(&[]);
        let lenient = AllowedHosts::new(&["NAS.local".to_string()]);

        for host in ["evil.example", "evil.example:7002", "nas.local", ""] {
            assert!(!strict.allows(host), "{host}");
        }
        assert!(lenient.allows("nas.local:7002"));
        assert!(lenient.allows("nas.LOCAL"));
        assert!(!lenient.allows("evil.example"));
        // Only the name that was allowed, not names under it or around it.
        assert!(!lenient.allows("www.nas.local"));
        assert!(!lenient.allows("nas.local.evil.example"));
        assert!(!lenient.allows("localhost.evil.example"));
    }

    #[test]
    fn a_host_that_is_not_a_host_is_refused() {
        let hosts = AllowedHosts::new(&[]);

        assert!(!hosts.allows("localhost/path"));
        assert!(!hosts.allows("user@localhost"));
        assert!(!hosts.allows("local host"));
    }
}
