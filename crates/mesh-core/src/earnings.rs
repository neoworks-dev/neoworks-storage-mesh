//! How node operators earn tokens for hosting.
//!
//! When a node spends a paid token, the coordinator holds the token's value
//! instead of crediting it at once, and pays it out to the node's operator
//! bit by bit over the month the tab lasts, for as long as the node stays
//! up and passes the coordinator's audits. What a node that went down or
//! failed its audits did not earn goes to repairing what it held. Only buying from a coordinator creates tokens; hosting moves them
//! from users to operators, and tokens never turn back into money.
//!
//! A node names its operator's account with a [`OperatorClaim`] signed with
//! its key:
//!
//! - `POST /nodes/operator` with a signed [`OperatorClaim`] in JSON links the
//!   node to the account, replacing any earlier claim, and answers
//!   `204 No Content`.
//!
//! A node can also ask what it has earned, which changes nothing:
//!
//! - `POST /nodes/earnings` with a signed [`EarningsRequest`] in JSON answers
//!   with the [`NodeEarnings`] of the node that signed it. It is a `POST`
//!   only because the signature travels in the body.

use serde::{Deserialize, Serialize};

use crate::NodeId;
use crate::signed::SignedBody;

/// The route a node names its operator at.
pub const OPERATOR_ROUTE: &str = "/nodes/operator";

/// The route a node asks what it has earned at.
pub const EARNINGS_ROUTE: &str = "/nodes/earnings";

/// A node saying which account its earnings go to.
///
/// Only the node's key can sign it, so nobody else can redirect a node's
/// earnings. The account does not have to agree: crediting it only ever
/// gives it tokens.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorClaim {
    pub node_id: NodeId,
    /// The email of the account the node's earnings are credited to.
    pub email: String,
    /// When the node signed the claim, in Unix seconds. A newer claim
    /// replaces an older one, so an old claim can't be replayed to move the
    /// earnings back.
    pub signed_at: u64,
}

impl SignedBody for OperatorClaim {
    const CONTEXT: &'static str = "neoworks-mesh operator claim v1";
}

/// A node asking what it has earned.
///
/// Only the node's key can sign it, so a node's earnings are not for anyone
/// else to read. The coordinator accepts it only when `signed_at` is close to
/// its own clock, which keeps a request someone recorded from working for
/// long.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct EarningsRequest {
    pub node_id: NodeId,
    /// When the node signed the request, in Unix seconds.
    pub signed_at: u64,
}

impl SignedBody for EarningsRequest {
    const CONTEXT: &'static str = "neoworks-mesh earnings request v1";
}

/// What a node has earned from the tokens users spent on it, in millionths
/// of a token ([`MICROTOKENS_PER_TOKEN`](crate::tokens::MICROTOKENS_PER_TOKEN)).
///
/// A spent token's value is held and released evenly over the month its tab
/// lasts, as long as the node stays up and passes audits. Released value is
/// credited to the operator's account in whole tokens. The three amounts
/// never overlap: what the node earned in all is `held + released`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeEarnings {
    /// Still held, to be released until the months of the tabs end. It
    /// moves to `released` when the coordinator next settles, which it does
    /// every few minutes.
    pub held_microtokens: u64,
    /// Released to the node: what it earned and kept earning by staying up
    /// and passing audits. This includes `credited_microtokens` and what
    /// waits to be credited, which is less than a token, or all of it while
    /// the node names no operator.
    pub released_microtokens: u64,
    /// The part of `released_microtokens` credited to the operator's
    /// account so far. The operator can spend it, and has the account's
    /// balance to see what is left of it after spending.
    pub credited_microtokens: u64,
    /// The email of the account the earnings go to, if the node named one.
    pub operator_email: Option<String>,
}
