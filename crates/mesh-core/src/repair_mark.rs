//! The mark a coordinator puts on a repair's store, so a node can count the
//! repairs it received apart from the pieces clients stored.
//!
//! A repair stores a piece with the same `PUT /pieces/{id}` a client uses. To
//! say that it is a repair, the coordinator adds a [`REPAIR_HEADER`] holding a
//! [`RepairMark`] signed with its key. The node counts the store as a repair
//! only when the signer is the coordinator it is registered with; a mark that
//! anyone else signed, or that was made for another piece, another node or
//! some time ago, is ignored and the store counts as an ordinary one.
//!
//! Nothing but a counter depends on the mark: a node does not treat a repair
//! differently, so a forged mark gains nobody anything.

use serde::{Deserialize, Serialize};

use crate::signed::{Signed, SignedBody};
use crate::{NodeId, PieceId};

/// The request header that carries a [`Signed`] [`RepairMark`] as JSON.
pub const REPAIR_HEADER: &str = "x-mesh-repair";

/// How far, in seconds, a mark's `issued_at` may be from the node's clock
/// and still count. A client who recorded a mark can only reuse it for the
/// same piece on the same node, within this time.
pub const MARK_VALID_SECONDS: u64 = 10 * 60;

/// A coordinator saying that it is storing `piece_id` on `node_id` as a
/// repair.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RepairMark {
    pub piece_id: PieceId,
    /// The node the repair stores the piece on, so a mark seen by one node
    /// cannot be used on another.
    pub node_id: NodeId,
    /// When the coordinator signed the mark, in Unix seconds.
    pub issued_at: u64,
}

impl SignedBody for RepairMark {
    const CONTEXT: &'static str = "neoworks-mesh repair mark v1";
}

impl RepairMark {
    /// Whether the mark was issued within [`MARK_VALID_SECONDS`] of `now`,
    /// before or after, since the clocks of the coordinator and the node
    /// need not agree exactly.
    pub fn is_current(&self, now: u64) -> bool {
        self.issued_at.abs_diff(now) <= MARK_VALID_SECONDS
    }
}

/// The value of the [`REPAIR_HEADER`] for `mark`.
pub fn header_value(mark: &Signed<RepairMark>) -> String {
    // Hex strings and integers always serialize, and are plain ASCII, which
    // a header can hold.
    serde_json::to_string(mark).expect("a repair mark serializes")
}

/// The mark in the value of a [`REPAIR_HEADER`], or `None` when the value is
/// not one. The signature is not checked.
pub fn parse_header_value(value: &str) -> Option<Signed<RepairMark>> {
    serde_json::from_str(value).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signed::SigningKey;

    fn mark(issued_at: u64) -> RepairMark {
        RepairMark {
            piece_id: PieceId::of(b"piece"),
            node_id: NodeId::of(&[7; 32]),
            issued_at,
        }
    }

    #[test]
    fn a_mark_survives_the_header() {
        let key = SigningKey::from_bytes(&[1; 32]);
        let signed = Signed::sign(&key, mark(1_000));

        let parsed = parse_header_value(&header_value(&signed)).unwrap();

        assert_eq!(parsed, signed);
        assert!(parsed.verify().is_ok());
    }

    #[test]
    fn a_header_that_is_not_a_mark_is_nothing() {
        assert!(parse_header_value("yes").is_none());
        assert!(parse_header_value("{}").is_none());
    }

    #[test]
    fn a_mark_counts_only_near_the_time_it_was_issued() {
        let issued_at = 100_000;

        assert!(mark(issued_at).is_current(issued_at));
        assert!(mark(issued_at).is_current(issued_at + MARK_VALID_SECONDS));
        assert!(mark(issued_at).is_current(issued_at - MARK_VALID_SECONDS));
        assert!(!mark(issued_at).is_current(issued_at + MARK_VALID_SECONDS + 1));
        assert!(!mark(issued_at).is_current(issued_at - MARK_VALID_SECONDS - 1));
    }
}
