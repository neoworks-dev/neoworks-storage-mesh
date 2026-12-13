//! Storing a file: cut it into chunks, seal them, cut each into pieces and put
//! each piece on a node.

use std::collections::{BTreeMap, HashMap};
use std::pin::pin;
use std::time::Duration;

use futures::StreamExt;
use futures::future::join_all;
use mesh_core::PieceId;
use mesh_core::layout::{MAX_PIECES, MIN_DATA_PIECES};
use mesh_core::protocol::MAX_PIECE_BYTES;
use tokio::io::AsyncRead;

use crate::chunking::{FileStart, MAX_CHUNK_BYTES, chunker, read_start};
use crate::encryption::{ChunkKey, DedupKey, SEAL_OVERHEAD, seal};
use crate::erasure::cut;
use crate::manifest::{ChunkRecord, Manifest};
use crate::node_client::NodeClient;
use crate::node_list::NodeList;
use crate::placement::{Spread, store_pieces};

// Every piece must fit what nodes accept. A piece is the sealed chunk's share
// for one data piece, rounded up to an even length, no chunk is larger than
// `MAX_CHUNK_BYTES`, and no layout has fewer than `MIN_DATA_PIECES`.
const _: () =
    assert!((MAX_CHUNK_BYTES + SEAL_OVERHEAD).div_ceil(MIN_DATA_PIECES) < MAX_PIECE_BYTES);

/// Why a file was not stored.
#[derive(Debug, thiserror::Error)]
pub enum UploadError {
    #[error("reading the file: {0}")]
    Read(#[from] std::io::Error),
    #[error("chunk {chunk}: only {placed} of {needed} pieces found a node that takes them")]
    NotEnoughNodes {
        chunk: u32,
        placed: usize,
        needed: usize,
    },
}

/// Stores the file `reader` yields on nodes chosen from `list` for `lease`,
/// in the default layout of 4 + 2 pieces, and returns the manifest that gets
/// it back. [`upload_spread`] stores with another layout.
///
/// The file is read one chunk at a time, so it never has to fit in memory.
/// Chunk keys come from `dedup_key`, so a chunk that is already in one of the
/// `earlier` manifests, or earlier in this file, is not stored again: the
/// new manifest names its pieces too. Nodes that grant leases renew them; on
/// nodes that require tokens they are moved into the client's tab there,
/// which a client with a [`TabPayer`](crate::tab_payer::TabPayer) opens when
/// it has none. Every other chunk's six pieces go to six nodes the placement
/// rules allow.
pub async fn upload(
    client: &NodeClient,
    list: &NodeList,
    dedup_key: &DedupKey,
    reader: impl AsyncRead + Unpin,
    lease: Duration,
    earlier: &[Manifest],
) -> Result<Manifest, UploadError> {
    let stored = Stored {
        client,
        list,
        lease,
        spread: Spread::DEFAULT,
    };
    upload_spread(&stored, dedup_key, reader, earlier).await
}

/// Where and how a file is stored: on which nodes, for how long, cut and
/// spread how.
pub struct Stored<'a> {
    pub client: &'a NodeClient,
    pub list: &'a NodeList,
    pub lease: Duration,
    pub spread: Spread,
}

/// Stores the file `reader` yields as `stored` says, like [`upload`] does
/// with the default layout.
///
/// A chunk already stored under another layout, in an `earlier` manifest,
/// keeps that layout: it is already on nodes, and storing it again would pay
/// twice for the same bytes.
pub async fn upload_spread(
    stored: &Stored<'_>,
    dedup_key: &DedupKey,
    reader: impl AsyncRead + Unpin,
    earlier: &[Manifest],
) -> Result<Manifest, UploadError> {
    let mut file = FileInProgress {
        stored,
        dedup_key,
        earlier: earlier
            .iter()
            .flat_map(|manifest| &manifest.chunks)
            .map(|chunk| (chunk.key.clone(), chunk.clone()))
            .collect(),
        in_this_file: HashMap::new(),
        manifest: Manifest {
            size: 0,
            chunks: Vec::new(),
        },
    };
    let mut reader = reader;
    let start = match read_start(&mut reader).await? {
        FileStart::Whole(bytes) if bytes.is_empty() => return Ok(file.manifest),
        FileStart::Whole(bytes) => {
            file.add(bytes).await?;
            return Ok(file.manifest);
        }
        FileStart::Larger(start) => start,
    };
    let mut chunker = chunker(start, reader);
    let mut file_chunks = pin!(chunker.as_stream());
    while let Some(chunk) = file_chunks.next().await {
        file.add(chunk.map_err(std::io::Error::from)?.data).await?;
    }
    Ok(file.manifest)
}

/// A file being stored: the chunks stored so far, and every chunk that can
/// be reused instead of stored again.
struct FileInProgress<'a, 'b> {
    stored: &'a Stored<'b>,
    dedup_key: &'a DedupKey,
    /// The chunks of the earlier manifests.
    earlier: HashMap<ChunkKey, ChunkRecord>,
    /// The chunks the manifest holds so far.
    in_this_file: HashMap<ChunkKey, ChunkRecord>,
    manifest: Manifest,
}

impl FileInProgress<'_, '_> {
    /// Stores the next chunk of the file, or renews it when it is known.
    async fn add(&mut self, plaintext: Vec<u8>) -> Result<(), UploadError> {
        let Stored {
            client,
            list,
            lease,
            ..
        } = *self.stored;
        // Chunks are at least 1 MiB except the last, so a u32 index covers
        // files up to four petabytes.
        let index =
            u32::try_from(self.manifest.chunks.len()).expect("files stay below four petabytes");
        let key = self.dedup_key.chunk_key(&plaintext);
        // A chunk that came earlier in this file was stored or kept a moment
        // ago, with the full lease. Keeping it again would be free on a node
        // that grants leases, but on one that requires tokens it moves the
        // piece into the tab, and so pays for it a second time.
        let record = if let Some(record) = self.in_this_file.get(&key) {
            record.clone()
        } else {
            match self.earlier.get(&key) {
                Some(record) if renew_all(client, list, record, lease).await => record.clone(),
                _ => store_chunk(self.stored, key, index, &plaintext).await?,
            }
        };
        self.in_this_file.insert(record.key.clone(), record.clone());
        self.manifest.chunks.push(record);
        self.manifest.size += plaintext.len() as u64;
        Ok(())
    }
}

/// Seals chunk `index` under `key`, cuts it in the layout `stored` asks for
/// and stores its pieces.
async fn store_chunk(
    stored: &Stored<'_>,
    key: ChunkKey,
    index: u32,
    plaintext: &[u8],
) -> Result<ChunkRecord, UploadError> {
    let layout = stored.spread.layout;
    let sealed = seal(&key, plaintext);
    let plain_len = u32::try_from(plaintext.len()).expect("a chunk is at most 8 MiB");
    let sealed_len = u32::try_from(sealed.len()).expect("a sealed chunk is just over 8 MiB");
    let placed = store_pieces(
        stored.client,
        stored.list,
        &cut(&sealed, layout),
        &[],
        &[],
        stored.spread.limits(),
        stored.lease,
    )
    .await;
    let placed_count = placed.iter().filter(|piece| piece.is_some()).count();
    // A chunk with a piece missing from the start would have one loss less to
    // spare, so the upload fails instead.
    let Some(pieces) = placed.into_iter().collect::<Option<Vec<_>>>() else {
        return Err(UploadError::NotEnoughNodes {
            chunk: index,
            placed: placed_count,
            needed: layout.total(),
        });
    };
    Ok(ChunkRecord {
        key,
        plain_len,
        sealed_len,
        layout,
        // More regions than pieces spread no further, and `MAX_PIECES` fits
        // a byte.
        regions: stored.spread.regions.min(MAX_PIECES) as u8,
        pieces,
    })
}

/// Keeps every piece of an already stored chunk for `lease`, and whether all
/// of them still were there to keep. A chunk missing a piece, or with a piece
/// on a node `list` no longer has, is stored again instead, rather than
/// starting the new file with a loss.
///
/// Each node gets its pieces of the chunk in one go: it renews their leases,
/// or, when it requires tokens, moves them into the client's tab there. See
/// [`NodeClient::keep_pieces`].
async fn renew_all(
    client: &NodeClient,
    list: &NodeList,
    record: &ChunkRecord,
    lease: Duration,
) -> bool {
    let piece_len = record.layout.piece_len(record.sealed_len as usize) as u64;
    let mut pieces_by_url: BTreeMap<&str, Vec<(PieceId, u64)>> = BTreeMap::new();
    for piece in &record.pieces {
        let Some(url) = list.url_of(&piece.node) else {
            return false;
        };
        pieces_by_url
            .entry(url)
            .or_default()
            .push((piece.id, piece_len));
    }
    let keeps = pieces_by_url
        .iter()
        .map(|(url, pieces)| client.keep_pieces(url, pieces, lease));
    let answers = join_all(keeps).await;
    answers
        .iter()
        .zip(pieces_by_url.values())
        .all(|(answer, pieces)| {
            matches!(answer, Ok(lease_ends)
                if lease_ends.len() == pieces.len() && lease_ends.iter().all(Option::is_some))
        })
}
