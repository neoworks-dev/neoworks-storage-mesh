//! Speed tests a node asks its coordinator for while its operator sets it up.
//!
//! Coordinators already time every node's `GET /speed-test` once an hour
//! ([`SPEED_TEST_ROUTE`]), which is how a node's bandwidth is measured. A node
//! that has not been measured yet can ask for one right away, and for a test of
//! its download:
//!
//! - `POST /nodes/speed-test` with a signed [`SpeedTestRequest`] in JSON makes
//!   the coordinator time the speed test of the node at the address the node
//!   registered, and answers with a [`SpeedTestResult`]. The result is not
//!   counted toward the node's bandwidth, which only the hourly tests set.
//! - `POST /nodes/speed-test/download` with a signed [`SpeedTestRequest`]
//!   answers with [`speed_test_body`], which the node times itself.
//!
//! Both answer `429 Too Many Requests` when the node asked a short while ago,
//! since each makes the coordinator or the node move [`SPEED_TEST_BYTES`]
//! bytes.

use serde::{Deserialize, Serialize};

use crate::NodeId;
use crate::protocol::SPEED_TEST_BYTES;
#[cfg(doc)]
use crate::protocol::SPEED_TEST_ROUTE;
use crate::signed::SignedBody;

/// The route a node asks its coordinator to time its upload at.
pub const UPLOAD_TEST_ROUTE: &str = "/nodes/speed-test";

/// The route a node times its download from its coordinator at.
pub const DOWNLOAD_TEST_ROUTE: &str = "/nodes/speed-test/download";

/// A node asking for a speed test.
///
/// Only the node's key can sign it, so strangers cannot make a coordinator
/// download from a node, or use up the node's hourly speed tests. The
/// coordinator accepts it only when `signed_at` is close to its own clock,
/// which keeps a recorded request from working for long.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedTestRequest {
    pub node_id: NodeId,
    /// When the node signed the request, in Unix seconds.
    pub signed_at: u64,
}

impl SignedBody for SpeedTestRequest {
    const CONTEXT: &'static str = "neoworks-mesh speed test request v1";
}

/// What a coordinator measured when a node asked for a speed test.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpeedTestResult {
    /// How fast the node sent its speed test, in bits per second, or `None`
    /// when it did not send one the coordinator could time: it is not
    /// reachable at the address it registered, or it sent less than a speed
    /// test.
    pub upload_bits_per_second: Option<u64>,
}

/// The body of a speed test: [`SPEED_TEST_BYTES`] bytes from a hash function
/// rather than zeros, so a proxy on the way that compresses would not make a
/// slow link look fast.
pub fn speed_test_body() -> Vec<u8> {
    let mut body = vec![0; SPEED_TEST_BYTES];
    blake3::Hasher::new_derive_key("neoworks-mesh speed test v1")
        .finalize_xof()
        .fill(&mut body);
    body
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_body_is_as_long_as_a_speed_test_and_does_not_repeat_itself() {
        let body = speed_test_body();

        assert_eq!(body.len(), SPEED_TEST_BYTES);
        assert_ne!(body[..1_000], body[1_000..2_000]);
        assert_eq!(body, speed_test_body());
    }
}
