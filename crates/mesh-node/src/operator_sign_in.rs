//! Signing the operator in to their NeoWorks account, from the mesh.
//!
//! The account's secret is locked in a pointer in the mesh at a place only
//! the email and password lead to ([`mesh_client::sign_in_bundle`]). Finding
//! it takes a list of nodes to ask, which the node gets from its coordinator
//! like any client does. The node holds no list of coordinators to check
//! that against, so it accepts the one signer its own coordinator's list
//! comes with: it is the coordinator the node already registers with and
//! spends tokens at, and it can only point the sign-in at nodes it lists.
//! It cannot make the bundle open without the password.

use mesh_client::NodeClient;
use mesh_client::NodeList;
use mesh_client::account::Account;
use mesh_client::sign_in_bundle::{BundleError, BundlePlace, open_bundle};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator, NodeSnapshot};
use mesh_core::protocol::NODE_LIST_ROUTE;
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::Signed;

/// Why the operator could not be signed in.
#[derive(Debug, thiserror::Error)]
pub(crate) enum OperatorSignInError {
    #[error("the coordinator's node list could not be had")]
    NodeList,
    #[error("wrong email or password")]
    WrongPassword,
    /// The nodes that hold the account's secret could not be asked.
    #[error("the account could not be read from the mesh: {0}")]
    Mesh(BundleError),
    #[error("the sign-in could not be prepared: {0}")]
    Failed(String),
}

/// The account of `email` with `password`, found through the nodes
/// `coordinator` lists. The password is stretched with Argon2id at `kdf`,
/// which real accounts have at [`BUNDLE_KDF`](mesh_client::sign_in_bundle::BUNDLE_KDF).
pub(crate) async fn sign_in(
    http: &reqwest::Client,
    coordinator: &str,
    email: &str,
    password: String,
    kdf: KdfParams,
) -> Result<Account, OperatorSignInError> {
    let client =
        NodeClient::new().map_err(|error| OperatorSignInError::Failed(error.to_string()))?;
    let list = node_list_of(http, coordinator).await?;
    let email = email.to_string();
    // Argon2 at the bundle's cost takes a second and 256 MiB, which would
    // hold up every other request on this thread.
    let place = tokio::task::spawn_blocking(move || BundlePlace::derive(&email, &password, kdf))
        .await
        .map_err(|error| OperatorSignInError::Failed(error.to_string()))?
        .map_err(OperatorSignInError::Mesh)?;
    match open_bundle(&client, &list, &place).await {
        Ok(account) => Ok(account),
        Err(BundleError::WrongPassword) => Err(OperatorSignInError::WrongPassword),
        Err(error) => Err(OperatorSignInError::Mesh(error)),
    }
}

/// The nodes `coordinator` lists, checked against the key that signed the
/// list.
pub(crate) async fn node_list_of(
    http: &reqwest::Client,
    coordinator: &str,
) -> Result<NodeList, OperatorSignInError> {
    let url = format!("{}{NODE_LIST_ROUTE}", coordinator.trim_end_matches('/'));
    let response = http
        .get(url)
        .send()
        .await
        .map_err(|_| OperatorSignInError::NodeList)?;
    if !response.status().is_success() {
        return Err(OperatorSignInError::NodeList);
    }
    let body = response
        .bytes()
        .await
        .map_err(|_| OperatorSignInError::NodeList)?;
    let snapshot: Signed<NodeSnapshot> =
        serde_json::from_slice(&body).map_err(|_| OperatorSignInError::NodeList)?;
    let coordinators = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(snapshot.signer),
            url: coordinator.to_string(),
        }],
    };
    NodeList::from_snapshot(&snapshot, &coordinators).map_err(|_| OperatorSignInError::NodeList)
}
