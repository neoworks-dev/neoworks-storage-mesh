//! A node keeping its pieces in an S3-compatible bucket, against a fake
//! store in this process.

mod fake_bucket;

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::Router;
use axum::routing::get;
use fake_bucket::FakeStore;
use mesh_core::PieceId;
use mesh_core::merkle::{self, GROUP_SEGMENTS, SEGMENT_BYTES};
use mesh_core::node_list::{ListedNode, NodeRecord, NodeSnapshot};
use mesh_core::pointer::SigningKey;
use mesh_core::prices::{NodeClass, PRICES_ROUTE, PriceTable};
use mesh_core::protocol::{
    BATCH_LEASE_ROUTE, BatchRenewRequest, BatchRenewResponse, ChallengeRequest, ChallengeResponse,
    NODE_LIST_ROUTE, NodeUsage, USAGE_ROUTE,
};
use mesh_core::signed::Signed;
use mesh_core::tabs::storage_cost;
use mesh_core::tokens::MONTH_SECONDS;
use mesh_node::{
    Bucket, ChallengeAnswer, MAX_CONCURRENT_PIECE_CHECKS, NodeData, NodeSettings, PieceStore,
    TabBook,
};
use reqwest::StatusCode;
use tempfile::TempDir;
use tokio::net::TcpListener;

/// Bytes that differ from piece to piece.
fn piece_bytes(len: usize, seed: u8) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(31).wrapping_add(seed))
        .collect()
}

#[tokio::test]
async fn a_bucket_keeps_objects_and_hands_back_ranges() {
    let store = FakeStore::start().await;
    let bucket = Bucket::new(store.settings("node-1")).unwrap();
    let bytes = piece_bytes(10_000, 1);

    bucket.put("abc", &bytes).await.unwrap();

    assert_eq!(bucket.get("abc").await.unwrap(), Some(bytes.clone()));
    assert_eq!(
        bucket.get_range("abc", 4_096, 100).await.unwrap(),
        Some(bytes[4_096..4_196].to_vec())
    );
    assert_eq!(bucket.len_of("abc").await.unwrap(), Some(10_000));
    assert_eq!(bucket.get("missing").await.unwrap(), None);
    assert_eq!(bucket.len_of("missing").await.unwrap(), None);
    bucket
        .delete_many(&["abc".to_string(), "missing".to_string()])
        .await
        .unwrap();
    assert_eq!(bucket.get("abc").await.unwrap(), None);
}

#[tokio::test]
async fn ended_pieces_leave_the_bucket_in_one_request() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let bucket = Bucket::new(store.settings("node-1")).unwrap();
    let pieces = PieceStore::open_with_bucket(directory.path(), bucket)
        .await
        .unwrap();
    let kept = piece_bytes(500, 0);
    pieces.put(&PieceId::of(&kept), &kept, 1_000).await.unwrap();
    for seed in 1..=3 {
        let bytes = piece_bytes(100, seed);
        pieces.put(&PieceId::of(&bytes), &bytes, 100).await.unwrap();
    }

    assert_eq!(pieces.remove_ended(200).await.unwrap(), 3);

    assert_eq!(store.object_count("node-1"), 1);
    assert_eq!(store.contents.lock().unwrap().batch_deletes, 1);
    assert_eq!(pieces.stored_bytes().await.unwrap(), 500);
    assert_eq!(
        pieces.get(&PieceId::of(&kept), 200).await.unwrap(),
        Some(kept)
    );
}

/// A piece store keeping pieces in the bucket `node-1` of `store`, with its
/// leases in `directory`.
async fn bucket_store(store: &FakeStore, directory: &TempDir) -> PieceStore {
    let bucket = Bucket::new(store.settings("node-1")).unwrap();
    PieceStore::open_with_bucket(directory.path(), bucket)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_sweep_during_a_slow_upload_leaves_no_object_without_a_lease() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = Arc::new(bucket_store(&store, &directory).await);
    let bytes = piece_bytes(500, 0);
    let id = PieceId::of(&bytes);
    let upload_stalled = store.hold_puts().await;
    let upload = tokio::spawn({
        let (pieces, bytes) = (pieces.clone(), bytes.clone());
        // The lease ends at 100, before the sweep below runs at 150.
        async move { pieces.put(&id, &bytes, 100).await }
    });
    store.put_arrived().await;

    // The sweep runs while the bucket has not stored the object yet.
    pieces.remove_ended(150).await.unwrap();
    drop(upload_stalled);
    upload.await.unwrap().unwrap();
    pieces.remove_ended(150).await.unwrap();

    assert_eq!(store.object_count("node-1"), 0);
    assert_eq!(pieces.stored_bytes().await.unwrap(), 0);
}

/// The object bytes `store` has sent so far.
fn bytes_sent(store: &FakeStore) -> usize {
    store.contents.lock().unwrap().bytes_sent
}

#[tokio::test]
async fn a_challenge_reads_only_the_groups_of_its_segments() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let bytes = piece_bytes(100 * SEGMENT_BYTES - 5, 3);
    let id = PieceId::of(&bytes);
    pieces.put(&id, &bytes, 1_000).await.unwrap();
    let before = bytes_sent(&store);

    // Segments 70 and 75 share group 4; segment 5 is in group 0.
    let answer = pieces.prove(&id, &[70, 5, 75], 0).await.unwrap();

    let expected = [70, 5, 75].map(|index| merkle::prove(&bytes, index).unwrap());
    assert_eq!(answer, ChallengeAnswer::Proofs(expected.to_vec()));
    assert_eq!(
        bytes_sent(&store) - before,
        2 * GROUP_SEGMENTS * SEGMENT_BYTES
    );
}

#[tokio::test]
async fn a_challenge_reads_a_short_last_group_and_an_empty_piece() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let short = piece_bytes(20 * SEGMENT_BYTES + 1, 4);
    let empty = Vec::new();
    pieces
        .put(&PieceId::of(&short), &short, 1_000)
        .await
        .unwrap();
    pieces
        .put(&PieceId::of(&empty), &empty, 1_000)
        .await
        .unwrap();

    let last = pieces.prove(&PieceId::of(&short), &[20], 0).await.unwrap();
    let only = pieces.prove(&PieceId::of(&empty), &[0], 0).await.unwrap();

    let expected = merkle::prove(&short, 20).unwrap();
    assert_eq!(last, ChallengeAnswer::Proofs(vec![expected]));
    let expected = merkle::prove(&empty, 0).unwrap();
    assert_eq!(only, ChallengeAnswer::Proofs(vec![expected]));
}

#[tokio::test]
async fn a_challenge_beyond_the_piece_or_its_lease_reads_nothing() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let bytes = piece_bytes(3 * SEGMENT_BYTES, 5);
    let id = PieceId::of(&bytes);
    pieces.put(&id, &bytes, 1_000).await.unwrap();
    let before = bytes_sent(&store);

    let beyond = pieces.prove(&id, &[0, 3], 0).await.unwrap();
    let ended = pieces.prove(&id, &[0], 1_000).await.unwrap();

    let no_segment = ChallengeAnswer::NoSegment {
        index: 3,
        segment_count: 3,
    };
    assert_eq!(beyond, no_segment);
    assert_eq!(ended, ChallengeAnswer::NotHeld);
    assert_eq!(bytes_sent(&store), before);
}

#[tokio::test]
async fn a_piece_without_group_hashes_is_proven_from_all_of_it() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let bytes = piece_bytes(40 * SEGMENT_BYTES, 6);
    let id = PieceId::of(&bytes);
    pieces.put(&id, &bytes, 1_000).await.unwrap();
    // As a node stored pieces before it recorded group hashes.
    rusqlite::Connection::open(directory.path().join("leases.sqlite3"))
        .unwrap()
        .execute("UPDATE lease SET group_hashes = NULL", [])
        .unwrap();
    let before = bytes_sent(&store);

    let answer = pieces.prove(&id, &[33], 0).await.unwrap();

    let expected = merkle::prove(&bytes, 33).unwrap();
    assert_eq!(answer, ChallengeAnswer::Proofs(vec![expected]));
    assert_eq!(bytes_sent(&store) - before, bytes.len());
}

/// A node keeping pieces in `bucket` of `store`, with its leases in
/// `directory`; it stops when the test ends.
async fn start_node(store: &FakeStore, bucket: &str, directory: &TempDir) -> String {
    let bucket = Bucket::new(store.settings(bucket)).unwrap();
    let data = NodeData::open_with_bucket(directory.path(), bucket)
        .await
        .unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(mesh_node::serve(listener, data, NodeSettings::default()));
    url
}

#[tokio::test]
async fn a_node_serves_pieces_from_its_bucket() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let url = start_node(&store, "node-1", &directory).await;
    let http = reqwest::Client::new();
    let bytes = piece_bytes(3 * SEGMENT_BYTES + 10, 7);
    let id = PieceId::of(&bytes);

    let stored = http
        .put(format!("{url}/pieces/{id}?lease_seconds=3600"))
        .body(bytes.clone())
        .send()
        .await
        .unwrap();

    assert!(stored.status().is_success());
    assert_eq!(store.object_count("node-1"), 1);
    // Nothing of the piece is in the data directory.
    assert!(!directory.path().join("pieces").exists());
    let fetched = reqwest::get(format!("{url}/pieces/{id}")).await.unwrap();
    assert_eq!(fetched.bytes().await.unwrap().to_vec(), bytes);
    let challenge = ChallengeRequest {
        segments: vec![0, 3],
    };
    let answer = http
        .post(format!("{url}/pieces/{id}/challenge"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&challenge).unwrap())
        .send()
        .await
        .unwrap();
    let answer: ChallengeResponse = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
    let root = merkle::root_of(&bytes);
    assert_eq!(answer.proofs.len(), 2);
    assert!(answer.proofs.iter().all(|proof| proof.leads_to(&root)));
    let usage = reqwest::get(format!("{url}{USAGE_ROUTE}")).await.unwrap();
    let usage: NodeUsage = serde_json::from_slice(&usage.bytes().await.unwrap()).unwrap();
    assert_eq!(usage.used_bytes, bytes.len() as u64);
}

#[tokio::test]
async fn a_new_node_process_takes_the_bucket_over() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let first = start_node(&store, "node-1", &directory).await;
    let bytes = piece_bytes(1_000, 9);
    let id = PieceId::of(&bytes);
    reqwest::Client::new()
        .put(format!("{first}/pieces/{id}?lease_seconds=3600"))
        .body(bytes.clone())
        .send()
        .await
        .unwrap();

    let second = start_node(&store, "node-1", &directory).await;

    let fetched = reqwest::get(format!("{second}/pieces/{id}")).await.unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    assert_eq!(fetched.bytes().await.unwrap().to_vec(), bytes);
}

/// Stores `count` small pieces in `pieces` until `expires_at` and returns
/// their ids.
async fn store_pieces(pieces: &PieceStore, count: u8, expires_at: u64) -> Vec<PieceId> {
    let mut ids = Vec::new();
    for seed in 0..count {
        let bytes = piece_bytes(100, seed);
        let id = PieceId::of(&bytes);
        pieces.put(&id, &bytes, expires_at).await.unwrap();
        ids.push(id);
    }
    ids
}

/// Deletes the object of `id` from the bucket `node-1` of `store`, as when
/// the bucket loses it.
fn lose_object(store: &FakeStore, id: &PieceId) {
    let key = ("node-1".to_string(), id.to_string());
    store.contents.lock().unwrap().objects.remove(&key);
}

#[tokio::test]
async fn a_renewal_fails_for_a_piece_the_bucket_lost() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let ids = store_pieces(&pieces, 3, 1_000).await;
    lose_object(&store, &ids[1]);

    assert_eq!(pieces.renew(&ids[1], 5_000, 0).await.unwrap(), None);
    assert_eq!(pieces.renew(&ids[0], 5_000, 0).await.unwrap(), Some(5_000));
    let unknown = PieceId::of(b"never stored");
    let batch = [ids[0], ids[1], unknown, ids[2]];
    let renewed = pieces.renew_many(&batch, 6_000, 0).await.unwrap();

    assert_eq!(renewed, vec![Some(6_000), None, None, Some(6_000)]);
    // The lost piece's lease was not extended past its first end.
    assert_eq!(pieces.len_of(&ids[1], 2_000).await.unwrap(), None);
    assert_eq!(pieces.len_of(&ids[2], 2_000).await.unwrap(), Some(100));
}

#[tokio::test]
async fn a_batch_renewal_asks_the_bucket_for_a_limited_number_of_pieces_at_once() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let pieces = bucket_store(&store, &directory).await;
    let ids = store_pieces(&pieces, 100, 1_000).await;
    // Requests that answer at once would never overlap; these take long
    // enough that every request the node may send is in flight together.
    store.slow_heads(Duration::from_millis(50));

    let renewed = pieces.renew_many(&ids, 5_000, 0).await.unwrap();

    assert!(renewed.iter().all(|lease_end| *lease_end == Some(5_000)));
    let most_at_once = store.contents.lock().unwrap().most_heads_at_once;
    assert!(most_at_once > 1, "the checks ran one after another");
    assert!(most_at_once <= MAX_CONCURRENT_PIECE_CHECKS);
}

#[tokio::test]
async fn a_batch_renewal_over_http_leaves_out_pieces_the_bucket_lost() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let url = start_node(&store, "node-1", &directory).await;
    let http = reqwest::Client::new();
    let mut ids = Vec::new();
    for seed in 0..2 {
        let bytes = piece_bytes(100, seed);
        let id = PieceId::of(&bytes);
        let stored = http
            .put(format!("{url}/pieces/{id}?lease_seconds=60"))
            .body(bytes)
            .send()
            .await
            .unwrap();
        assert!(stored.status().is_success());
        ids.push(id);
    }
    lose_object(&store, &ids[0]);

    let single = |id: PieceId| {
        http.post(format!("{url}/pieces/{id}/lease?lease_seconds=7200"))
            .send()
    };
    assert_eq!(
        single(ids[0]).await.unwrap().status(),
        StatusCode::NOT_FOUND
    );
    assert_eq!(single(ids[1]).await.unwrap().status(), StatusCode::OK);
    let batch = http
        .post(format!("{url}{BATCH_LEASE_ROUTE}?lease_seconds=7200"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&BatchRenewRequest { pieces: ids }).unwrap())
        .send()
        .await
        .unwrap();

    assert_eq!(batch.status(), StatusCode::OK);
    let batch: BatchRenewResponse = serde_json::from_slice(&batch.bytes().await.unwrap()).unwrap();
    assert_eq!(batch.lease_ends[0], None);
    assert!(batch.lease_ends[1].is_some());
}

/// Seconds since 1970, on the clock the node reads.
fn unix_seconds() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// A coordinator in this process that lists the node `node_id`, signed with
/// `node_key`, in the fastest class of the starting prices. Returns its URL
/// and the node's price there.
async fn start_coordinator_listing(
    node_key: &SigningKey,
    node_id: mesh_core::NodeId,
) -> (String, u64) {
    let now = unix_seconds();
    let record = NodeRecord {
        node_id,
        url: "http://127.0.0.1:1".into(),
        operator: "test".into(),
        network: "test".into(),
        region: "de".into(),
        capacity_bytes: 1 << 40,
        signed_at: now,
    };
    let listed = ListedNode {
        record: Signed::sign(node_key, record),
        uptime_permille: 1000,
        audit_pass_permille: None,
        bandwidth_bits_per_second: Some(2_000_000_000),
        used_bytes: None,
        takes_allowance: false,
        measured_network: None,
        measured_country: None,
        operator_id: None,
        down: false,
    };
    let coordinator_key = SigningKey::from_bytes(&[5; 32]);
    let snapshot = NodeSnapshot {
        published_at: now,
        nodes: vec![listed],
        daily_loss_per_million: None,
    };
    let prices = PriceTable::starting(now / 86_400);
    let price = prices.price_of(NodeClass::Fast).unwrap();
    let snapshot = serde_json::to_vec(&Signed::sign(&coordinator_key, snapshot)).unwrap();
    let prices = serde_json::to_vec(&Signed::sign(&coordinator_key, prices)).unwrap();
    let app = Router::new()
        .route(
            NODE_LIST_ROUTE,
            get(move || {
                let body = snapshot.clone();
                async move { body }
            }),
        )
        .route(
            PRICES_ROUTE,
            get(move || {
                let body = prices.clone();
                async move { body }
            }),
        );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, price)
}

#[tokio::test]
async fn moving_into_a_tab_charges_nothing_for_a_piece_the_bucket_lost() {
    let store = FakeStore::start().await;
    let directory = tempfile::tempdir().unwrap();
    let bucket = Bucket::new(store.settings("node-1")).unwrap();
    let data = NodeData::open_with_bucket(directory.path(), bucket)
        .await
        .unwrap();
    let (coordinator, price) = start_coordinator_listing(&data.key, data.identity().node_id).await;
    let tab = "0123456789abcdef0123456789abcdef";
    let now = unix_seconds();
    let balance = 1_000_000_000;
    data.tabs
        .pay(tab, balance, now + MONTH_SECONDS, now)
        .await
        .unwrap();
    // The lost piece is large, so that charging for it would stand out from
    // the cost of the small one.
    let lost = piece_bytes(1_000_000, 1);
    let kept = piece_bytes(500, 2);
    let (lost_id, kept_id) = (PieceId::of(&lost), PieceId::of(&kept));
    data.pieces.put(&lost_id, &lost, now + 100).await.unwrap();
    data.pieces.put(&kept_id, &kept, now + 100).await.unwrap();
    lose_object(&store, &lost_id);
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let settings = NodeSettings {
        require_tokens: Some(coordinator),
        ..NodeSettings::default()
    };
    tokio::spawn(mesh_node::serve(listener, data, settings));

    let moved = reqwest::Client::new()
        .post(format!("{url}/tabs/{tab}/pieces"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&BatchRenewRequest {
                pieces: vec![lost_id, kept_id],
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();

    assert_eq!(moved.status(), StatusCode::OK);
    let moved: BatchRenewResponse = serde_json::from_slice(&moved.bytes().await.unwrap()).unwrap();
    assert_eq!(moved.lease_ends[0], None);
    assert!(moved.lease_ends[1].is_some_and(|lease_end| lease_end > now + 100));
    // Paying nothing into the open tab shows what is left in it.
    let tabs = TabBook::open(directory.path()).unwrap();
    let left = tabs.pay(tab, 0, now + MONTH_SECONDS, now).await.unwrap();
    let spent = balance - left.balance_microtokens;
    let kept_cost = storage_cost(kept.len() as u64, price, MONTH_SECONDS);
    assert!(
        0 < spent && spent <= kept_cost,
        "the tab was charged {spent}"
    );
}
