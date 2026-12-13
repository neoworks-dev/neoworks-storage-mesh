//! Registering chunks with the coordinator that repairs them while their
//! owner's devices are off.
//!
//! A client tells a coordinator, for each chunk, which piece ids belong
//! together, on which nodes they are, how the chunk is cut and until when it
//! is kept. It sends no key: pieces are erasure-coded after encryption, so
//! any `data` of them rebuild the sealed chunk without opening it. The
//! coordinator learns which pieces belong together and how much an account
//! stores, and nothing about what.
//!
//! A chunk is named by the hash of its piece ids ([`chunk_id`]), which only
//! someone who knows every piece id can compute; no single node can. The
//! first registration also files a verifier of a secret derived from the
//! chunk's key, and later registrations of the chunk, such as after a
//! renewal, must carry the same secret.
//!
//! Each chunk is kept by two coordinators ([`chunk_keepers`]), so it is
//! still repaired while either is offline. The first repairs it; the second
//! only once the first has been unreachable for the repair delay, so the two
//! don't rebuild the same pieces twice. Clients send each chunk's
//! registration to, and ask its locations at, both keepers' URLs on the
//! coordinator list.
//!
//! - `POST /chunks` with a [`RegisterChunks`] registers or updates chunks
//!   and answers with a [`RegisterChunksResponse`].
//! - `GET /chunks/{id}` returns the chunk's [`ChunkLocations`], where repair
//!   may have moved pieces since, or that the coordinator doesn't keep it.
//! - `POST /chunk-locations` with a [`LocateChunks`] returns the same for many
//!   chunks at once, as a [`LocateChunksResponse`]. Pulling an account's
//!   index asks about every chunk of every file, which would take a request
//!   each otherwise.
//!
//! Both answer with [`ChunkLocations`] signed by the coordinator's key, "not
//! kept" included, and whoever asks checks it with [`check_locations`]
//! against the key the coordinator list gives for that URL. The URL alone
//! proves nothing: a lapsed domain is answered by whoever registers it next,
//! and the second keeper, which repairs only while the first doesn't answer,
//! would otherwise wait forever on an impostor that says it keeps the chunk,
//! or repair early on one that says it doesn't. A reply that is not a signed
//! answer, a `404` included, is no answer.

use serde::{Deserialize, Serialize};

use crate::layout::Layout;
use crate::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use crate::signed::{SignatureError, Signed, SignedBody};
use crate::{NodeId, PieceId};

/// The route chunks are registered at.
pub const CHUNKS_ROUTE: &str = "/chunks";
/// The route of one chunk's locations, in the router syntax of `axum`.
pub const CHUNK_ROUTE: &str = "/chunks/{id}";
/// The route the locations of many chunks are asked at.
pub const CHUNK_LOCATIONS_ROUTE: &str = "/chunk-locations";
/// The most chunks one request may register or ask the locations of, which
/// keeps a request below a few megabytes.
pub const MAX_CHUNKS_PER_REQUEST: usize = 1000;

/// The path of the locations of the chunk `id`.
pub fn chunk_path(id: &[u8; 32]) -> String {
    format!("/chunks/{}", hex::encode(id))
}

/// The id of the chunk whose pieces are `piece_ids`, in coding order.
pub fn chunk_id<'a>(piece_ids: impl IntoIterator<Item = &'a PieceId>) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key("neoworks-mesh chunk id v1");
    for id in piece_ids {
        hasher.update(id.as_bytes());
    }
    *hasher.finalize().as_bytes()
}

/// How many coordinators keep each chunk's registration. Two, so a chunk
/// is still repaired while any one coordinator is offline.
pub const KEEPERS_PER_CHUNK: usize = 2;

/// The coordinators on `coordinators` that keep the chunk `id`, the one that
/// repairs it first: the [`KEEPERS_PER_CHUNK`] whose keys score highest with
/// it, fewer on a shorter list. The second repairs only while the first is
/// unreachable.
///
/// Scoring every key against the chunk (rendezvous hashing) needs no table
/// that coordinators would have to agree on. Every coordinator and client
/// with the same list picks the same ones, and when a coordinator joins or
/// leaves, only the chunks it wins or held move; the rest stay where they
/// are.
///
/// Only keys are scored, so a coordinator moving to another URL keeps its
/// chunks. A key listed twice counts once, so a chunk always has two
/// different keepers when the list has two different keys.
pub fn chunk_keepers<'list>(
    id: &[u8; 32],
    coordinators: &'list CoordinatorList,
) -> Vec<&'list ListedCoordinator> {
    let mut ranked: Vec<&ListedCoordinator> = coordinators.coordinators.iter().collect();
    ranked.sort_by_key(|coordinator| std::cmp::Reverse(keeper_score(id, coordinator)));
    ranked.dedup_by_key(|coordinator| coordinator.key);
    ranked.truncate(KEEPERS_PER_CHUNK);
    ranked
}

/// How high `coordinator` ranks for keeping the chunk `id`.
fn keeper_score(id: &[u8; 32], coordinator: &ListedCoordinator) -> [u8; 32] {
    let mut hasher = blake3::Hasher::new_derive_key("neoworks-mesh chunk owner v1");
    hasher.update(id);
    hasher.update(&coordinator.key.0);
    *hasher.finalize().as_bytes()
}

/// One piece of a registered chunk and the node holding it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegisteredPiece {
    pub id: PieceId,
    pub node: NodeId,
}

/// What a coordinator needs to repair one chunk.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ChunkRegistration {
    /// Derived from the chunk's key; only its owner knows it. The coordinator
    /// keeps a hash of it, and only a registration with the same secret
    /// changes the chunk later.
    #[serde(with = "hex")]
    pub secret: [u8; 32],
    pub layout: Layout,
    /// The fewest regions the pieces spread over.
    pub regions: u8,
    /// The sealed chunk's length, which rebuilding cuts the padding off to.
    pub sealed_len: u32,
    /// Until when the owner keeps the chunk, in Unix seconds. Repair stops
    /// then, and new pieces are stored until then at most.
    pub expires_at: u64,
    /// The pieces in coding order.
    pub pieces: Vec<RegisteredPiece>,
}

/// Chunks to register or update.
#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterChunks {
    pub chunks: Vec<ChunkRegistration>,
}

/// For each chunk asked, whether the coordinator now keeps it: `false` for
/// a chunk registered with another secret, one this coordinator is not a
/// keeper of, or one whose pieces don't fit its layout.
#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterChunksResponse {
    pub accepted: Vec<bool>,
}

/// Where a registered chunk's pieces are now, or that the coordinator does
/// not keep the chunk: the body a keeper signs with its coordinator key when
/// it answers.
///
/// The signature covers the chunk, so an answer made for one chunk is no
/// answer for another, and the time, so a recorded answer stops counting
/// once it is old. "Not kept" is signed like any other answer, since the
/// second keeper repairs at once when the first says it doesn't keep the
/// chunk, and an unsigned "no" would let anyone at the first keeper's URL
/// make it repair early.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChunkLocations {
    /// The chunk ([`chunk_id`]) this is the answer for.
    #[serde(with = "hex")]
    pub chunk: [u8; 32],
    /// When the coordinator answered, in Unix seconds.
    pub signed_at: u64,
    /// Where the pieces are, or `None` when the coordinator doesn't keep the
    /// chunk.
    pub pieces: Option<Vec<RegisteredPiece>>,
}

impl SignedBody for ChunkLocations {
    const CONTEXT: &'static str = "neoworks-mesh chunk locations v1";
}

/// An answer about a chunk's locations that is not the listed keeper's.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum LocationsError {
    #[error("the answer is signed by a key other than the keeper's")]
    NotTheKeeper,
    #[error("the keeper's signature does not hold: {0}")]
    BadSignature(#[from] SignatureError),
    #[error("the answer is for another chunk")]
    WrongChunk,
}

/// Checks that `answer` is what the coordinator with the key `keeper` said
/// about the chunk `chunk`. Whoever answers at the keeper's URL can say
/// anything, but only the keeper's key signs, and the listed key is what
/// makes the signer the keeper.
///
/// How old the answer may be is for the caller to judge from
/// [`ChunkLocations::signed_at`]: coordinators have clocks they can trust
/// and devices may not.
pub fn check_locations(
    answer: &Signed<ChunkLocations>,
    keeper: &CoordinatorKey,
    chunk: &[u8; 32],
) -> Result<(), LocationsError> {
    if answer.signer != keeper.0 {
        return Err(LocationsError::NotTheKeeper);
    }
    answer.verify()?;
    if answer.body.chunk != *chunk {
        return Err(LocationsError::WrongChunk);
    }
    Ok(())
}

/// The chunks whose locations are asked.
#[derive(Debug, Serialize, Deserialize)]
pub struct LocateChunks {
    /// Chunk ids ([`chunk_id`]) as 64 hex digits each, as in
    /// [`chunk_path`].
    pub chunks: Vec<String>,
}

/// For each chunk asked, in order, where its pieces are now, or that the
/// coordinator doesn't keep it, each answer signed by the coordinator.
#[derive(Debug, Serialize, Deserialize)]
pub struct LocateChunksResponse {
    pub locations: Vec<Signed<ChunkLocations>>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::signed::SigningKey;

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

    /// The keys of the keepers of `id` on `list`, the first first.
    fn keepers(id: &[u8; 32], list: &CoordinatorList) -> Vec<CoordinatorKey> {
        chunk_keepers(id, list)
            .into_iter()
            .map(|coordinator| coordinator.key)
            .collect()
    }

    /// The key of the first keeper of `id` on `list`.
    fn owner(id: &[u8; 32], list: &CoordinatorList) -> Option<CoordinatorKey> {
        keepers(id, list).first().copied()
    }

    fn ids() -> Vec<[u8; 32]> {
        (0..1000u32)
            .map(|number| *blake3::hash(&number.to_be_bytes()).as_bytes())
            .collect()
    }

    #[test]
    fn a_chunk_is_named_by_all_its_pieces_in_order() {
        let first = PieceId::of(b"one");
        let second = PieceId::of(b"two");

        assert_eq!(chunk_id(&[first, second]), chunk_id(&[first, second]));
        assert_ne!(chunk_id(&[first, second]), chunk_id(&[second, first]));
        assert_ne!(chunk_id(&[first, second]), chunk_id(&[first]));
    }

    #[test]
    fn chunks_spread_over_coordinators_and_mostly_stay_when_one_joins() {
        let three = list_of(3);
        let four = list_of(4);
        let ids = ids();

        let moved = ids
            .iter()
            .filter(|id| owner(id, &three) != owner(id, &four))
            .count();
        let on_first = ids
            .iter()
            .filter(|id| owner(id, &three) == Some(CoordinatorKey([0; 32])))
            .count();

        // A fourth coordinator takes about a quarter, all from the others.
        assert!((150..350).contains(&moved), "{moved}");
        assert!((250..420).contains(&on_first), "{on_first}");
    }

    #[test]
    fn a_coordinator_that_moves_keeps_its_chunks() {
        let before = list_of(3);
        let mut after = before.clone();
        after.coordinators[0].url = "https://elsewhere.example.org".into();

        for id in ids() {
            assert_eq!(keepers(&id, &before), keepers(&id, &after));
        }
    }

    #[test]
    fn a_chunk_has_two_different_keepers_ranked_by_score() {
        let mut three = list_of(3);
        // A key listed twice still counts as one keeper.
        three.coordinators.push(three.coordinators[0].clone());

        for id in ids() {
            let keepers = keepers(&id, &three);
            assert_eq!(keepers.len(), 2);
            assert_ne!(keepers[0], keepers[1]);
            assert_eq!(Some(keepers[0]), owner(&id, &list_of(3)));
        }
        assert_eq!(keepers(&ids()[0], &list_of(1)).len(), 1);
        assert!(keepers(&ids()[0], &list_of(0)).is_empty());
    }

    fn keeper_key() -> SigningKey {
        SigningKey::from_bytes(&[7; 32])
    }

    fn listed(key: &SigningKey) -> CoordinatorKey {
        CoordinatorKey(key.verifying_key().to_bytes())
    }

    fn answer_for(chunk: [u8; 32], key: &SigningKey) -> Signed<ChunkLocations> {
        let body = ChunkLocations {
            chunk,
            signed_at: 1_000,
            pieces: Some(vec![RegisteredPiece {
                id: PieceId::of(b"one"),
                node: NodeId::of(&[1; 32]),
            }]),
        };
        Signed::sign(key, body)
    }

    fn not_kept_answer_for(chunk: [u8; 32], key: &SigningKey) -> Signed<ChunkLocations> {
        let body = ChunkLocations {
            chunk,
            signed_at: 1_000,
            pieces: None,
        };
        Signed::sign(key, body)
    }

    #[test]
    fn a_not_kept_answer_signed_by_the_listed_keeper_for_the_chunk_asked_holds() {
        let answer = not_kept_answer_for([1; 32], &keeper_key());

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn a_not_kept_answer_from_another_key_or_for_another_chunk_does_not_hold() {
        let stranger = SigningKey::from_bytes(&[8; 32]);

        let from_stranger = not_kept_answer_for([1; 32], &stranger);
        let for_other_chunk = not_kept_answer_for([1; 32], &keeper_key());

        assert_eq!(
            check_locations(&from_stranger, &listed(&keeper_key()), &[1; 32]),
            Err(LocationsError::NotTheKeeper)
        );
        assert_eq!(
            check_locations(&for_other_chunk, &listed(&keeper_key()), &[2; 32]),
            Err(LocationsError::WrongChunk)
        );
    }

    #[test]
    fn an_answer_cannot_be_turned_into_a_not_kept_answer() {
        let mut answer = answer_for([1; 32], &keeper_key());
        answer.body.pieces = None;

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert!(matches!(checked, Err(LocationsError::BadSignature(_))));
    }

    #[test]
    fn an_answer_signed_by_the_listed_keeper_for_the_chunk_asked_holds() {
        let answer = answer_for([1; 32], &keeper_key());

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert_eq!(checked, Ok(()));
    }

    #[test]
    fn an_answer_signed_by_another_key_is_not_the_keepers() {
        let stranger = SigningKey::from_bytes(&[8; 32]);
        let answer = answer_for([1; 32], &stranger);

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert_eq!(checked, Err(LocationsError::NotTheKeeper));
    }

    #[test]
    fn an_answer_with_the_keepers_name_but_not_its_signature_does_not_hold() {
        let stranger = SigningKey::from_bytes(&[8; 32]);
        let mut answer = answer_for([1; 32], &stranger);
        answer.signer = listed(&keeper_key()).0;

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert_eq!(
            checked,
            Err(LocationsError::BadSignature(SignatureError::BadSignature))
        );
    }

    #[test]
    fn an_answer_changed_after_signing_does_not_hold() {
        let mut answer = answer_for([1; 32], &keeper_key());
        if let Some(pieces) = &mut answer.body.pieces {
            pieces[0].node = NodeId::of(&[2; 32]);
        }

        let checked = check_locations(&answer, &listed(&keeper_key()), &[1; 32]);

        assert!(matches!(checked, Err(LocationsError::BadSignature(_))));
    }

    #[test]
    fn an_answer_for_one_chunk_is_no_answer_for_another() {
        let answer = answer_for([1; 32], &keeper_key());

        let checked = check_locations(&answer, &listed(&keeper_key()), &[2; 32]);

        assert_eq!(checked, Err(LocationsError::WrongChunk));
    }

    #[test]
    fn when_the_first_keeper_leaves_the_second_moves_up() {
        let three = list_of(3);
        for id in ids() {
            let before = keepers(&id, &three);
            let mut two = three.clone();
            two.coordinators
                .retain(|coordinator| coordinator.key != before[0]);

            assert_eq!(keepers(&id, &two)[0], before[1]);
        }
    }
}
