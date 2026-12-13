//! What nodes, clients and coordinators agree on over HTTP.
//!
//! Every piece is stored under a lease: the node keeps it until the lease
//! ends and then deletes it, unless someone renews it first. Nobody can delete
//! a piece directly, since a node does not know whose piece it is; letting a
//! lease run out is how data is deleted.
//!
//! A node answers these requests about pieces:
//!
//! - `PUT /pieces/{id}?lease_seconds=N` with the piece's bytes as the body
//!   stores it for `N` seconds. The node refuses bytes that do not hash to
//!   `id`, and leases longer than it grants.
//! - `POST /pieces/{id}/lease?lease_seconds=N` renews the lease to end no
//!   sooner than `N` seconds from now, or answers `404 Not Found`.
//! - `POST /leases?lease_seconds=N` with a [`BatchRenewRequest`] renews many
//!   pieces at once and answers with a [`BatchRenewResponse`].
//! - `GET /pieces/{id}` returns the bytes, or `404 Not Found`.
//! - `POST /pieces/{id}/challenge` with a [`ChallengeRequest`] returns a
//!   [`ChallengeResponse`]: the segments asked for, each with its Merkle
//!   proof, or `404 Not Found`.
//!
//! And these about signed pointers, filed under the owner's public key in hex:
//!
//! - `PUT /pointers/{owner}?lease_seconds=N` with a [`Pointer`] in JSON as
//!   the body stores it, when its signature holds and its version is higher
//!   than the one the node has. The same record again only extends its
//!   lease. Any other record answers `409 Conflict` with a
//!   [`PointerConflict`].
//! - `GET /pointers/{owner}` returns the newest [`Pointer`] the node holds,
//!   or `404 Not Found`.
//! - `POST /pointers` with a [`BatchPointerRequest`] returns what `GET` would
//!   for each owner asked, in one [`BatchPointerResponse`].
//!
//! And three about itself:
//!
//! - `GET /identity` returns the node's [`NodeIdentity`]: its id and the
//!   public key the id is the hash of.
//! - `GET /usage` returns a [`NodeUsage`]: how many bytes its pieces take,
//!   which coordinators use to work out prices.
//! - `GET /speed-test` returns [`SPEED_TEST_BYTES`] bytes that do not
//!   compress, for coordinators to time, or `429 Too Many Requests` when the
//!   node has served its share of speed tests for now.
//!
//! Storing and renewing both answer with a [`LeaseResponse`] in JSON.
//! Lease ends are Unix times in seconds on the node's clock; clients send a
//! length rather than an end, so their clocks never have to agree with it.

use serde::{Deserialize, Serialize};

use crate::merkle::SegmentProof;
use crate::pointer::Pointer;
use crate::{NodeId, PieceId};

/// The route of a piece, in the router syntax of `axum`.
pub const PIECE_ROUTE: &str = "/pieces/{id}";

/// The route of a piece's lease, in the router syntax of `axum`.
pub const LEASE_ROUTE: &str = "/pieces/{id}/lease";

/// The route of a storage challenge, in the router syntax of `axum`.
pub const CHALLENGE_ROUTE: &str = "/pieces/{id}/challenge";

/// The most segments one challenge may ask for. A few random segments already
/// catch a node that dropped a piece; the limit keeps a challenge from making
/// a node do much work.
pub const MAX_CHALLENGE_SEGMENTS: usize = 64;

/// A storage challenge: the segments of a piece the node has to return.
#[derive(Debug, Serialize, Deserialize)]
pub struct ChallengeRequest {
    pub segments: Vec<u32>,
}

/// The answer to a storage challenge: one proof per segment asked for, in the
/// order they were asked for.
#[derive(Debug, Serialize, Deserialize)]
pub struct ChallengeResponse {
    pub proofs: Vec<SegmentProof>,
}

/// The largest piece a node accepts. Clients cut data so that every piece
/// stays below it; nodes use it to refuse oversized uploads before reading
/// them.
///
/// It is just above the largest chunk (8 MiB), so a chunk of one data piece
/// fits whole once sealed: kept as plain copies, like 1 + 1, a read needs
/// only one node. A node whose link is too slow to send this much in a few
/// seconds is not worth adding to the mesh.
pub const MAX_PIECE_BYTES: usize = 9 * 1024 * 1024;

/// The query of a store or renew request: how long the piece should be kept
/// from now.
#[derive(Debug, Serialize, Deserialize)]
pub struct LeaseQuery {
    pub lease_seconds: u64,
}

/// The answer to a store or renew request: when the piece's lease ends now.
#[derive(Debug, Serialize, Deserialize)]
pub struct LeaseResponse {
    /// Unix time in seconds on the node's clock.
    pub expires_at: u64,
}

/// The path of the piece `id` on a node, e.g. `/pieces/af13…`.
pub fn piece_path(id: &PieceId) -> String {
    format!("/pieces/{id}")
}

/// The path of the lease of the piece `id`, e.g. `/pieces/af13…/lease`.
pub fn lease_path(id: &PieceId) -> String {
    format!("/pieces/{id}/lease")
}

/// The path of a storage challenge for the piece `id`.
pub fn challenge_path(id: &PieceId) -> String {
    format!("/pieces/{id}/challenge")
}

/// The route that renews many pieces at once: `POST /leases?lease_seconds=N`
/// with a [`BatchRenewRequest`] answers with a [`BatchRenewResponse`]. One
/// request per node replaces one per piece, which for a terabyte is millions
/// of requests a month.
pub const BATCH_LEASE_ROUTE: &str = "/leases";

/// The most pieces one batch may name. It keeps a request below a megabyte
/// and a node's answer quick; clients split larger renewals.
pub const MAX_BATCH_PIECES: usize = 4096;

/// The pieces a batch renewal asks for.
#[derive(Debug, Serialize, Deserialize)]
pub struct BatchRenewRequest {
    pub pieces: Vec<PieceId>,
}

/// The answer to a batch renewal: for each piece, in the order asked, when
/// its lease ends now, or `None` when the node does not hold it.
#[derive(Debug, Serialize, Deserialize)]
pub struct BatchRenewResponse {
    pub lease_ends: Vec<Option<u64>>,
}

/// The route of a pointer, in the router syntax of `axum`.
pub const POINTER_ROUTE: &str = "/pointers/{owner}";

/// The path of the pointer of `owner`, e.g. `/pointers/3d4f…`.
pub fn pointer_path(owner: &[u8; 32]) -> String {
    format!("/pointers/{}", hex::encode(owner))
}

/// The route that reads many pointers at once: `POST /pointers` with a
/// [`BatchPointerRequest`] answers with a [`BatchPointerResponse`]. A device
/// following hundreds of logs reads one pointer per log from each of the
/// nodes that hold it, and this turns those reads into one request per node.
pub const BATCH_POINTER_ROUTE: &str = "/pointers";

/// The most owners one batch may name. A pointer is a few KB, so an answer
/// stays near a megabyte; the largest a pointer can be (see
/// [`MAX_TARGET_BYTES`](crate::pointer::MAX_TARGET_BYTES)) would still keep it
/// to a few dozen. Clients split larger reads.
pub const MAX_BATCH_POINTERS: usize = 256;

/// The owners a batch read asks for.
#[derive(Debug, Serialize, Deserialize)]
pub struct BatchPointerRequest {
    /// Owner public keys, each as the 64 lowercase hex digits of
    /// `/pointers/{owner}`. A node refuses the whole batch when one is not.
    pub owners: Vec<String>,
}

/// The answer to a batch read: for each owner, in the order asked, the
/// newest pointer the node holds, or `None` when it holds none.
#[derive(Debug, Serialize, Deserialize)]
pub struct BatchPointerResponse {
    pub pointers: Vec<Option<Pointer>>,
}

/// The route of a node's identity.
pub const IDENTITY_ROUTE: &str = "/identity";

/// The route a coordinator downloads to measure a node's upload bandwidth.
pub const SPEED_TEST_ROUTE: &str = "/speed-test";

/// The size of a speed test. Large enough that a home connection at
/// 20 Mbit/s takes about three seconds, so the time to set up the connection
/// barely counts; served once an hour, it costs a node about 6 GB of upload
/// a month.
pub const SPEED_TEST_BYTES: usize = 8_000_000;

/// The route a node says how much it stores at.
pub const USAGE_ROUTE: &str = "/usage";

/// How much a node stores, as it says itself.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeUsage {
    /// The bytes its piece files take.
    pub used_bytes: u64,
}

/// Who a node is: its id and the public key the id is the hash of.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeIdentity {
    pub node_id: NodeId,
    /// The node's Ed25519 public key.
    #[serde(with = "hex")]
    pub public_key: [u8; 32],
}

impl NodeIdentity {
    /// Whether the id is the hash of the key. Anyone can claim any id, so an
    /// identity that comes from outside is only worth anything once this
    /// holds; proving the node also holds the private key is up to records
    /// it signs.
    pub fn is_consistent(&self) -> bool {
        NodeId::of(&self.public_key) == self.node_id
    }
}

/// The answer to storing a pointer that is not newer than the one the node
/// holds.
#[derive(Debug, Serialize, Deserialize)]
pub struct PointerConflict {
    /// The version of the record the node keeps.
    pub held_version: u64,
}

/// The route a node registers at on a coordinator: `POST` with a signed
/// [`NodeRecord`](crate::node_list::NodeRecord) in JSON. The coordinator
/// answers `204 No Content` once the record is genuine, recent, newer than
/// the one it holds, and its URL answers as that node.
pub const REGISTER_ROUTE: &str = "/nodes";

/// The route of a coordinator's newest signed
/// [`NodeSnapshot`](crate::node_list::NodeSnapshot): `GET` returns it in
/// JSON, or `503 Service Unavailable` before the first one is published.
pub const NODE_LIST_ROUTE: &str = "/node-list";
