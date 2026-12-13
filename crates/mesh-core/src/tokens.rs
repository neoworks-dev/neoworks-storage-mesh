//! Storage tokens: proof that someone paid for storage, which does not say
//! who.
//!
//! A token is a unit of value worth 0.1 euro cents. Nodes charge for storage
//! in tokens at the price coordinators publish for them
//! ([`crate::prices`]). Tokens are bought from a coordinator or earned by
//! hosting, and can never be turned back into money.
//!
//! There are two kinds. [`TokenKind::Paid`] tokens come out of an account's
//! balance and are taken by any node. [`TokenKind::Allowance`] tokens are the
//! free storage a coordinator gives each signed-in account every month, and
//! only the coordinator's own nodes take them: the allowance is storage on
//! those nodes, not tokens anyone could collect with fake accounts and spend
//! elsewhere.
//!
//! Each month the coordinator has an RSA key per kind for blind signatures
//! (RFC 9474, RSABSSA-SHA384-PSS-Randomized). An account asks for tokens by
//! sending blinded random messages; the coordinator signs them and learns
//! only how many. The device unblinds the signatures into tokens, and later
//! hands them to nodes, which cannot link a token to the account it was
//! issued to. Each token names the coordinator that issued it, and is spent
//! once, by the node it was handed to, which signs the request with its key.
//!
//! A paid token's spend is recorded at three coordinators, its issuer and the
//! two others that rank highest for the token ([`spend_recorders`]), so it
//! can still be spent while its issuer is offline. The node asks them and
//! takes the token once a majority say it was spent just now
//! ([`majority_of`]); with fewer coordinators, the majority is of those there
//! are. The issuer credits the node's earnings; the others only keep the
//! signed request, which the issuer checks again when it is back. An
//! allowance token is spent at its issuer alone.
//!
//! A token is valid in its month and the next, so tokens bought near the end
//! of a month are not lost. A month's public key is signed with the
//! coordinator's Ed25519 key, so devices and nodes check it against the
//! coordinator list like the node list. The coordinator also files its keys
//! in the mesh ([`TokenKeySet`]), where they can be read while it is offline,
//! which is how the other recorders check a token's signature.
//!
//! - `GET /tokens/key/{kind}` returns the current month's signed [`TokenKey`]
//!   of that kind.
//! - `GET /tokens/key/{kind}/{month}` returns that month's, while it is
//!   valid.
//! - `POST /tokens/issue` with an [`IssueRequest`] returns an
//!   [`IssueResponse`], or `403 Forbidden` past the allowance or balance.
//! - `POST /tokens/spend` with a [`SpendRequest`] signed by the node returns
//!   a [`SpendResponse`]. Only the token's issuer takes it.
//! - `POST /tokens/record` with the same request and response is how the
//!   other recorders take a spend. They refuse the issuer's own tokens and
//!   tokens they do not record.
//! - `POST /tokens/recorded` with a [`RecordedSpendsQuery`] signed by the
//!   issuer returns the [`RecordedSpends`] that recorder holds for the
//!   issuer's tokens. This is how an issuer that was offline takes in the
//!   spends it missed ([`RecordedSpendsQuery`] says what it does with them).

use blind_rsa_signatures::{MessageRandomizer, PublicKeySha384PSSRandomized, Signature};
use serde::{Deserialize, Serialize};

use crate::NodeId;
use crate::chunk_registry::highest_ranked;
use crate::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use crate::signed::{Signed, SignedBody};

/// The route of the current month's token key of a kind, in the router
/// syntax of `axum`.
pub const TOKEN_KEY_ROUTE: &str = "/tokens/key/{kind}";
/// The route of one month's token key of a kind, in the router syntax of
/// `axum`.
pub const MONTH_TOKEN_KEY_ROUTE: &str = "/tokens/key/{kind}/{month}";
/// The route that issues tokens.
pub const ISSUE_ROUTE: &str = "/tokens/issue";
/// The route that spends a token.
pub const SPEND_ROUTE: &str = "/tokens/spend";
/// The route that records a spend at a coordinator other than the token's
/// issuer.
pub const RECORD_ROUTE: &str = "/tokens/record";
/// The route that lists the spends a recorder holds for an issuer's tokens.
pub const RECORDED_SPENDS_ROUTE: &str = "/tokens/recorded";

/// The most spends one answer from [`RECORDED_SPENDS_ROUTE`] holds. A spend
/// is about a kilobyte of JSON, so a page stays well under a megabyte.
pub const MAX_RECORDED_SPENDS_PER_PAGE: usize = 500;

/// How many coordinators besides the issuer record a paid token's spend.
/// Two, so that three coordinators record each spend and a majority of two
/// is reached while any one of them is offline.
pub const OTHER_RECORDERS: usize = 2;

/// How long a token month is. Months of equal length keep every role's idea
/// of which month it is the same, whatever the calendar says.
pub const MONTH_SECONDS: u64 = 30 * 24 * 60 * 60;

/// Millionths of a token, the unit tabs count in so that small pieces can be
/// charged what they cost.
pub const MICROTOKENS_PER_TOKEN: u64 = 1_000_000;

/// The most tokens one issue request may ask for.
pub const MAX_ISSUE_PER_REQUEST: usize = 1000;

/// The token month `unix_seconds` falls in.
pub fn month_of(unix_seconds: u64) -> u64 {
    unix_seconds / MONTH_SECONDS
}

/// Where a token came from, which decides which nodes take it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum TokenKind {
    /// Bought or earned; every node takes it.
    Paid,
    /// The free monthly allowance; only the coordinator's own nodes take it.
    Allowance,
}

impl TokenKind {
    /// The kind as it appears in routes.
    pub fn as_str(self) -> &'static str {
        match self {
            TokenKind::Paid => "paid",
            TokenKind::Allowance => "allowance",
        }
    }
}

/// The path of the current month's token key of `kind`.
pub fn token_key_path(kind: TokenKind) -> String {
    format!("/tokens/key/{}", kind.as_str())
}

/// A month's public key for token signatures of one kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenKey {
    pub month: u64,
    pub kind: TokenKind,
    /// The RSA public key in DER.
    #[serde(with = "hex")]
    pub public_key: Vec<u8>,
}

impl SignedBody for TokenKey {
    const CONTEXT: &'static str = "neoworks-mesh token key v2";
}

/// The token keys a coordinator keeps in the mesh, so that its tokens can be
/// checked while its server is offline.
///
/// A coordinator files this as the target of a signed pointer under its own
/// key ([`crate::pointer`]), as plain JSON: the keys are public, so there is
/// nothing to hide. It holds this month's key of each kind and, when it
/// exists, last month's, which is as long as a token stays valid.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenKeySet {
    pub keys: Vec<Signed<TokenKey>>,
}

impl TokenKeySet {
    /// The keys whose signature holds and was made by `issuer`. A pointer
    /// filed under one coordinator's key says nothing about another's, so
    /// keys signed by anyone else are left out rather than trusted.
    pub fn keys_signed_by(&self, issuer: &CoordinatorKey) -> Vec<TokenKey> {
        self.keys
            .iter()
            .filter(|key| key.signer == issuer.0 && key.verify().is_ok())
            .map(|key| key.body.clone())
            .collect()
    }
}

/// Asks for tokens, as a signed-in account.
#[derive(Debug, Serialize, Deserialize)]
pub struct IssueRequest {
    pub email: String,
    /// The auth key the account signs in with (`mesh_core::sign_in`).
    #[serde(with = "hex")]
    pub auth_key: [u8; 32],
    pub month: u64,
    pub kind: TokenKind,
    /// The blinded messages, one per token.
    pub blinded: Vec<HexBytes>,
}

/// The blind signatures, in the order asked.
#[derive(Debug, Serialize, Deserialize)]
pub struct IssueResponse {
    pub blind_signatures: Vec<HexBytes>,
}

/// Bytes written as hex in JSON.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct HexBytes(#[serde(with = "hex")] pub Vec<u8>);

/// A spendable token: a random message and the coordinator's signature on
/// it, which the coordinator never saw together.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Token {
    /// The coordinator whose month key signed the token, which is where
    /// nodes spend it. The signature does not cover this field, but a token
    /// naming the wrong issuer fails the check against that issuer's key.
    pub issuer: CoordinatorKey,
    pub month: u64,
    pub kind: TokenKind,
    #[serde(with = "hex")]
    pub message: [u8; 32],
    /// The randomizer RFC 9474's randomized variant mixes into the message.
    #[serde(with = "hex")]
    pub randomizer: [u8; 32],
    #[serde(with = "hex")]
    pub signature: Vec<u8>,
}

impl Token {
    /// Whether the token carries a valid signature of the month key
    /// `public_key`, in DER. Says nothing about whether it was spent.
    pub fn is_signed_by(&self, public_key: &[u8]) -> bool {
        let Ok(key) = PublicKeySha384PSSRandomized::from_der(public_key) else {
            return false;
        };
        key.verify(
            &Signature(self.signature.clone()),
            Some(MessageRandomizer(self.randomizer)),
            self.message,
        )
        .is_ok()
    }
}

/// The coordinators on `coordinators` that record the spend of `token`, the
/// issuer first.
///
/// A paid token is recorded by its issuer and by the [`OTHER_RECORDERS`]
/// other coordinators that rank highest for its message, by the same
/// rendezvous ranking that picks the keepers of a chunk. Every node and
/// coordinator with the same list picks the same ones, and the token's
/// message is random, so spends spread evenly over the other coordinators.
/// An allowance token is recorded by its issuer alone: it is only worth
/// something at the issuer's own nodes.
///
/// The list is empty when the issuer is not on the list, since a coordinator
/// off the list could sign tokens for itself.
pub fn spend_recorders<'list>(
    token: &Token,
    coordinators: &'list CoordinatorList,
) -> Vec<&'list ListedCoordinator> {
    let issuer = coordinators
        .coordinators
        .iter()
        .find(|coordinator| coordinator.key == token.issuer);
    let Some(issuer) = issuer else {
        return Vec::new();
    };
    if token.kind == TokenKind::Allowance {
        return vec![issuer];
    }
    // The issuer already records, so only the others are ranked; ranking all
    // of them could pick the issuer twice and leave one recorder short.
    let others = coordinators
        .coordinators
        .iter()
        .filter(|coordinator| coordinator.key != token.issuer);
    let mut recorders = vec![issuer];
    recorders.extend(highest_ranked(&token.message, others, OTHER_RECORDERS));
    recorders
}

/// How many of `recorders` coordinators must say a token was spent just now
/// for a node to take it: more than half.
pub fn majority_of(recorders: usize) -> usize {
    recorders / 2 + 1
}

/// A node spending a token it was paid with, signed with the node's key so
/// the coordinator knows which node took it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpendRequest {
    pub node_id: NodeId,
    pub token: Token,
}

impl SignedBody for SpendRequest {
    const CONTEXT: &'static str = "neoworks-mesh spend request v1";
}

/// The answer to spending a token.
#[derive(Debug, Serialize, Deserialize)]
pub struct SpendResponse {
    /// `true` when this request spent it, or when the same node's earlier
    /// request did, so that a node whose first try got no answer can ask
    /// again; `false` when it was spent by another node.
    pub spent_now: bool,
}

/// Whether `request` carries the signature of the node it names.
///
/// Without the node's signature, anyone holding a token could spend it in a
/// node's name, and allowance tokens would reach other nodes.
pub fn is_signed_by_named_node(request: &Signed<SpendRequest>) -> bool {
    request.verify().is_ok() && NodeId::of(&request.signer) == request.body.node_id
}

/// An issuer asking a recorder for the spends it holds of the issuer's
/// tokens, signed with the issuer's coordinator key.
///
/// A coordinator that was offline sends this to the other coordinators when
/// it returns, to take in the spends nodes made at them meanwhile. The
/// signature is how the recorder knows the asker is the issuer: the spends
/// say which node was paid by which token, which no one else needs to see.
/// It names the recorder and the time so that a copy of the request cannot be
/// replayed at another coordinator or much later.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RecordedSpendsQuery {
    /// The coordinator asked.
    pub recorder: CoordinatorKey,
    /// Only spends the recorder recorded at this Unix time or later.
    pub since: u64,
    /// Where the previous page ended, from [`RecordedSpends::next`]; 0 for
    /// the first page.
    pub after: u64,
    /// When the request was signed, in Unix seconds.
    pub signed_at: u64,
}

impl SignedBody for RecordedSpendsQuery {
    const CONTEXT: &'static str = "neoworks-mesh recorded spends query v1";
}

/// A page of the spends a recorder holds, as the nodes signed them.
///
/// The asker must not take a recorder's word for any of them: it checks each
/// node's signature and each token's signature itself.
#[derive(Debug, Serialize, Deserialize)]
pub struct RecordedSpends {
    pub spends: Vec<Signed<SpendRequest>>,
    /// The `after` of the query for the next page, when there may be more.
    pub next: Option<u64>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signed::SigningKey;

    fn key_of(signer: &SigningKey, month: u64) -> Signed<TokenKey> {
        let body = TokenKey {
            month,
            kind: TokenKind::Paid,
            public_key: vec![month as u8; 4],
        };
        Signed::sign(signer, body)
    }

    fn issuer_of(signer: &SigningKey) -> CoordinatorKey {
        CoordinatorKey(signer.verifying_key().to_bytes())
    }

    fn list_of(count: u8) -> CoordinatorList {
        CoordinatorList {
            version: 1,
            coordinators: (0..count)
                .map(|byte| ListedCoordinator {
                    key: CoordinatorKey([byte; 32]),
                    url: format!("https://coordinator-{byte}.example.org"),
                })
                .collect(),
        }
    }

    fn token_of(issuer: u8, message: u8, kind: TokenKind) -> Token {
        Token {
            issuer: CoordinatorKey([issuer; 32]),
            month: 7,
            kind,
            message: [message; 32],
            randomizer: [0; 32],
            signature: Vec::new(),
        }
    }

    fn recorder_keys(token: &Token, list: &CoordinatorList) -> Vec<CoordinatorKey> {
        spend_recorders(token, list)
            .into_iter()
            .map(|coordinator| coordinator.key)
            .collect()
    }

    #[test]
    fn a_paid_token_is_recorded_by_its_issuer_and_two_others() {
        let list = list_of(5);

        for message in 0..50 {
            let token = token_of(2, message, TokenKind::Paid);
            let recorders = recorder_keys(&token, &list);

            assert_eq!(recorders.len(), 3);
            assert_eq!(recorders[0], token.issuer);
            assert_ne!(recorders[1], recorders[2]);
            assert!(!recorders[1..].contains(&token.issuer));
        }
    }

    #[test]
    fn every_coordinator_with_the_list_picks_the_same_recorders() {
        let list = list_of(6);
        let mut reordered = list.clone();
        reordered.coordinators.reverse();
        let token = token_of(1, 9, TokenKind::Paid);

        assert_eq!(
            recorder_keys(&token, &list),
            recorder_keys(&token, &reordered)
        );
    }

    #[test]
    fn spends_spread_over_the_coordinators_other_than_the_issuer() {
        let list = list_of(5);
        let mut times_picked = [0u32; 5];

        for message in 0..200 {
            for key in recorder_keys(&token_of(0, message, TokenKind::Paid), &list) {
                times_picked[usize::from(key.0[0])] += 1;
            }
        }

        // The issuer takes every token; the others share two places each.
        assert_eq!(times_picked[0], 200);
        for others in &times_picked[1..] {
            assert!((70..130).contains(others), "{times_picked:?}");
        }
    }

    #[test]
    fn a_short_list_has_fewer_recorders() {
        let token = token_of(0, 1, TokenKind::Paid);

        assert_eq!(recorder_keys(&token, &list_of(1)).len(), 1);
        assert_eq!(recorder_keys(&token, &list_of(2)).len(), 2);
        assert_eq!(majority_of(1), 1);
        assert_eq!(majority_of(2), 2);
        assert_eq!(majority_of(3), 2);
    }

    #[test]
    fn an_allowance_token_is_recorded_by_its_issuer_alone() {
        let token = token_of(3, 1, TokenKind::Allowance);

        assert_eq!(
            recorder_keys(&token, &list_of(5)),
            vec![CoordinatorKey([3; 32])]
        );
    }

    #[test]
    fn a_token_of_an_unlisted_issuer_has_no_recorders() {
        let token = token_of(9, 1, TokenKind::Paid);

        assert!(spend_recorders(&token, &list_of(5)).is_empty());
    }

    #[test]
    fn a_spend_counts_only_when_the_node_it_names_signed_it() {
        let node = SigningKey::from_bytes(&[4; 32]);
        let other = SigningKey::from_bytes(&[5; 32]);
        let body = SpendRequest {
            node_id: NodeId::of(&node.verifying_key().to_bytes()),
            token: token_of(1, 1, TokenKind::Paid),
        };
        let signed = Signed::sign(&node, body.clone());
        let by_another_key = Signed::sign(&other, body);
        let mut altered = signed.clone();
        altered.body.token.month += 1;

        assert!(is_signed_by_named_node(&signed));
        assert!(!is_signed_by_named_node(&by_another_key));
        assert!(!is_signed_by_named_node(&altered));
    }

    #[test]
    fn only_keys_the_issuer_signed_are_kept() {
        let issuer = SigningKey::from_bytes(&[1; 32]);
        let stranger = SigningKey::from_bytes(&[2; 32]);
        let set = TokenKeySet {
            keys: vec![key_of(&issuer, 7), key_of(&stranger, 8)],
        };

        let kept = set.keys_signed_by(&issuer_of(&issuer));

        assert_eq!(kept, vec![key_of(&issuer, 7).body]);
    }

    #[test]
    fn a_key_whose_signature_does_not_hold_is_dropped() {
        let issuer = SigningKey::from_bytes(&[1; 32]);
        let mut forged = key_of(&issuer, 7);
        forged.body.public_key = vec![9; 4];
        let set = TokenKeySet {
            keys: vec![forged, key_of(&issuer, 6)],
        };

        let kept = set.keys_signed_by(&issuer_of(&issuer));

        assert_eq!(kept, vec![key_of(&issuer, 6).body]);
    }
}
