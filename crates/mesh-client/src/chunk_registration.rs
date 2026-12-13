//! Registering a file's chunks with the coordinators, which repair them
//! while the owner's devices are off, and taking in where repair moved their
//! pieces (`mesh_core::chunk_registry` describes the requests).
//!
//! Each chunk is kept by two coordinators on the coordinator list, and the
//! list says where each is reached, so every registration and lookup goes
//! to both keepers of that chunk; either may be offline. A lookup is only
//! believed when the keeper signed it with the key the list gives for it.
//!
//! A registration names piece ids and nodes, never keys. It carries a secret
//! derived from the chunk's key, so only the owner can change a chunk's
//! registration later, such as to extend it after a renewal.

use std::collections::{BTreeMap, BTreeSet};

use mesh_core::chunk_registry::{
    CHUNK_LOCATIONS_ROUTE, CHUNKS_ROUTE, ChunkLocations, ChunkRegistration, LocateChunks,
    LocateChunksResponse, LocationsError, MAX_CHUNKS_PER_REQUEST, RegisterChunks,
    RegisterChunksResponse, RegisteredPiece, check_locations, chunk_id, chunk_keepers, chunk_path,
};
use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::signed::Signed;
use reqwest::StatusCode;
use reqwest::header::CONTENT_TYPE;

use crate::manifest::{ChunkRecord, Manifest};
use crate::node_client::NodeClient;

/// A registration or lookup that did not go through.
#[derive(Debug, thiserror::Error)]
pub enum RegisterError {
    #[error("the coordinator could not be reached: {0}")]
    Unreachable(#[from] reqwest::Error),
    #[error("the coordinator answered {0}")]
    Refused(StatusCode),
    #[error("the coordinator answered in a form this client does not understand")]
    UnexpectedAnswer,
    #[error("the answer is not the listed coordinator's: {0}")]
    NotTheCoordinators(#[from] LocationsError),
}

/// What the coordinator needs to repair `chunk` until `expires_at`.
pub fn registration_of(chunk: &ChunkRecord, expires_at: u64) -> ChunkRegistration {
    ChunkRegistration {
        secret: chunk.key.registration_secret(),
        layout: chunk.layout,
        regions: chunk.regions,
        sealed_len: chunk.sealed_len,
        expires_at,
        pieces: chunk
            .pieces
            .iter()
            .map(|piece| RegisteredPiece {
                id: piece.id,
                node: piece.node,
            })
            .collect(),
    }
}

/// Registers every chunk of `manifest` until `expires_at`, each with its two
/// keepers on `coordinators`, and returns how many chunks at least one of
/// them keeps. Registering again after a renewal extends them.
pub async fn register(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    manifest: &Manifest,
    expires_at: u64,
) -> Result<usize, RegisterError> {
    let registrations: Vec<ChunkRegistration> = manifest
        .chunks
        .iter()
        .map(|chunk| registration_of(chunk, expires_at))
        .collect();
    send_registrations(client, coordinators, registrations).await
}

/// Sends each of `registrations` to both keepers of its chunk on
/// `coordinators`, as many to a request as it takes, and returns how many
/// chunks at least one keeper keeps. Many files' chunks go out together this
/// way, rather than in a request per file.
///
/// A keeper that can't be reached is no error while the chunk's other
/// keeper keeps it, so registering works while any one coordinator is
/// offline. A chunk neither keeper could be asked about is.
pub async fn send_registrations(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    registrations: Vec<ChunkRegistration>,
) -> Result<usize, RegisterError> {
    // The positions in `registrations` each coordinator gets.
    let mut by_coordinator: BTreeMap<&str, Vec<usize>> = BTreeMap::new();
    for (position, registration) in registrations.iter().enumerate() {
        let id = chunk_id(registration.pieces.iter().map(|piece| &piece.id));
        for keeper in chunk_keepers(&id, coordinators) {
            by_coordinator
                .entry(&keeper.url)
                .or_default()
                .push(position);
        }
    }
    let mut kept = vec![false; registrations.len()];
    let mut unasked = vec![false; registrations.len()];
    let mut last_error = None;
    for (url, positions) in by_coordinator {
        let batch: Vec<ChunkRegistration> = positions
            .iter()
            .map(|&position| registrations[position].clone())
            .collect();
        match send_to(client, url, &batch).await {
            Ok(accepted) => {
                for (&position, accepted) in positions.iter().zip(accepted) {
                    kept[position] |= accepted;
                }
            }
            Err(error) => {
                for &position in &positions {
                    unasked[position] = true;
                }
                last_error = Some(error);
            }
        }
    }
    let kept_count = kept.iter().filter(|&&kept| kept).count();
    let Some(error) = last_error else {
        return Ok(kept_count);
    };
    let unkept = (0..registrations.len()).any(|position| unasked[position] && !kept[position]);
    if unkept {
        return Err(error);
    }
    Ok(kept_count)
}

/// Sends `registrations` to the coordinator at `url` and returns, for each,
/// whether it keeps it.
async fn send_to(
    client: &NodeClient,
    url: &str,
    registrations: &[ChunkRegistration],
) -> Result<Vec<bool>, RegisterError> {
    let url = format!("{}{CHUNKS_ROUTE}", url.trim_end_matches('/'));
    let mut kept = Vec::with_capacity(registrations.len());
    for batch in registrations.chunks(MAX_CHUNKS_PER_REQUEST) {
        let request = RegisterChunks {
            chunks: batch.to_vec(),
        };
        // Ids, numbers and bytes always serialize.
        let body = serde_json::to_vec(&request).expect("a registration serializes");
        let response = client
            .http()
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(RegisterError::Refused(response.status()));
        }
        let answer: RegisterChunksResponse = serde_json::from_slice(&response.bytes().await?)
            .map_err(|_| RegisterError::UnexpectedAnswer)?;
        // A coordinator answering for fewer chunks than asked keeps none of
        // the rest.
        let mut accepted = answer.accepted;
        accepted.resize(batch.len(), false);
        kept.extend(accepted);
    }
    Ok(kept)
}

/// Asks both keepers of each chunk of `manifest` on `coordinators` where it
/// is now, moves the pieces repair moved, and returns how many moved.
///
/// This is [`take_all_new_locations`] for one manifest.
pub async fn take_new_locations(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    manifest: &mut Manifest,
) -> Result<usize, RegisterError> {
    let moved = take_all_new_locations(client, coordinators, &mut [manifest]).await?;
    Ok(moved.iter().sum())
}

/// Asks both keepers of each chunk of `manifests` on `coordinators` where it
/// is now, moves the pieces repair moved, and returns how many moved in each
/// manifest, in order.
///
/// Each coordinator is asked about all the chunks it keeps in as few requests
/// as the cap per request allows, rather than one request per chunk. A chunk
/// that several manifests share is asked once.
///
/// Only pieces whose id matches are moved: a coordinator can tell the client
/// where to look, but never swap a piece for another. When both keepers
/// moved a piece, the first keeper's word counts, since it is the one that
/// repairs while it is up. A keeper that can't be reached, or whose answer
/// is not signed by its listed key, is skipped while the other answers.
///
/// The signed time of an answer is not checked here: a device's clock may be
/// off, and an old answer can only point a piece at a node it used to be on,
/// which the next read or repair finds out.
pub async fn take_all_new_locations(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    manifests: &mut [&mut Manifest],
) -> Result<Vec<usize>, RegisterError> {
    // Moving a piece changes its node, never its id, so these stay the ids of
    // the chunks while the pieces are moved below.
    let chunk_ids: Vec<[u8; 32]> = manifests
        .iter()
        .flat_map(|manifest| &manifest.chunks)
        .map(|chunk| chunk_id(chunk.pieces.iter().map(|piece| &piece.id)))
        .collect();
    let reports = ask_keepers(client, coordinators, &chunk_ids).await?;
    let mut position = 0;
    let mut moved_per_manifest = Vec::with_capacity(manifests.len());
    for manifest in manifests.iter_mut() {
        let mut moved = 0;
        for chunk in &mut manifest.chunks {
            // `chunk_ids` has one id per chunk in this order, and `ask_keepers`
            // answers for every id it is given, so neither lookup can miss.
            moved += take_moves(chunk, &reports[&chunk_ids[position]]);
            position += 1;
        }
        moved_per_manifest.push(moved);
    }
    Ok(moved_per_manifest)
}

/// What the keepers of each of `chunk_ids` that keep it say about it, the
/// first keeper first. An error only when some chunk has keepers and none of
/// them answered.
async fn ask_keepers(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    chunk_ids: &[[u8; 32]],
) -> Result<BTreeMap<[u8; 32], Vec<Vec<RegisteredPiece>>>, RegisterError> {
    let distinct_ids: BTreeSet<[u8; 32]> = chunk_ids.iter().copied().collect();
    // The ids each coordinator is asked about, by its key: the key, not the
    // URL, is what its answers are checked against.
    let mut asked_at: BTreeMap<[u8; 32], (&ListedCoordinator, Vec<[u8; 32]>)> = BTreeMap::new();
    for id in &distinct_ids {
        for keeper in chunk_keepers(id, coordinators) {
            let (_, ids) = asked_at
                .entry(keeper.key.0)
                .or_insert_with(|| (keeper, Vec::new()));
            ids.push(*id);
        }
    }
    let mut said: BTreeMap<([u8; 32], [u8; 32]), Vec<RegisteredPiece>> = BTreeMap::new();
    let mut answered: BTreeSet<[u8; 32]> = BTreeSet::new();
    let mut last_error = None;
    for (key, (keeper, ids)) in asked_at {
        // An answer that is not the keeper's counts as no answer, so
        // whoever answers at a keeper's URL cannot move pieces. A signed
        // "not kept" is the keeper's answer, and moves none.
        match locations_of_many_at(client, keeper, &ids).await {
            Ok(locations) => {
                answered.extend(&ids);
                said.extend(known_locations(key, &ids, locations));
            }
            Err(error) => last_error = Some(error),
        }
    }
    if let Some(error) = last_error {
        if distinct_ids.iter().any(|id| !answered.contains(id)) {
            return Err(error);
        }
    }
    let mut reports = BTreeMap::new();
    for id in distinct_ids {
        let in_keeper_order = chunk_keepers(&id, coordinators)
            .into_iter()
            .filter_map(|keeper| said.remove(&(keeper.key.0, id)))
            .collect();
        reports.insert(id, in_keeper_order);
    }
    Ok(reports)
}

/// The chunks among `ids` that the coordinator with the key `key` keeps,
/// with where it says their pieces are; `locations` has its answer for each
/// of `ids`, in order. A chunk it signed "not kept" for has no pieces to
/// take, but still counts as answered by the caller.
fn known_locations(
    key: [u8; 32],
    ids: &[[u8; 32]],
    locations: Vec<ChunkLocations>,
) -> impl Iterator<Item = (([u8; 32], [u8; 32]), Vec<RegisteredPiece>)> {
    ids.iter()
        .zip(locations)
        .filter_map(move |(id, locations)| Some(((key, *id), locations.pieces?)))
}

/// Moves each piece of `chunk` to where the first of `reports` that moved
/// it says, and returns how many moved.
fn take_moves(chunk: &mut ChunkRecord, reports: &[Vec<RegisteredPiece>]) -> usize {
    let mut moved = 0;
    for (position, piece) in chunk.pieces.iter_mut().enumerate() {
        let new_location = reports
            .iter()
            .filter_map(|report| report.get(position))
            .find(|located| located.id == piece.id && located.node != piece.node);
        if let Some(located) = new_location {
            piece.node = located.node;
            moved += 1;
        }
    }
    moved
}

/// What `keeper` says about the chunk `id`: where its pieces are, or
/// `pieces: None` when it doesn't keep the chunk. Either is an answer only
/// when signed with the key the list gives for `keeper`; anything else, a
/// plain `404` included, is an error, as if it had not answered.
pub async fn locations_at(
    client: &NodeClient,
    keeper: &ListedCoordinator,
    id: &[u8; 32],
) -> Result<ChunkLocations, RegisterError> {
    let url = format!("{}{}", keeper.url.trim_end_matches('/'), chunk_path(id));
    let response = client.http().get(url).send().await?;
    if !response.status().is_success() {
        return Err(RegisterError::Refused(response.status()));
    }
    let answer: Signed<ChunkLocations> = serde_json::from_slice(&response.bytes().await?)
        .map_err(|_| RegisterError::UnexpectedAnswer)?;
    check_locations(&answer, &keeper.key, id)?;
    Ok(answer.body)
}

/// What `keeper` says about each of `ids`, in order, as [`locations_at`] does
/// for one. Asks in as many requests as the cap per request takes. One answer
/// that is unsigned, not signed by the key the list gives for `keeper`, or
/// missing for a chunk asked, is an error for them all.
pub async fn locations_of_many_at(
    client: &NodeClient,
    keeper: &ListedCoordinator,
    ids: &[[u8; 32]],
) -> Result<Vec<ChunkLocations>, RegisterError> {
    let url = format!(
        "{}{CHUNK_LOCATIONS_ROUTE}",
        keeper.url.trim_end_matches('/')
    );
    let mut locations = Vec::with_capacity(ids.len());
    for batch in ids.chunks(MAX_CHUNKS_PER_REQUEST) {
        let request = LocateChunks {
            chunks: batch.iter().map(hex::encode).collect(),
        };
        // Strings always serialize.
        let body = serde_json::to_vec(&request).expect("a lookup serializes");
        let response = client
            .http()
            .post(&url)
            .header(CONTENT_TYPE, "application/json")
            .body(body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(RegisterError::Refused(response.status()));
        }
        let answer: LocateChunksResponse = serde_json::from_slice(&response.bytes().await?)
            .map_err(|_| RegisterError::UnexpectedAnswer)?;
        // Every chunk asked needs a signed answer of its own: one the
        // coordinator left out is not one it signed "not kept" for.
        if answer.locations.len() != batch.len() {
            return Err(RegisterError::UnexpectedAnswer);
        }
        for (id, signed) in batch.iter().zip(answer.locations) {
            check_locations(&signed, &keeper.key, id)?;
            locations.push(signed.body);
        }
    }
    Ok(locations)
}
