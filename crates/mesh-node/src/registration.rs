//! Telling a coordinator where this node is, in a record signed with the
//! node's own key.
//!
//! The coordinator accepts the record only once it has asked the URL in it
//! for the node's identity and got this node's id back, so the URL has to be
//! the one the node is reached at from outside. A node with an operator also
//! names the operator's account, so what it earns for hosting goes there.

use std::sync::Arc;
use std::time::Duration;

use mesh_core::NodeId;
use mesh_core::earnings::{OPERATOR_ROUTE, OperatorClaim};
use mesh_core::node_list::NodeRecord;
use mesh_core::protocol::REGISTER_ROUTE;
use mesh_core::signed::{Signed, SignedBody, SigningKey};
use reqwest::StatusCode;

use crate::clock::unix_now;
use crate::offered_capacity::OfferedCapacity;
use crate::operator_email::OperatorEmail;

/// What a node tells its coordinator about itself.
#[derive(Clone, Debug)]
pub struct Registration {
    /// The coordinator's base URL.
    pub coordinator: String,
    /// Where clients reach this node.
    pub url: String,
    pub operator: String,
    pub network: String,
    pub region: String,
    pub capacity_bytes: u64,
    /// The email of the account the node's earnings go to, if any.
    pub operator_email: Option<String>,
}

/// A registration the coordinator did not take.
#[derive(Debug, thiserror::Error)]
pub enum RegistrationError {
    #[error("the coordinator could not be reached: {0}")]
    Unreachable(#[from] reqwest::Error),
    #[error("the coordinator answered {status}: {message}")]
    Refused { status: StatusCode, message: String },
}

/// Registers the node with `key` as `registration` says, once, and names
/// its operator if it has one.
pub async fn register(
    http: &reqwest::Client,
    key: &SigningKey,
    registration: &Registration,
) -> Result<(), RegistrationError> {
    let node_id = NodeId::of(&key.verifying_key().to_bytes());
    let record = NodeRecord {
        node_id,
        url: registration.url.clone(),
        operator: registration.operator.clone(),
        network: registration.network.clone(),
        region: registration.region.clone(),
        capacity_bytes: registration.capacity_bytes,
        signed_at: unix_now(),
    };
    post_signed(http, key, &registration.coordinator, REGISTER_ROUTE, record).await?;
    let Some(email) = &registration.operator_email else {
        return Ok(());
    };
    claim_operator(http, key, &registration.coordinator, email).await
}

/// Tells `coordinator` that the node with `key` earns for the account of
/// `email`, replacing the account it named before.
pub(crate) async fn claim_operator(
    http: &reqwest::Client,
    key: &SigningKey,
    coordinator: &str,
    email: &str,
) -> Result<(), RegistrationError> {
    let claim = OperatorClaim {
        node_id: NodeId::of(&key.verifying_key().to_bytes()),
        email: email.to_string(),
        signed_at: unix_now(),
    };
    post_signed(http, key, coordinator, OPERATOR_ROUTE, claim).await
}

/// Posts `body` signed with `key` to `route` at `coordinator`.
async fn post_signed<T: SignedBody>(
    http: &reqwest::Client,
    key: &SigningKey,
    coordinator: &str,
    route: &str,
    body: T,
) -> Result<(), RegistrationError> {
    let url = format!("{}{route}", coordinator.trim_end_matches('/'));
    // Records and claims are plain strings and integers, which always
    // serialize.
    let json = serde_json::to_vec(&Signed::sign(key, body)).expect("a signed body serializes");
    let response = http
        .post(url)
        .header("content-type", "application/json")
        .body(json)
        .send()
        .await?;
    if response.status().is_success() {
        return Ok(());
    }
    let status = response.status();
    // The reason is for the operator reading the log; a body that can't be
    // read only loses that.
    let message = response.text().await.unwrap_or_default();
    Err(RegistrationError::Refused { status, message })
}

/// Registers the node every `interval`, forever, so a coordinator that lost
/// its registry or a node that moved is caught up within one interval. The
/// node also registers as soon as `capacity` changes, and always with the
/// space `capacity` holds rather than the one in `registration`, so the
/// coordinator lists what the operator offers now. The account it names is
/// the one in `operator_email` when the operator signed in on the dashboard,
/// and the one in `registration` otherwise.
pub async fn register_forever(
    key: SigningKey,
    registration: Registration,
    interval: Duration,
    capacity: Arc<OfferedCapacity>,
    operator_email: Arc<OperatorEmail>,
) {
    let http = reqwest::Client::new();
    let mut timer = tokio::time::interval(interval);
    let mut capacity_changes = capacity.subscribe();
    loop {
        tokio::select! {
            _ = timer.tick() => {}
            // Fails only when the sender is dropped, and `capacity` keeps it
            // alive here.
            _ = capacity_changes.changed() => {}
        }
        let mut registration = registration.clone();
        if let Some(capacity_bytes) = capacity.bytes() {
            registration.capacity_bytes = capacity_bytes;
        }
        if let Some(email) = operator_email.get() {
            registration.operator_email = Some(email);
        }
        match register(&http, &key, &registration).await {
            Ok(()) => println!("registered with {}", registration.coordinator),
            Err(error) => eprintln!("registration: {error}"),
        }
    }
}
