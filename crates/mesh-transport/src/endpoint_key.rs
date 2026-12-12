//! A node's identity as an iroh endpoint.
//!
//! iroh names an endpoint by an Ed25519 public key, which is also what the
//! node key file holds. So the node key becomes the endpoint's secret key
//! and nothing new has to be stored or registered.

use iroh::{EndpointId, SecretKey};
use mesh_core::NodeId;
use mesh_core::signed::SigningKey;

/// The iroh secret key made from the same 32-byte seed as `node_key`, so the
/// endpoint's id is the node's public key.
pub fn secret_key_of(node_key: &SigningKey) -> SecretKey {
    SecretKey::from_bytes(&node_key.to_bytes())
}

/// The node id of the endpoint `endpoint_id`: the hash of its public key, as
/// for any node.
pub fn node_id_of(endpoint_id: &EndpointId) -> NodeId {
    NodeId::of(endpoint_id.as_bytes())
}
