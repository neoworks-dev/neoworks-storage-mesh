//! Leases over real nodes: a file that is renewed stays, one that is not
//! expires, and nodes refuse leases longer than they grant.
//!
//! These tests wait for leases to run out on the real clock. Lease ends are
//! whole seconds, so a lease of `n` seconds lasts between `n - 1` and `n`
//! seconds; the waits below allow for that. On a busy machine the work around
//! a lease can take seconds, so the tests wait for what they check, or run
//! again when the work took longer than the lease can show anything for.

mod test_nodes;

use std::time::{Duration, Instant};

use mesh_client::erasure::{RebuildError, TOTAL_PIECES};
use mesh_client::{DownloadError, Manifest, NodeClient, NodeList, RenewReport, UploadError, renew};
use mesh_node::NodeSettings;
use test_nodes::{download_bytes, node_list, random_file, start_nodes, store_on};

/// Nodes that sweep often, so expired pieces leave the disk within a test.
fn quickly_sweeping() -> NodeSettings {
    NodeSettings {
        sweep_interval: Duration::from_millis(100),
        ..NodeSettings::default()
    }
}

/// About three chunks of bytes.
fn sample_file() -> Vec<u8> {
    random_file(3_000_000, 2)
}

#[tokio::test]
async fn an_unrenewed_file_expires_and_leaves_the_disk() {
    let nodes = start_nodes(quickly_sweeping()).await;
    let list = node_list(&nodes);
    let manifest = store_on(&list, &sample_file(), Duration::from_secs(1))
        .await
        .unwrap();

    // The lease ends within a second and the nodes sweep every 100 ms, but a
    // fixed wait that covers this overruns on a busy machine, where a node's
    // sweep can be delayed by seconds. So wait for the disks to empty, with a
    // deadline that only a sweep that never deletes would reach.
    let deadline = Instant::now() + Duration::from_secs(30);
    while nodes.iter().any(|node| !node.piece_files().is_empty()) {
        assert!(
            Instant::now() < deadline,
            "pieces were still on disk 30 seconds after their lease ended"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let result = download_bytes(&NodeClient::new().unwrap(), &list, &manifest).await;
    assert!(matches!(
        result,
        Err(DownloadError::Rebuild {
            source: RebuildError::TooFewPieces { found: 0, .. },
            ..
        })
    ));
}

/// How long the first lease of the renewal test lasts on its first attempt,
/// which is about three times what storing and renewing took in a debug
/// build on a machine under heavy load.
const FIRST_LEASE: Duration = Duration::from_secs(10);

/// How many times the renewal test tries to store and renew within the first
/// lease before it gives up on the machine being too slow. Each attempt
/// doubles the lease of the one before.
const ATTEMPTS: u32 = 4;

/// Stores `file` for `first_lease` and renews it for a minute. Returns `None`
/// when that took so long that a piece's first lease may have ended before
/// the renewal reached it: such an attempt says nothing about renewing, so it
/// is not counted as a failure.
async fn store_and_renew(
    client: &NodeClient,
    list: &NodeList,
    file: &[u8],
    first_lease: Duration,
) -> Option<(Manifest, RenewReport)> {
    let started = Instant::now();
    let manifest = store_on(list, file, first_lease).await.unwrap();
    let report = renew(client, list, &manifest, Duration::from_secs(60)).await;

    // Every piece was stored after `started`, so its lease lasts at least
    // until `started` plus the lease less the rounding of a second. Renewing
    // before then reached every piece while it was still held.
    if started.elapsed() + Duration::from_secs(1) >= first_lease {
        return None;
    }
    Some((manifest, report))
}

#[tokio::test]
async fn a_renewed_file_outlives_its_first_lease() {
    let nodes = start_nodes(quickly_sweeping()).await;
    let client = NodeClient::new().unwrap();
    let file = sample_file();
    let list = node_list(&nodes);
    // Storing three chunks takes seconds in a debug build, and much more
    // while other builds run, so a first lease of a fixed length is
    // sometimes over before the renewal. Such an attempt is run again with
    // twice the lease.
    let mut stored = None;
    let mut first_lease = FIRST_LEASE;
    for _ in 0..ATTEMPTS {
        stored = store_and_renew(&client, &list, &file, first_lease).await;
        if stored.is_some() {
            break;
        }
        first_lease *= 2;
    }
    let Some((manifest, report)) = stored else {
        panic!("storing and renewing never fit in the first lease in {ATTEMPTS} attempts");
    };
    // Past the first lease, whose end is at most `first_lease` after storing:
    // without the renewal every piece would be gone.
    tokio::time::sleep(first_lease + Duration::from_secs(1)).await;

    assert_eq!(report.renewed, manifest.chunks.len() * TOTAL_PIECES);
    assert!(report.not_renewed.is_empty());
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
}

#[tokio::test]
async fn renewing_reports_the_pieces_of_a_node_that_is_down() {
    let nodes = start_nodes(NodeSettings::default()).await;
    let list = node_list(&nodes);
    let manifest = store_on(&list, &sample_file(), Duration::from_secs(60))
        .await
        .unwrap();
    let chunks = manifest.chunks.len();

    nodes[3].stop();
    let report = renew(
        &NodeClient::new().unwrap(),
        &list,
        &manifest,
        Duration::from_secs(120),
    )
    .await;

    assert_eq!(report.renewed, chunks * (TOTAL_PIECES - 1));
    assert_eq!(report.not_renewed.len(), chunks);
    assert!(
        report
            .not_renewed
            .iter()
            .all(|piece| piece.node == nodes[3].id)
    );
}

#[tokio::test]
async fn renewing_skips_the_pieces_of_a_node_missing_from_the_list() {
    let nodes = start_nodes(NodeSettings::default()).await;
    let mut list = node_list(&nodes);
    let manifest = store_on(&list, &sample_file(), Duration::from_secs(60))
        .await
        .unwrap();
    let chunks = manifest.chunks.len();

    list.nodes.retain(|node| node.id != nodes[2].id);
    let report = renew(
        &NodeClient::new().unwrap(),
        &list,
        &manifest,
        Duration::from_secs(120),
    )
    .await;

    assert_eq!(report.renewed, chunks * (TOTAL_PIECES - 1));
    assert!(
        report
            .not_renewed
            .iter()
            .all(|piece| piece.node == nodes[2].id)
    );
}

#[tokio::test]
async fn nodes_refuse_leases_longer_than_they_grant() {
    let settings = NodeSettings {
        max_lease: Duration::from_secs(60),
        ..NodeSettings::default()
    };
    let nodes = start_nodes(settings).await;

    let result = store_on(&node_list(&nodes), b"photo", Duration::from_secs(61)).await;

    // Every node refuses, so no piece finds a node.
    assert!(matches!(
        result,
        Err(UploadError::NotEnoughNodes {
            chunk: 0,
            placed: 0,
            ..
        })
    ));
}
