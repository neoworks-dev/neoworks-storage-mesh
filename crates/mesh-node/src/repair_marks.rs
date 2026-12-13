//! Telling a repair's store from a user's, so the node can count them apart.
//!
//! A coordinator's repair adds a [`RepairMark`] signed with its key to the
//! store ([`mesh_core::repair_mark`]). The node counts the store as a repair
//! when the mark is for this very piece on this very node, is recent, and
//! was signed by the key of the coordinator the node is registered with. Any
//! other store, including one with a mark that does not hold, counts as an
//! ordinary store: a client who forges a mark gets the same answer as one
//! who sends none.
//!
//! The node learns the coordinator's key from the node list the coordinator
//! publishes, which the coordinator signs: the signer of the list is the key
//! of that coordinator, as when the operator signs in on the dashboard. The
//! node asks for it the first time a mark needs checking and keeps it. A
//! coordinator other than the one the node is registered with is not
//! recognised, so a repair by the second keeper of a chunk counts as an
//! ordinary store.

use std::time::{Duration, Instant};

use axum::http::HeaderValue;
use mesh_core::node_list::NodeSnapshot;
use mesh_core::protocol::NODE_LIST_ROUTE;
use mesh_core::repair_mark;
use mesh_core::signed::Signed;
use mesh_core::{NodeId, PieceId};
use tokio::sync::Mutex;

/// How long after a failed attempt the node waits before asking for the
/// coordinator's key again, so a coordinator that is down, or a client that
/// sends many marks, does not make the node download its list for each one.
const RETRY_AFTER: Duration = Duration::from_secs(30);

/// What the node knows of its coordinator's key.
enum KeyState {
    NotAskedYet,
    /// The last attempt failed at this time.
    Failed(Instant),
    Known([u8; 32]),
}

/// Decides which stores are repairs.
pub(crate) struct RepairMarks {
    /// The coordinator the node is registered with. Without one, no store
    /// is a repair.
    coordinator: Option<String>,
    http: reqwest::Client,
    key: Mutex<KeyState>,
}

impl RepairMarks {
    /// Recognises the repairs of `coordinator`, if there is one.
    pub(crate) fn new(coordinator: Option<String>, http: reqwest::Client) -> Self {
        RepairMarks {
            coordinator,
            http,
            key: Mutex::new(KeyState::NotAskedYet),
        }
    }

    /// Whether a store of `piece_id` on the node `node_id` at `now`, carrying
    /// `header`, is a repair by the node's coordinator.
    pub(crate) async fn is_repair(
        &self,
        header: Option<&HeaderValue>,
        piece_id: &PieceId,
        node_id: &NodeId,
        now: u64,
    ) -> bool {
        let Some(header) = header else {
            return false;
        };
        let Some(mark) = header
            .to_str()
            .ok()
            .and_then(repair_mark::parse_header_value)
        else {
            return false;
        };
        // Cheap checks first, so a mark that cannot hold costs no request
        // to the coordinator.
        if mark.body.piece_id != *piece_id
            || mark.body.node_id != *node_id
            || !mark.body.is_current(now)
            || mark.verify().is_err()
        {
            return false;
        }
        // Without this, anyone could sign a mark with a key of their own.
        self.coordinator_key().await == Some(mark.signer)
    }

    /// The coordinator's key, asked for when the node does not know it yet
    /// and has not failed to in the last [`RETRY_AFTER`].
    async fn coordinator_key(&self) -> Option<[u8; 32]> {
        let coordinator = self.coordinator.as_ref()?;
        // Held while asking, so marks arriving meanwhile wait for the answer
        // instead of each asking again.
        let mut key = self.key.lock().await;
        match &*key {
            KeyState::Known(known) => return Some(*known),
            KeyState::Failed(failed_at) if failed_at.elapsed() < RETRY_AFTER => {
                return None;
            }
            KeyState::Failed(_) | KeyState::NotAskedYet => {}
        }
        match self.ask_for_key(coordinator).await {
            Some(asked) => {
                *key = KeyState::Known(asked);
                Some(asked)
            }
            None => {
                *key = KeyState::Failed(Instant::now());
                None
            }
        }
    }

    /// The key that signed the node list `coordinator` publishes, or `None`
    /// when the list could not be had or its signature does not hold.
    async fn ask_for_key(&self, coordinator: &str) -> Option<[u8; 32]> {
        let url = format!("{}{NODE_LIST_ROUTE}", coordinator.trim_end_matches('/'));
        let response = self.http.get(url).send().await.ok()?;
        if !response.status().is_success() {
            return None;
        }
        let body = response.bytes().await.ok()?;
        let snapshot: Signed<NodeSnapshot> = serde_json::from_slice(&body).ok()?;
        snapshot.verify().ok()?;
        Some(snapshot.signer)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use axum::routing::get;
    use axum::{Json, Router};
    use mesh_core::repair_mark::RepairMark;
    use mesh_core::signed::SigningKey;
    use tokio::net::TcpListener;

    use super::*;

    const NOW: u64 = 1_000_000;

    fn coordinator_key() -> SigningKey {
        SigningKey::from_bytes(&[1; 32])
    }

    fn node_id() -> NodeId {
        NodeId::of(&[9; 32])
    }

    /// A coordinator that publishes an empty node list signed with
    /// `coordinator_key()`, and how many times it was asked for it.
    async fn start_coordinator() -> (String, Arc<AtomicUsize>) {
        let asked = Arc::new(AtomicUsize::new(0));
        let counted = asked.clone();
        let app = Router::new().route(
            NODE_LIST_ROUTE,
            get(move || {
                counted.fetch_add(1, Ordering::SeqCst);
                let snapshot = NodeSnapshot {
                    published_at: NOW,
                    nodes: Vec::new(),
                    daily_loss_per_million: None,
                };
                let signed = Signed::sign(&coordinator_key(), snapshot);
                async move { Json(signed) }
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await });
        (url, asked)
    }

    fn marks_for(coordinator: &str) -> RepairMarks {
        RepairMarks::new(Some(coordinator.to_string()), reqwest::Client::new())
    }

    fn header_of(
        key: &SigningKey,
        piece_id: PieceId,
        node_id: NodeId,
        issued_at: u64,
    ) -> HeaderValue {
        let mark = Signed::sign(
            key,
            RepairMark {
                piece_id,
                node_id,
                issued_at,
            },
        );
        HeaderValue::from_str(&repair_mark::header_value(&mark)).unwrap()
    }

    #[tokio::test]
    async fn a_mark_signed_by_the_coordinator_makes_a_repair() {
        let (coordinator, _) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        let header = header_of(&coordinator_key(), piece_id, node_id(), NOW);

        let is_repair = marks_for(&coordinator)
            .is_repair(Some(&header), &piece_id, &node_id(), NOW + 5)
            .await;

        assert!(is_repair);
    }

    #[tokio::test]
    async fn a_mark_signed_by_anyone_else_is_not_a_repair() {
        let (coordinator, _) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        let forger = SigningKey::from_bytes(&[2; 32]);
        let header = header_of(&forger, piece_id, node_id(), NOW);

        let is_repair = marks_for(&coordinator)
            .is_repair(Some(&header), &piece_id, &node_id(), NOW)
            .await;

        assert!(!is_repair);
    }

    #[tokio::test]
    async fn a_mark_whose_signature_does_not_hold_is_not_a_repair() {
        let (coordinator, _) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        // The coordinator's signature on another piece, moved onto this one.
        let mut mark = Signed::sign(
            &coordinator_key(),
            RepairMark {
                piece_id: PieceId::of(b"other"),
                node_id: node_id(),
                issued_at: NOW,
            },
        );
        mark.body.piece_id = piece_id;
        let header = HeaderValue::from_str(&repair_mark::header_value(&mark)).unwrap();

        let is_repair = marks_for(&coordinator)
            .is_repair(Some(&header), &piece_id, &node_id(), NOW)
            .await;

        assert!(!is_repair);
    }

    #[tokio::test]
    async fn a_mark_for_another_piece_node_or_time_is_not_a_repair() {
        let (coordinator, _) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        let marks = marks_for(&coordinator);
        let other_piece = header_of(&coordinator_key(), PieceId::of(b"other"), node_id(), NOW);
        let other_node = header_of(&coordinator_key(), piece_id, NodeId::of(&[8; 32]), NOW);
        let old = header_of(&coordinator_key(), piece_id, node_id(), NOW);
        let later = NOW + repair_mark::MARK_VALID_SECONDS + 1;

        assert!(
            !marks
                .is_repair(Some(&other_piece), &piece_id, &node_id(), NOW)
                .await
        );
        assert!(
            !marks
                .is_repair(Some(&other_node), &piece_id, &node_id(), NOW)
                .await
        );
        assert!(
            !marks
                .is_repair(Some(&old), &piece_id, &node_id(), later)
                .await
        );
    }

    #[tokio::test]
    async fn no_mark_and_nonsense_are_not_repairs() {
        let (coordinator, asked) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        let marks = marks_for(&coordinator);
        let nonsense = HeaderValue::from_static("true");

        assert!(!marks.is_repair(None, &piece_id, &node_id(), NOW).await);
        assert!(
            !marks
                .is_repair(Some(&nonsense), &piece_id, &node_id(), NOW)
                .await
        );
        // Neither made the node ask for the coordinator's key.
        assert_eq!(asked.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn without_a_coordinator_no_store_is_a_repair() {
        let piece_id = PieceId::of(b"piece");
        let header = header_of(&coordinator_key(), piece_id, node_id(), NOW);
        let marks = RepairMarks::new(None, reqwest::Client::new());

        assert!(
            !marks
                .is_repair(Some(&header), &piece_id, &node_id(), NOW)
                .await
        );
    }

    #[tokio::test]
    async fn the_coordinators_key_is_asked_for_once() {
        let (coordinator, asked) = start_coordinator().await;
        let piece_id = PieceId::of(b"piece");
        let header = header_of(&coordinator_key(), piece_id, node_id(), NOW);
        let marks = marks_for(&coordinator);

        for _ in 0..3 {
            assert!(
                marks
                    .is_repair(Some(&header), &piece_id, &node_id(), NOW)
                    .await
            );
        }

        assert_eq!(asked.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn a_coordinator_that_cannot_be_reached_is_left_alone_for_a_while() {
        // Nothing listens here: the listener is dropped after taking the
        // port.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let down = format!("http://{}", listener.local_addr().unwrap());
        drop(listener);
        let piece_id = PieceId::of(b"piece");
        let header = header_of(&coordinator_key(), piece_id, node_id(), NOW);
        let marks = marks_for(&down);

        assert!(
            !marks
                .is_repair(Some(&header), &piece_id, &node_id(), NOW)
                .await
        );

        let key = marks.key.lock().await;
        assert!(matches!(&*key, KeyState::Failed(_)));
    }
}
