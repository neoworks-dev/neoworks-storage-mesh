//! Measuring this node's upload and download speed against its coordinator,
//! for the operator who is setting the node up.
//!
//! The upload is timed by the coordinator, the same way it times every node
//! once an hour: it downloads the node's speed test. The node asks for that
//! with a request signed by its key ([`mesh_core::speed_test`]), since only
//! the coordinator can see how fast the node sends. The download the node
//! times itself, from a speed test body the coordinator sends.

use std::time::{Duration, Instant};

use mesh_core::NodeId;
use mesh_core::protocol::SPEED_TEST_BYTES;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::speed_test::{
    DOWNLOAD_TEST_ROUTE, SpeedTestRequest, SpeedTestResult, UPLOAD_TEST_ROUTE,
};
use reqwest::StatusCode;
use tokio::sync::Mutex;
use tokio::time::timeout_at;

use crate::clock::unix_now;
use crate::onboarding_state::MeasuredSpeed;

/// How long the download may take, as for the coordinator's own test: a
/// download too slow to finish is measured by what arrived until then.
const DOWNLOAD_DEADLINE: Duration = Duration::from_secs(60);

/// How long the coordinator may take to time the node's upload. Its own
/// deadline for the speed test is 60 seconds, and it times one node at a time,
/// so a test that waits behind others needs more.
const UPLOAD_TEST_TIMEOUT: Duration = Duration::from_secs(180);

/// Why the node's speed could not be measured.
#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum SpeedTestError {
    #[error("the coordinator could not be reached")]
    Unreachable,
    #[error("the node is not registered with its coordinator yet")]
    NotRegistered,
    /// The node asked a moment ago, and each test makes the coordinator move
    /// megabytes.
    #[error("the node asked for a speed test a moment ago")]
    TooSoon { retry_after_seconds: u64 },
    #[error("the coordinator refused with {status}")]
    Refused { status: StatusCode },
    #[error("the coordinator's answer could not be read")]
    Unreadable,
}

/// The node's speed tests at its coordinator.
pub(crate) struct OwnSpeedTest {
    coordinator: String,
    key: SigningKey,
    node_id: NodeId,
    /// Without a timeout of its own: the tests keep their deadlines.
    http: reqwest::Client,
    /// Held during a test, so a second click while one runs waits for it
    /// instead of making the coordinator turn the node away.
    running: Mutex<()>,
}

impl OwnSpeedTest {
    /// The speed tests of the node with `key` at `coordinator`.
    pub(crate) fn new(coordinator: String, key: SigningKey) -> Self {
        let node_id = NodeId::of(&key.verifying_key().to_bytes());
        OwnSpeedTest {
            coordinator,
            key,
            node_id,
            http: reqwest::Client::new(),
            running: Mutex::new(()),
        }
    }

    /// Times the node's upload, then its download.
    ///
    /// A download that could not be timed is left out of the result, since
    /// the upload is what decides whether the node can go on. An upload the
    /// coordinator could not time is in the result as `None`; the coordinator
    /// answered, and what it found is that the node sends no speed test.
    pub(crate) async fn measure(&self) -> Result<MeasuredSpeed, SpeedTestError> {
        let _running = self.running.lock().await;
        let upload_bits_per_second = self.time_upload().await?;
        let download_bits_per_second = match self.time_download().await {
            Ok(bits_per_second) => bits_per_second,
            Err(error) => {
                eprintln!("dashboard speed test: download: {error}");
                None
            }
        };
        Ok(MeasuredSpeed {
            upload_bits_per_second,
            download_bits_per_second,
            measured_at: unix_now(),
        })
    }

    /// A request for a speed test, signed now.
    fn signed_request(&self, route: &str) -> reqwest::RequestBuilder {
        let request = Signed::sign(
            &self.key,
            SpeedTestRequest {
                node_id: self.node_id,
                signed_at: unix_now(),
            },
        );
        let url = format!("{}{route}", self.coordinator.trim_end_matches('/'));
        // A signed request is plain strings and integers, which always
        // serialize.
        let json = serde_json::to_vec(&request).expect("a signed request serializes");
        self.http
            .post(url)
            .header("content-type", "application/json")
            .body(json)
    }

    async fn time_upload(&self) -> Result<Option<u64>, SpeedTestError> {
        let response = self
            .signed_request(UPLOAD_TEST_ROUTE)
            .timeout(UPLOAD_TEST_TIMEOUT)
            .send()
            .await
            .map_err(|error| {
                eprintln!("dashboard speed test: {error}");
                SpeedTestError::Unreachable
            })?;
        let response = checked(response)?;
        let body = response.bytes().await.map_err(|error| {
            eprintln!("dashboard speed test: {error}");
            SpeedTestError::Unreachable
        })?;
        let result: SpeedTestResult =
            serde_json::from_slice(&body).map_err(|_| SpeedTestError::Unreadable)?;
        Ok(result.upload_bits_per_second)
    }

    /// How fast the coordinator's speed test arrives, in bits per second, or
    /// `None` when less than a whole test arrived in time.
    async fn time_download(&self) -> Result<Option<u64>, SpeedTestError> {
        let started = Instant::now();
        let deadline = tokio::time::Instant::from_std(started + DOWNLOAD_DEADLINE);
        let sent = timeout_at(deadline, self.signed_request(DOWNLOAD_TEST_ROUTE).send())
            .await
            .map_err(|_| SpeedTestError::Unreachable)?
            .map_err(|error| {
                eprintln!("dashboard speed test: {error}");
                SpeedTestError::Unreachable
            })?;
        let mut response = checked(sent)?;
        let mut received = 0;
        // Bytes past the speed test's size are not read, as the coordinator
        // does not read them from a node.
        while received < SPEED_TEST_BYTES {
            match timeout_at(deadline, response.chunk()).await {
                Ok(Ok(Some(bytes))) => received += bytes.len(),
                // Out of time, or the coordinator stopped sending: a short
                // test is not a measurement, since it would read fast.
                _ => return Ok(None),
            }
        }
        let seconds = started.elapsed().as_secs_f64();
        if seconds == 0.0 {
            return Ok(None);
        }
        Ok(Some((SPEED_TEST_BYTES as f64 * 8.0 / seconds) as u64))
    }
}

/// `response` when the coordinator took the request, otherwise why not.
fn checked(response: reqwest::Response) -> Result<reqwest::Response, SpeedTestError> {
    let status = response.status();
    if status.is_success() {
        return Ok(response);
    }
    match status {
        StatusCode::CONFLICT => Err(SpeedTestError::NotRegistered),
        StatusCode::TOO_MANY_REQUESTS => {
            let retry_after_seconds = response
                .headers()
                .get(reqwest::header::RETRY_AFTER)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.parse().ok())
                .unwrap_or(60);
            Err(SpeedTestError::TooSoon {
                retry_after_seconds,
            })
        }
        status => Err(SpeedTestError::Refused { status }),
    }
}
