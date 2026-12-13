//! Speed tests that a node asks for while its operator sets it up
//! ([`mesh_core::speed_test`]).
//!
//! The hourly measurement ([`crate::speed_test`]) is what puts a node in a
//! class, but a new node has none yet, and its operator wants to know before
//! offering space whether the connection is fast enough. A node asks for one
//! upload test, timed exactly like the hourly one, and for one download test.
//!
//! Each request makes the coordinator move 8 MB, so only a registered node
//! may ask, which means one that answered the coordinator's check of its
//! address, and each node only once in a while. Without that, anyone could
//! make the coordinator download from, or upload to, whoever they like.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::http::{StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use mesh_core::NodeId;
use mesh_core::node_list::NodeRecord;
use mesh_core::signed::Signed;
use mesh_core::speed_test::{
    DOWNLOAD_TEST_ROUTE, SpeedTestRequest, SpeedTestResult, UPLOAD_TEST_ROUTE, speed_test_body,
};
use tokio::sync::Mutex;

use crate::clock::unix_now;
use crate::routes::Coordinator;
use crate::speed_test::measure;

/// When each node last asked for a test of one kind, so it can ask again
/// only after a gap.
pub struct AskLimit {
    gap: Duration,
    last_asked: Mutex<HashMap<NodeId, Instant>>,
}

impl AskLimit {
    /// A limit that lets each node ask once per `gap`.
    pub fn new(gap: Duration) -> Self {
        AskLimit {
            gap,
            last_asked: Mutex::new(HashMap::new()),
        }
    }

    /// Notes that `node_id` asks at `now`. Answers with the seconds the node
    /// has to wait instead when it asked less than a gap before.
    async fn ask(&self, node_id: NodeId, now: Instant) -> Result<(), u64> {
        let mut last_asked = self.last_asked.lock().await;
        // Nodes that asked longer ago than the gap are no longer limited, so
        // forgetting them keeps the map from growing with every node there
        // ever was.
        last_asked.retain(|_, asked_at| now.duration_since(*asked_at) < self.gap);
        if let Some(asked_at) = last_asked.get(&node_id) {
            let wait = self.gap.saturating_sub(now.duration_since(*asked_at));
            // Rounded up, so a node that waits that long is not turned away
            // again.
            return Err(wait.as_secs() + 1);
        }
        last_asked.insert(node_id, now);
        Ok(())
    }
}

/// The routes of the speed tests a node asks for.
pub fn routes() -> Router<Coordinator> {
    Router::new()
        .route(UPLOAD_TEST_ROUTE, post(time_upload))
        .route(DOWNLOAD_TEST_ROUTE, post(serve_download))
}

/// `POST /nodes/speed-test`: times the speed test of the node that signed the
/// request.
async fn time_upload(
    State(coordinator): State<Coordinator>,
    Json(request): Json<Signed<SpeedTestRequest>>,
) -> Response {
    let record = match accepted_record(&coordinator, &coordinator.upload_test_asks, &request).await
    {
        Ok(record) => record,
        Err(refusal) => return refusal.into_response(),
    };
    // The lane is shared with the hourly measurement, which times nodes one
    // at a time: two tests at once would share the coordinator's connection
    // and each read slower than the node is.
    let _lane = coordinator.speed_test_lane.lock().await;
    let upload_bits_per_second = measure(&coordinator.speed_test_http, &record.body.url).await;
    Json(SpeedTestResult {
        upload_bits_per_second,
    })
    .into_response()
}

/// `POST /nodes/speed-test/download`: sends the speed test body to the node
/// that signed the request, which times it.
async fn serve_download(
    State(coordinator): State<Coordinator>,
    Json(request): Json<Signed<SpeedTestRequest>>,
) -> Response {
    if let Err(refusal) =
        accepted_record(&coordinator, &coordinator.download_test_asks, &request).await
    {
        return refusal.into_response();
    }
    (
        [(header::CONTENT_TYPE, "application/octet-stream")],
        speed_test_body(),
    )
        .into_response()
}

/// Why a request for a speed test is turned away.
struct Refusal {
    status: StatusCode,
    reason: String,
    /// Seconds to wait, for `429 Too Many Requests`.
    retry_after_seconds: Option<u64>,
}

impl Refusal {
    fn new(status: StatusCode, reason: impl Into<String>) -> Self {
        Refusal {
            status,
            reason: reason.into(),
            retry_after_seconds: None,
        }
    }
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        let Some(retry_after_seconds) = self.retry_after_seconds else {
            return (self.status, self.reason).into_response();
        };
        (
            self.status,
            [(header::RETRY_AFTER, retry_after_seconds.to_string())],
            self.reason,
        )
            .into_response()
    }
}

/// The record of the registered node that signed `request`, or why the
/// request is turned away.
async fn accepted_record(
    coordinator: &Coordinator,
    limit: &Arc<AskLimit>,
    request: &Signed<SpeedTestRequest>,
) -> Result<Signed<NodeRecord>, Refusal> {
    // Only the node itself may use up its own speed tests.
    if request.verify().is_err() || NodeId::of(&request.signer) != request.body.node_id {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            "the request is not signed by the node it names",
        ));
    }
    // A request someone recorded stops working after a few minutes.
    let age = unix_now().abs_diff(request.body.signed_at);
    if age > coordinator.max_record_age_seconds {
        return Err(Refusal::new(
            StatusCode::BAD_REQUEST,
            format!("the request was signed {age} seconds from now"),
        ));
    }
    let node_id = request.body.node_id;
    let record = match coordinator.registry.record_of(&node_id).await {
        Ok(Some(record)) => record,
        Ok(None) => {
            return Err(Refusal::new(
                StatusCode::CONFLICT,
                "the node is not registered with this coordinator",
            ));
        }
        Err(error) => {
            eprintln!("registry: {error}");
            return Err(Refusal::new(StatusCode::INTERNAL_SERVER_ERROR, ""));
        }
    };
    // Counted after the checks above, so a request that is refused anyway
    // does not use up the node's turn.
    if let Err(wait_seconds) = limit.ask(node_id, Instant::now()).await {
        return Err(Refusal {
            status: StatusCode::TOO_MANY_REQUESTS,
            reason: format!(
                "this node asked for a speed test a moment ago; wait {wait_seconds} seconds"
            ),
            retry_after_seconds: Some(wait_seconds),
        });
    }
    Ok(record)
}

#[cfg(test)]
mod tests {
    use mesh_core::signed::SigningKey;

    use super::*;

    fn node_id(seed: u8) -> NodeId {
        let key = SigningKey::from_bytes(&[seed; 32]);
        NodeId::of(&key.verifying_key().to_bytes())
    }

    #[tokio::test]
    async fn a_node_asks_once_per_gap() {
        let limit = AskLimit::new(Duration::from_secs(60));
        let start = Instant::now();

        assert_eq!(limit.ask(node_id(1), start).await, Ok(()));
        assert_eq!(
            limit.ask(node_id(1), start + Duration::from_secs(20)).await,
            Err(41)
        );
        assert_eq!(
            limit.ask(node_id(1), start + Duration::from_secs(60)).await,
            Ok(())
        );
    }

    #[tokio::test]
    async fn nodes_do_not_wait_for_each_other() {
        let limit = AskLimit::new(Duration::from_secs(60));
        let start = Instant::now();

        assert_eq!(limit.ask(node_id(1), start).await, Ok(()));
        assert_eq!(limit.ask(node_id(2), start).await, Ok(()));
    }
}
