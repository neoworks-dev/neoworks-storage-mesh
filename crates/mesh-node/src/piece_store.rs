//! The pieces a node holds and how long it holds them.
//!
//! The bytes live either in the node's data directory
//! ([`crate::piece_directory`]) or in an S3-compatible bucket
//! ([`crate::bucket`]), one object per piece named by its id. Either way the
//! leases stay in the data directory:
//!
//! ```text
//! <data>/leases.sqlite3   when each piece's lease ends, and its length
//! ```
//!
//! The lease table decides what the node holds: a piece whose lease has ended
//! is gone to every request, even before a sweep deletes its bytes. Since
//! only the table is local, a node keeping pieces in a bucket can be moved to
//! another machine with its data directory and take the bucket over. The
//! node never looks inside a piece; to it, every piece is noise of some
//! length.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::path::Path;
use std::sync::{Mutex as StdMutex, PoisonError};

use futures::StreamExt;
use mesh_core::PieceId;
use mesh_core::merkle::{self, GROUP_SEGMENTS, MerkleHash, SEGMENT_BYTES, SegmentProof};
use tokio::sync::Mutex;

use crate::bucket::{Bucket, BucketError};
use crate::lease_table::LeaseTable;
use crate::piece_directory::PieceDirectory;

/// How many pieces a renewal looks for at once. A batch names up to
/// `MAX_BATCH_PIECES` pieces, and a bucket answers each look-up with a
/// request: one after another a batch would take minutes, all at once it
/// would open thousands of connections. Thirty-two overlap the round trips
/// well enough and stay a small share of what a bucket accepts.
pub const MAX_CONCURRENT_PIECE_CHECKS: usize = 32;

/// Pieces and their leases.
pub struct PieceStore {
    bytes: PieceBytes,
    /// One lock orders every change to a piece's bytes and lease. Without it,
    /// a sweep could delete the bytes of a piece that an upload renewed a
    /// moment before, losing a piece whose lease the node had just confirmed.
    leases: Mutex<LeaseTable>,
    /// The pieces whose bytes a `put` is writing now, and how many puts are
    /// writing each. The sweep leaves their leases alone. Only a `put` adds
    /// to this, and only while holding the lease lock.
    writing: StdMutex<BTreeMap<PieceId, usize>>,
}

/// A piece marked as being written; the mark ends when this is dropped, also
/// when the upload is abandoned halfway.
struct WriteInProgress<'a> {
    writing: &'a StdMutex<BTreeMap<PieceId, usize>>,
    id: PieceId,
}

impl<'a> WriteInProgress<'a> {
    fn begin(writing: &'a StdMutex<BTreeMap<PieceId, usize>>, id: PieceId) -> Self {
        *lock_ignoring_poison(writing).entry(id).or_insert(0) += 1;
        WriteInProgress { writing, id }
    }
}

impl Drop for WriteInProgress<'_> {
    fn drop(&mut self) {
        let mut writing = lock_ignoring_poison(self.writing);
        let Some(count) = writing.get_mut(&self.id) else {
            return;
        };
        *count -= 1;
        if *count == 0 {
            writing.remove(&self.id);
        }
    }
}

/// Locks `mutex` even if a thread panicked while holding it. The map behind
/// it is updated in single steps, so it is never left half-changed.
fn lock_ignoring_poison<T>(mutex: &StdMutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Where a store keeps the pieces' bytes.
enum PieceBytes {
    Directory(PieceDirectory),
    Bucket(Bucket),
}

/// Why a store operation failed.
#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("the bytes do not hash to the piece id")]
    WrongId,
    #[error("piece file: {0}")]
    Io(#[from] io::Error),
    #[error("bucket: {0}")]
    Bucket(#[from] BucketError),
    #[error("lease table: {0}")]
    Leases(#[from] rusqlite::Error),
    #[error("the bucket's copy of the piece is not as long as recorded")]
    WrongLength,
}

/// What a store answers to a storage challenge.
#[derive(Debug, PartialEq, Eq)]
pub enum ChallengeAnswer {
    /// The node does not hold the piece.
    NotHeld,
    /// The piece has no segment `index`; it has `segment_count` of them.
    NoSegment { index: u32, segment_count: u32 },
    /// One proof per segment asked for, in the order asked.
    Proofs(Vec<SegmentProof>),
}

/// What the lease table recorded about a piece kept in a bucket.
struct PieceShape {
    len: u64,
    group_hashes: Vec<MerkleHash>,
}

/// The bytes in one group of [`GROUP_SEGMENTS`] segments.
const GROUP_BYTES: usize = GROUP_SEGMENTS * SEGMENT_BYTES;

impl PieceStore {
    /// Opens the store in `directory`, keeping pieces as files there,
    /// creating what is missing and deleting uploads that a previous run left
    /// unfinished and piece files that have no lease.
    pub async fn open(directory: impl AsRef<Path>) -> Result<Self, StoreError> {
        let directory = directory.as_ref();
        let pieces = PieceDirectory::open(directory).await?;
        let store = Self::with_bytes(directory, PieceBytes::Directory(pieces))?;
        store.remove_unleased_files().await?;
        Ok(store)
    }

    /// Opens the store with its leases in `directory` and its pieces in
    /// `bucket`.
    pub async fn open_with_bucket(
        directory: impl AsRef<Path>,
        bucket: Bucket,
    ) -> Result<Self, StoreError> {
        let directory = directory.as_ref();
        tokio::fs::create_dir_all(directory).await?;
        Self::with_bytes(directory, PieceBytes::Bucket(bucket))
    }

    fn with_bytes(directory: &Path, bytes: PieceBytes) -> Result<Self, StoreError> {
        let leases = LeaseTable::open(&directory.join("leases.sqlite3"))?;
        Ok(PieceStore {
            bytes,
            leases: Mutex::new(leases),
            writing: StdMutex::new(BTreeMap::new()),
        })
    }

    /// Deletes the piece files that no lease row points at.
    ///
    /// A `put` writes the lease before the bytes and a sweep removes the
    /// bytes before the lease, so a running node never leaves such a file.
    /// One can still be there from before that was so, or after the lease
    /// table was lost or restored from an older copy. The node holds no
    /// piece without a lease, so the file only takes space. Running this at
    /// open, before any request, means no upload can be between its lease
    /// and its bytes.
    ///
    /// A bucket is not scanned: listing millions of objects takes thousands
    /// of requests, and the order above keeps it free of such objects.
    async fn remove_unleased_files(&self) -> Result<(), StoreError> {
        let PieceBytes::Directory(directory) = &self.bytes else {
            return Ok(());
        };
        let leases = self.leases.lock().await;
        let mut unleased = Vec::new();
        for id in directory.ids().await? {
            if leases.expires_at(&id)?.is_none() {
                unleased.push(id);
            }
        }
        directory.remove(&unleased).await?;
        Ok(())
    }

    /// The pieces whose bytes a `put` is writing now.
    fn being_written(&self) -> BTreeSet<PieceId> {
        lock_ignoring_poison(&self.writing)
            .keys()
            .copied()
            .collect()
    }

    /// Stores `bytes` as the piece `id` until at least `expires_at`, and
    /// returns when its lease ends.
    ///
    /// Storing a piece the node already has only extends its lease: the id is
    /// the hash of the bytes, so the bytes are the same.
    pub async fn put(
        &self,
        id: &PieceId,
        bytes: &[u8],
        expires_at: u64,
    ) -> Result<u64, StoreError> {
        // Without this check a client could store any bytes under any id, and
        // other clients would fetch garbage under a name they trust.
        if PieceId::of(bytes) != *id {
            return Err(StoreError::WrongId);
        }
        // The lease is written before the bytes. If the node stops in
        // between, the lease points at missing bytes, which read as "not
        // held" and which the sweep cleans up; the other order would leave
        // bytes no lease ever deletes. `_writing` keeps the sweep from
        // deleting the lease until the bytes are down; see `begin_put`.
        let (lease_end, _writing) = self.begin_put(id, bytes, expires_at).await?;
        // The bytes are written without the lock, so a slow upload to a
        // bucket holds up no other request.
        if !self.contains(id).await? {
            self.write(id, bytes).await?;
        }
        Ok(lease_end)
    }

    /// Writes the lease of the piece `id` and its recorded shape, and marks
    /// the piece as being written until the returned guard is dropped.
    /// Returns when the lease ends.
    ///
    /// The mark is what keeps a piece file from outliving its lease. A
    /// lease may end before the bytes are written, if `expires_at` is
    /// short and the upload slow. A sweep in that gap would find the lease
    /// ended, delete bytes that are not there yet, and remove the lease;
    /// the write would then finish and leave a file nothing points at. The
    /// sweep skips marked pieces instead, so the lease outlives the write
    /// and the next sweep deletes both. Marking happens under the lease
    /// lock, which the sweep holds throughout, so a sweep either ran before
    /// the lease was written or sees the mark.
    async fn begin_put(
        &self,
        id: &PieceId,
        bytes: &[u8],
        expires_at: u64,
    ) -> Result<(u64, WriteInProgress<'_>), StoreError> {
        let group_hashes = match &self.bytes {
            PieceBytes::Bucket(_) => Some(merkle::group_hashes(bytes)),
            PieceBytes::Directory(_) => None,
        };
        let leases = self.leases.lock().await;
        let writing = WriteInProgress::begin(&self.writing, *id);
        let lease_end = leases.extend(id, expires_at)?;
        leases.record_len(id, bytes.len() as u64)?;
        if let Some(group_hashes) = &group_hashes {
            leases.record_group_hashes(id, group_hashes)?;
        }
        Ok((lease_end, writing))
    }

    /// Makes the lease of `id` end no sooner than `expires_at`, and returns
    /// when it ends. `None` when the node does not hold the piece at `now`.
    pub async fn renew(
        &self,
        id: &PieceId,
        expires_at: u64,
        now: u64,
    ) -> Result<Option<u64>, StoreError> {
        let renewed = self.renew_many(&[*id], expires_at, now).await?;
        Ok(renewed.into_iter().next().flatten())
    }

    /// Renews every piece in `ids` like [`renew`](Self::renew) and returns,
    /// for each in the order given, when its lease ends or `None` when the
    /// node does not hold it. A piece that is not held does not stop the
    /// others.
    pub async fn renew_many(
        &self,
        ids: &[PieceId],
        expires_at: u64,
        now: u64,
    ) -> Result<Vec<Option<u64>>, StoreError> {
        let confirmed = self.held_with_bytes(ids, now).await?;
        let mut lease_ends = Vec::with_capacity(ids.len());
        for id in ids {
            if !confirmed.contains(id) {
                lease_ends.push(None);
                continue;
            }
            lease_ends.push(self.extend_held(id, expires_at, now).await?);
        }
        Ok(lease_ends)
    }

    /// The pieces among `ids` that the node holds at `now` and whose bytes
    /// are there.
    ///
    /// A lease alone does not make a renewal true: the renewal tells the
    /// client the node can return the piece until the new end, and a disk
    /// can lose a file and a bucket an object. The look-ups run
    /// [`MAX_CONCURRENT_PIECE_CHECKS`] at a time and without the lease lock,
    /// so a slow bucket holds up no upload. The lease may end during them;
    /// [`extend_held`](Self::extend_held) looks at it once more under the
    /// lock.
    pub async fn held_with_bytes(
        &self,
        ids: &[PieceId],
        now: u64,
    ) -> Result<BTreeSet<PieceId>, StoreError> {
        // Each piece is looked up once however often a request names it, so
        // a batch of one id repeated thousands of times costs one request.
        let mut leased = BTreeSet::new();
        {
            let leases = self.leases.lock().await;
            for id in ids {
                if leases.expires_at(id)?.is_some_and(|end| end > now) {
                    leased.insert(*id);
                }
            }
        }
        let mut checks = futures::stream::iter(leased)
            .map(|id| async move { self.contains(&id).await.map(|there| (id, there)) })
            .buffer_unordered(MAX_CONCURRENT_PIECE_CHECKS);
        let mut present = BTreeSet::new();
        while let Some(check) = checks.next().await {
            let (id, there) = check?;
            if there {
                present.insert(id);
            }
        }
        Ok(present)
    }

    /// Makes the lease of `id` end no sooner than `expires_at` and returns
    /// when it ends, or `None` when the node does not hold the piece at
    /// `now`. It does not look for the bytes: callers confirm them first, as
    /// [`held_with_bytes`](Self::held_with_bytes) does.
    pub async fn extend_held(
        &self,
        id: &PieceId,
        expires_at: u64,
        now: u64,
    ) -> Result<Option<u64>, StoreError> {
        let leases = self.leases.lock().await;
        // A lease that has ended is not revived, since its bytes may be gone
        // already. A sweep between the caller's look-up and this point
        // deleted the bytes and the lease row together under this lock, so
        // it shows here as no lease and nothing is extended.
        if !leases.expires_at(id)?.is_some_and(|end| end > now) {
            return Ok(None);
        }
        Ok(Some(leases.extend(id, expires_at)?))
    }

    /// The bytes of the piece `id`, or `None` when the node does not hold it
    /// at `now`.
    pub async fn get(&self, id: &PieceId, now: u64) -> Result<Option<Vec<u8>>, StoreError> {
        if !self.is_held(id, now).await? {
            return Ok(None);
        }
        match &self.bytes {
            PieceBytes::Directory(directory) => Ok(directory.read(id).await?),
            PieceBytes::Bucket(bucket) => Ok(bucket.get(&id.to_string()).await?),
        }
    }

    /// Proves that the node holds segments `indices` of the piece `id` at
    /// `now`, with one proof per index, in the order asked.
    ///
    /// A directory reads the whole piece, which a local disk does quickly. A
    /// bucket reads only the 64 KiB group of each segment asked for, and
    /// takes the rest of each proof from the group hashes recorded when the
    /// piece was stored, so a challenge costs a few ranged reads rather than
    /// a download of up to 9 MiB.
    pub async fn prove(
        &self,
        id: &PieceId,
        indices: &[u32],
        now: u64,
    ) -> Result<ChallengeAnswer, StoreError> {
        if !self.is_held(id, now).await? {
            return Ok(ChallengeAnswer::NotHeld);
        }
        let ranged = match &self.bytes {
            PieceBytes::Bucket(bucket) => {
                self.recorded_shape(id).await?.map(|shape| (bucket, shape))
            }
            PieceBytes::Directory(_) => None,
        };
        if let Some((bucket, shape)) = ranged {
            return prove_from_groups(bucket, id, &shape, indices).await;
        }
        // Pieces in a bucket stored before group hashes were recorded are
        // read whole, as pieces in a directory are.
        let Some(piece) = self.get(id, now).await? else {
            return Ok(ChallengeAnswer::NotHeld);
        };
        Ok(prove_from_piece(&piece, indices))
    }

    /// The recorded length and group hashes of `id`, when both are recorded.
    async fn recorded_shape(&self, id: &PieceId) -> Result<Option<PieceShape>, StoreError> {
        let leases = self.leases.lock().await;
        let Some(len) = leases.len_of(id)? else {
            return Ok(None);
        };
        let shape = leases
            .group_hashes_of(id)?
            .map(|group_hashes| PieceShape { len, group_hashes });
        Ok(shape)
    }

    /// The length of the piece `id`, or `None` when the node does not hold it
    /// at `now`.
    pub async fn len_of(&self, id: &PieceId, now: u64) -> Result<Option<u64>, StoreError> {
        if !self.is_held(id, now).await? {
            return Ok(None);
        }
        match &self.bytes {
            PieceBytes::Directory(directory) => Ok(directory.len_of(id).await?),
            PieceBytes::Bucket(bucket) => {
                // The recorded length saves a request to the bucket; pieces
                // stored before lengths were recorded ask the bucket.
                if let Some(len) = self.leases.lock().await.len_of(id)? {
                    return Ok(Some(len));
                }
                Ok(bucket.len_of(&id.to_string()).await?)
            }
        }
    }

    /// Deletes every piece whose lease ended at or before `now`, and returns
    /// how many there were.
    pub async fn remove_ended(&self, now: u64) -> Result<usize, StoreError> {
        let leases = self.leases.lock().await;
        let mut ended = leases.ended(now)?;
        // A piece whose bytes are still being written is left for the next
        // sweep; see `begin_put`.
        let being_written = self.being_written();
        ended.retain(|id| !being_written.contains(id));
        match &self.bytes {
            PieceBytes::Directory(directory) => directory.remove(&ended).await?,
            // A busy node ends thousands of leases a day; deleting them in
            // batches of a thousand keeps that to a few requests.
            PieceBytes::Bucket(bucket) => {
                let keys: Vec<String> = ended.iter().map(PieceId::to_string).collect();
                bucket.delete_many(&keys).await?;
            }
        }
        for id in &ended {
            leases.remove(id)?;
        }
        Ok(ended.len())
    }

    /// The bytes all pieces take together. Pieces whose lease ended but which
    /// the sweep has not deleted yet count, since they still take space.
    ///
    /// A directory is counted file by file, so uploads in progress are left
    /// out. A bucket is counted from the lengths in the lease table, since
    /// listing a bucket of millions of objects takes thousands of requests.
    pub async fn stored_bytes(&self) -> Result<u64, StoreError> {
        match &self.bytes {
            PieceBytes::Directory(directory) => Ok(directory.stored_bytes().await?),
            PieceBytes::Bucket(_) => Ok(self.leases.lock().await.total_len()?),
        }
    }

    /// Whether the lease of `id` still runs at `now`.
    async fn is_held(&self, id: &PieceId, now: u64) -> Result<bool, StoreError> {
        let lease_end = self.leases.lock().await.expires_at(id)?;
        Ok(lease_end.is_some_and(|end| end > now))
    }

    /// Whether the bytes of `id` are there.
    async fn contains(&self, id: &PieceId) -> Result<bool, StoreError> {
        match &self.bytes {
            PieceBytes::Directory(directory) => Ok(directory.contains(id).await?),
            PieceBytes::Bucket(bucket) => Ok(bucket.len_of(&id.to_string()).await?.is_some()),
        }
    }

    async fn write(&self, id: &PieceId, bytes: &[u8]) -> Result<(), StoreError> {
        match &self.bytes {
            PieceBytes::Directory(directory) => Ok(directory.write(id, bytes).await?),
            PieceBytes::Bucket(bucket) => Ok(bucket.put(&id.to_string(), bytes).await?),
        }
    }
}

/// The answer to a challenge for `indices` of the whole `piece`.
fn prove_from_piece(piece: &[u8], indices: &[u32]) -> ChallengeAnswer {
    let mut proofs = Vec::with_capacity(indices.len());
    for &index in indices {
        let Some(proof) = merkle::prove(piece, index) else {
            let segment_count = merkle::segment_count(piece.len());
            return ChallengeAnswer::NoSegment {
                index,
                segment_count,
            };
        };
        proofs.push(proof);
    }
    ChallengeAnswer::Proofs(proofs)
}

/// The answer to a challenge for `indices` of the piece `id` of `shape` in
/// `bucket`, reading only the groups the indices fall in.
async fn prove_from_groups(
    bucket: &Bucket,
    id: &PieceId,
    shape: &PieceShape,
    indices: &[u32],
) -> Result<ChallengeAnswer, StoreError> {
    let segment_count = merkle::segment_count(shape.len as usize);
    if let Some(&index) = indices.iter().find(|&&index| index >= segment_count) {
        return Ok(ChallengeAnswer::NoSegment {
            index,
            segment_count,
        });
    }
    let Some(groups) = read_groups(bucket, id, shape.len, indices).await? else {
        return Ok(ChallengeAnswer::NotHeld);
    };
    let mut proofs = Vec::with_capacity(indices.len());
    for &index in indices {
        // `read_groups` read the group of every index, so this is there.
        let group = &groups[&(index as usize / GROUP_SEGMENTS)];
        // A group of another length than the recorded one means the bucket
        // holds other bytes than were stored; no proof would lead to the
        // root, so the node reports its own fault instead.
        let proof = merkle::prove_in_group(&shape.group_hashes, segment_count, group, index)
            .ok_or(StoreError::WrongLength)?;
        proofs.push(proof);
    }
    Ok(ChallengeAnswer::Proofs(proofs))
}

/// The bytes of each group `indices` fall in, by group number, one ranged
/// read each, from the object `id` of `len` bytes. `None` when the bucket
/// has no such object.
async fn read_groups(
    bucket: &Bucket,
    id: &PieceId,
    len: u64,
    indices: &[u32],
) -> Result<Option<BTreeMap<usize, Vec<u8>>>, BucketError> {
    let group_numbers: BTreeSet<usize> = indices
        .iter()
        .map(|&index| index as usize / GROUP_SEGMENTS)
        .collect();
    let key = id.to_string();
    let mut groups = BTreeMap::new();
    for group_number in group_numbers {
        let start = (group_number * GROUP_BYTES) as u64;
        // Asking exactly for the bytes there are, since a bucket refuses a
        // range that starts at the end of an empty object.
        let group_len = len.saturating_sub(start).min(GROUP_BYTES as u64);
        let Some(bytes) = bucket.get_range(&key, start, group_len).await? else {
            return Ok(None);
        };
        groups.insert(group_number, bytes);
    }
    Ok(Some(groups))
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn store() -> (tempfile::TempDir, PieceStore) {
        let directory = tempfile::tempdir().unwrap();
        let store = PieceStore::open(directory.path()).await.unwrap();
        (directory, store)
    }

    #[tokio::test]
    async fn stores_and_returns_a_piece_while_its_lease_lasts() {
        let (_directory, store) = store().await;
        let bytes = b"some encrypted piece".to_vec();
        let id = PieceId::of(&bytes);

        assert_eq!(store.put(&id, &bytes, 1_000).await.unwrap(), 1_000);

        assert_eq!(store.get(&id, 999).await.unwrap(), Some(bytes));
        assert_eq!(store.get(&id, 1_000).await.unwrap(), None);
    }

    #[tokio::test]
    async fn refuses_bytes_that_do_not_match_the_id() {
        let (_directory, store) = store().await;
        let id = PieceId::of(b"the real piece");

        let result = store.put(&id, b"something else", 1_000).await;

        assert!(matches!(result, Err(StoreError::WrongId)));
        assert_eq!(store.get(&id, 0).await.unwrap(), None);
    }

    #[tokio::test]
    async fn renewing_extends_but_never_shortens() {
        let (_directory, store) = store().await;
        let bytes = b"piece".to_vec();
        let id = PieceId::of(&bytes);
        store.put(&id, &bytes, 1_000).await.unwrap();

        assert_eq!(store.renew(&id, 2_000, 500).await.unwrap(), Some(2_000));
        assert_eq!(store.renew(&id, 1_500, 600).await.unwrap(), Some(2_000));
        assert_eq!(store.get(&id, 1_999).await.unwrap(), Some(bytes));
    }

    #[tokio::test]
    async fn an_ended_or_unknown_lease_is_not_renewed() {
        let (_directory, store) = store().await;
        let bytes = b"piece".to_vec();
        let id = PieceId::of(&bytes);
        store.put(&id, &bytes, 1_000).await.unwrap();

        assert_eq!(store.renew(&id, 5_000, 1_000).await.unwrap(), None);
        let unknown = PieceId::of(b"never stored");
        assert_eq!(store.renew(&unknown, 5_000, 0).await.unwrap(), None);
    }

    #[tokio::test]
    async fn a_piece_whose_file_is_lost_is_not_renewed() {
        let (directory, store) = store().await;
        let bytes = b"piece".to_vec();
        let id = PieceId::of(&bytes);
        store.put(&id, &bytes, 1_000).await.unwrap();
        std::fs::remove_file(directory.path().join("pieces").join(id.to_string())).unwrap();

        assert_eq!(store.renew(&id, 5_000, 0).await.unwrap(), None);
    }

    #[tokio::test]
    async fn removing_ended_pieces_deletes_their_files() {
        let (directory, store) = store().await;
        let short = b"short-lived".to_vec();
        let long = b"long-lived".to_vec();
        store.put(&PieceId::of(&short), &short, 100).await.unwrap();
        store.put(&PieceId::of(&long), &long, 200).await.unwrap();

        assert_eq!(store.remove_ended(150).await.unwrap(), 1);

        let files = std::fs::read_dir(directory.path().join("pieces"))
            .unwrap()
            .count();
        assert_eq!(files, 1);
        assert_eq!(
            store.get(&PieceId::of(&long), 150).await.unwrap(),
            Some(long)
        );
    }

    fn piece_files(directory: &tempfile::TempDir) -> usize {
        std::fs::read_dir(directory.path().join("pieces"))
            .unwrap()
            .count()
    }

    #[tokio::test]
    async fn a_sweep_between_the_lease_and_the_bytes_leaves_no_file_behind() {
        let (directory, store) = store().await;
        let bytes = b"slow piece".to_vec();
        let id = PieceId::of(&bytes);

        // The lease is written and has ended by the time of the sweep, but
        // the bytes are not down yet.
        let (_, writing) = store.begin_put(&id, &bytes, 100).await.unwrap();
        assert_eq!(store.remove_ended(150).await.unwrap(), 0);
        store.write(&id, &bytes).await.unwrap();
        drop(writing);

        assert_eq!(store.remove_ended(150).await.unwrap(), 1);
        assert_eq!(piece_files(&directory), 0);
    }

    #[tokio::test]
    async fn an_abandoned_upload_does_not_stop_the_sweep_for_good() {
        let (_directory, store) = store().await;
        let bytes = b"abandoned piece".to_vec();
        let id = PieceId::of(&bytes);

        let (_, writing) = store.begin_put(&id, &bytes, 100).await.unwrap();
        drop(writing);

        assert_eq!(store.remove_ended(150).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn a_lease_without_bytes_after_a_crash_is_swept() {
        let (directory, store) = store().await;
        let bytes = b"piece".to_vec();
        let id = PieceId::of(&bytes);
        // The node stops after the lease and before the bytes.
        store.begin_put(&id, &bytes, 100).await.unwrap();
        drop(store);

        let store = PieceStore::open(directory.path()).await.unwrap();

        assert_eq!(store.get(&id, 50).await.unwrap(), None);
        assert_eq!(store.remove_ended(150).await.unwrap(), 1);
    }

    #[tokio::test]
    async fn opening_deletes_piece_files_without_a_lease() {
        let (directory, store) = store().await;
        let kept = b"leased piece".to_vec();
        let orphan = b"orphaned piece".to_vec();
        let orphan_id = PieceId::of(&orphan);
        store.put(&PieceId::of(&kept), &kept, 1_000).await.unwrap();
        store.put(&orphan_id, &orphan, 1_000).await.unwrap();
        drop(store);
        // The lease table loses the lease, as when it is restored from an
        // older copy.
        let leases = LeaseTable::open(&directory.path().join("leases.sqlite3")).unwrap();
        leases.remove(&orphan_id).unwrap();
        drop(leases);

        let store = PieceStore::open(directory.path()).await.unwrap();

        assert_eq!(piece_files(&directory), 1);
        assert_eq!(store.get(&PieceId::of(&kept), 0).await.unwrap(), Some(kept));
        assert_eq!(store.stored_bytes().await.unwrap(), 12);
    }

    #[tokio::test]
    async fn opening_deletes_unfinished_uploads_and_keeps_pieces() {
        let (directory, store) = store().await;
        let bytes = b"piece".to_vec();
        let id = PieceId::of(&bytes);
        store.put(&id, &bytes, 1_000).await.unwrap();
        drop(store);
        let pieces_directory = directory.path().join("pieces");
        let partial_path = pieces_directory.join(format!("{id}.0.partial"));
        std::fs::write(&partial_path, b"half a pie").unwrap();

        let store = PieceStore::open(directory.path()).await.unwrap();

        assert!(!partial_path.exists());
        assert_eq!(store.get(&id, 0).await.unwrap(), Some(bytes));
    }
}
