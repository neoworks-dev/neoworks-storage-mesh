//! Storing commits in the mesh, fetching the ones a device lacks, and moving
//! each device's head pointer.
//!
//! A commit is stored as one object, encrypted and erasure-coded like a file.
//! Each device has its own signed pointer per collection, whose target is the
//! reference to its newest commit, sealed under the collection's message key
//! so nodes cannot read it. To sync, a device reads another device's pointer
//! and walks back from that head until it reaches commits it already has,
//! like `git fetch`. Where a coordinator's repair moved a commit's pieces is
//! asked before each fetch, since the commit itself can't say.

use std::time::Duration;

use mesh_core::node_list::CoordinatorList;
use mesh_core::pointer::{Pointer, PointerError, SigningKey};

use crate::chunk_registration::take_new_locations;
use crate::download::{DownloadError, download};
use crate::encryption::{DedupKey, MessageKey, open_message, seal_message};
use crate::manifest::Manifest;
use crate::node_client::NodeClient;
use crate::node_list::NodeList;
use crate::pointers::{ReadPointerError, WritePointerError, read_pointer, write_pointer};
use crate::upload::{UploadError, upload};
use crate::version_graph::{Commit, CommitId, CommitRef, Graph};

/// A commit that could not be fetched.
#[derive(Debug, thiserror::Error)]
pub enum FetchCommitError {
    #[error("downloading commit {id:?}: {source}")]
    Download { id: CommitId, source: DownloadError },
    #[error("commit {0:?} came back as other bytes")]
    WrongBytes(CommitId),
    #[error("commit {0:?} is not a commit this client understands")]
    Malformed(CommitId),
}

/// A head that could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadHeadError {
    #[error("{0}")]
    Pointer(#[from] ReadPointerError),
    #[error("the head pointer does not open with the collection's key")]
    Unreadable,
}

/// A head that could not be moved.
#[derive(Debug, thiserror::Error)]
pub enum PublishHeadError {
    #[error("{0}")]
    TooLarge(#[from] PointerError),
    #[error("{0}")]
    Write(#[from] WritePointerError),
}

/// Stores `commit` as an object and returns how to find it.
///
/// The id is the hash of the exact bytes stored, so whoever fetches the
/// commit checks those bytes, not a re-serialization that could differ.
pub async fn store_commit(
    client: &NodeClient,
    list: &NodeList,
    dedup_key: &DedupKey,
    commit: &Commit,
    lease: Duration,
) -> Result<CommitRef, UploadError> {
    // A commit is plain strings, numbers and JSON values, which always
    // serialize.
    let bytes = serde_json::to_vec(commit).expect("a commit serializes");
    let manifest = upload(client, list, dedup_key, bytes.as_slice(), lease, &[]).await?;
    Ok(CommitRef {
        id: CommitId::of(&bytes),
        manifest,
    })
}

/// Fetches the commit `reference` names from nodes in `list` and checks it is
/// that commit.
pub async fn fetch_commit(
    client: &NodeClient,
    list: &NodeList,
    reference: &CommitRef,
) -> Result<Commit, FetchCommitError> {
    let id = reference.id;
    let mut bytes = Vec::new();
    download(client, list, &reference.manifest, &mut bytes)
        .await
        .map_err(|source| FetchCommitError::Download { id, source })?;
    if CommitId::of(&bytes) != id {
        return Err(FetchCommitError::WrongBytes(id));
    }
    serde_json::from_slice(&bytes).map_err(|_| FetchCommitError::Malformed(id))
}

/// Fetches every commit `head` follows that `graph` lacks, adds them, and
/// returns how many there were.
///
/// With `coordinators`, each commit's chunks are looked up there before
/// downloading, since repair may have moved their pieces off the nodes the
/// commit's reference names. A commit can't be changed to name the new nodes,
/// so what the coordinators said is kept in `graph` ([`Graph::keep_moved`]).
/// Without that, a commit whose chunk lost more pieces than its parity could
/// not be read again, and with it the history before it.
pub async fn fetch_new(
    client: &NodeClient,
    list: &NodeList,
    coordinators: Option<&CoordinatorList>,
    graph: &mut Graph,
    head: &CommitRef,
) -> Result<usize, FetchCommitError> {
    let mut fetched = 0;
    let mut wanted = vec![head.clone()];
    while let Some(mut reference) = wanted.pop() {
        if graph.contains(&reference.id) {
            continue;
        }
        let moved = moved_manifest(client, coordinators, &reference).await;
        if let Some(manifest) = &moved {
            reference.manifest = manifest.clone();
        }
        let commit = fetch_commit(client, list, &reference).await?;
        wanted.extend(commit.parents.iter().cloned());
        graph.insert(reference.id, commit);
        if let Some(manifest) = moved {
            graph.keep_moved(reference.id, manifest);
        }
        fetched += 1;
    }
    Ok(fetched)
}

/// The manifest of the commit `reference` names with the pieces the
/// coordinators on `coordinators` moved in repair, or `None` when none moved.
///
/// Coordinators that can't be reached count as none moved: fetching must work
/// while they are offline, from the nodes the reference names.
pub async fn moved_manifest(
    client: &NodeClient,
    coordinators: Option<&CoordinatorList>,
    reference: &CommitRef,
) -> Option<Manifest> {
    let coordinators = coordinators?;
    let mut manifest = reference.manifest.clone();
    match take_new_locations(client, coordinators, &mut manifest).await {
        Ok(moved) if moved > 0 => Some(manifest),
        _ => None,
    }
}

/// Moves the head pointer of `device_key` to `head` at `version`.
pub async fn publish_head(
    client: &NodeClient,
    list: &NodeList,
    device_key: &SigningKey,
    message_key: &MessageKey,
    head: &CommitRef,
    version: u64,
    lease: Duration,
) -> Result<usize, PublishHeadError> {
    // A reference is a manifest and an id, which always serialize.
    let reference = serde_json::to_vec(head).expect("a commit reference serializes");
    let target = seal_message(message_key, &reference);
    let pointer = Pointer::sign(device_key, version, target)?;
    Ok(write_pointer(client, list, &pointer, lease).await?)
}

/// The head another device published under `device`, its public key, and
/// the pointer's version.
pub async fn read_head(
    client: &NodeClient,
    list: &NodeList,
    device: &[u8; 32],
    message_key: &MessageKey,
    last_seen: Option<u64>,
) -> Result<(CommitRef, u64), ReadHeadError> {
    let read = read_pointer(client, list, device, last_seen).await?;
    let reference =
        open_message(message_key, &read.pointer.target).map_err(|_| ReadHeadError::Unreadable)?;
    let head = serde_json::from_slice(&reference).map_err(|_| ReadHeadError::Unreadable)?;
    Ok((head, read.pointer.version))
}
