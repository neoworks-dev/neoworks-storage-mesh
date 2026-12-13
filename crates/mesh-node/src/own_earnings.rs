//! What this node has earned, asked of its coordinator for the dashboard.
//!
//! The coordinator keeps the earnings, since it is the one that holds the
//! value of spent tokens and credits it to the operator. The node asks with a
//! request signed by its own key ([`mesh_core::earnings::EarningsRequest`]),
//! which is how the coordinator knows whose earnings to answer with. The
//! dashboard polls, so an answer, or a failure, is kept for a short while.

use std::time::{Duration, Instant};

use mesh_core::NodeId;
use mesh_core::earnings::{EARNINGS_ROUTE, EarningsRequest, NodeEarnings};
use mesh_core::signed::{Signed, SigningKey};
use reqwest::StatusCode;
use tokio::sync::Mutex;

use crate::clock::unix_now;

/// How long an answer is kept before the coordinator is asked again. The
/// coordinator settles earnings every few minutes, so a newer answer would
/// rarely differ.
const ANSWER_KEPT_FOR: Duration = Duration::from_secs(30);

/// How long a failure is kept, so a page polling a coordinator that is down
/// does not make the node try it on every poll.
const FAILURE_KEPT_FOR: Duration = Duration::from_secs(10);

/// Why the coordinator's earnings could not be had.
#[derive(Clone, Debug, thiserror::Error)]
pub(crate) enum EarningsError {
    #[error("the coordinator could not be reached")]
    Unreachable,
    #[error("the coordinator refused with {status}")]
    Refused { status: StatusCode },
    #[error("the coordinator's answer could not be read")]
    Unreadable,
}

/// The node's earnings and when they were asked for.
pub(crate) struct OwnEarnings {
    coordinator: String,
    key: SigningKey,
    node_id: NodeId,
    http: reqwest::Client,
    last: Mutex<Option<(Instant, Result<NodeEarnings, EarningsError>)>>,
}

impl OwnEarnings {
    /// The earnings of the node with `key` at `coordinator`, asked for when
    /// first needed.
    pub(crate) fn new(coordinator: String, key: SigningKey, http: reqwest::Client) -> Self {
        let node_id = NodeId::of(&key.verifying_key().to_bytes());
        OwnEarnings {
            coordinator,
            key,
            node_id,
            http,
            last: Mutex::new(None),
        }
    }

    /// What the node has earned, as of the last time the coordinator was
    /// asked.
    pub(crate) async fn get(&self) -> Result<NodeEarnings, EarningsError> {
        // Held while asking, so polls arriving meanwhile wait for this
        // answer instead of each asking again.
        let mut last = self.last.lock().await;
        if let Some((asked_at, answer)) = &*last {
            let kept_for = match answer {
                Ok(_) => ANSWER_KEPT_FOR,
                Err(_) => FAILURE_KEPT_FOR,
            };
            if asked_at.elapsed() < kept_for {
                return answer.clone();
            }
        }
        let answer = self.ask().await;
        *last = Some((Instant::now(), answer.clone()));
        answer
    }

    async fn ask(&self) -> Result<NodeEarnings, EarningsError> {
        let request = Signed::sign(
            &self.key,
            EarningsRequest {
                node_id: self.node_id,
                signed_at: unix_now(),
            },
        );
        let url = format!("{}{EARNINGS_ROUTE}", self.coordinator.trim_end_matches('/'));
        // A signed request is plain strings and integers, which always
        // serialize.
        let json = serde_json::to_vec(&request).expect("a signed request serializes");
        let response = self
            .http
            .post(url)
            .header("content-type", "application/json")
            .body(json)
            .send()
            .await
            .map_err(|error| {
                eprintln!("dashboard earnings: {error}");
                EarningsError::Unreachable
            })?;
        let status = response.status();
        if !status.is_success() {
            return Err(EarningsError::Refused { status });
        }
        let body = response.bytes().await.map_err(|error| {
            eprintln!("dashboard earnings: {error}");
            EarningsError::Unreachable
        })?;
        serde_json::from_slice(&body).map_err(|_| EarningsError::Unreadable)
    }
}
