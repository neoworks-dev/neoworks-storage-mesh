//! Prototype: the node's HTTP requests over iroh connections.
//!
//! Today a client reaches a node with plain HTTP at the node's URL, which a
//! node behind a home router does not have. iroh connects to a public key
//! instead: it tries a direct path, punches through the router when it can,
//! and otherwise carries the bytes through a relay. This crate shows the
//! smallest change that moves the existing requests onto it.
//!
//! The node keeps its router. [`serve`] runs it over iroh, where every QUIC
//! stream a client opens is one HTTP/1.1 connection, so the handlers, the
//! routes in `mesh_core::protocol` and the bytes on the wire stay as they
//! are. [`NodeConnection`] sends a request from the client side, and
//! [`bridge_to_node`] opens a local port that forwards to a node, which lets
//! the existing `reqwest` client talk to it without a line changed.
//!
//! The node's Ed25519 key is its iroh key ([`secret_key_of`]), so the node
//! id stays the hash of the key the endpoint id spells out
//! ([`node_id_of`]).
//!
//! Nothing here is wired into the node or the client; the findings are on
//! issue #18.

mod endpoint_key;
mod local_bridge;
mod node_connection;
mod serve;

pub use endpoint_key::{node_id_of, secret_key_of};
pub use local_bridge::bridge_to_node;
pub use node_connection::{NodeConnection, TransportError};
pub use serve::serve;

/// The protocol name both sides must give, so that a node does not mistake
/// another protocol on the same endpoint for this one. The last part is the
/// HTTP version carried on each stream.
pub const ALPN: &[u8] = b"neoworks-mesh/http1";
