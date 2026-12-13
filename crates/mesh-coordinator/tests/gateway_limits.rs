//! A client that uses up its share of the gateway is refused with
//! `429 Too Many Requests` and told when to come back.

use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::gateway::gateway_piece_path;
use mesh_core::{NodeId, PieceId};
use reqwest::StatusCode;
use tempfile::TempDir;
use tokio::net::TcpListener;

/// A coordinator with no nodes, whose gateway answers `requests_per_minute`
/// requests and `bytes_per_minute` bytes per client address.
async fn start_coordinator(requests_per_minute: u32, bytes_per_minute: u64) -> (TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let settings = CoordinatorSettings {
        gateway_requests_per_minute: requests_per_minute,
        gateway_bytes_per_minute: bytes_per_minute,
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    (directory, url)
}

/// The URL of a piece on a node that is not listed, which the gateway
/// answers with `404` without reaching anyone.
fn unlisted_piece_url(coordinator: &str, piece: &[u8]) -> String {
    let node = NodeId::of(&[9; 32]);
    format!(
        "{coordinator}{}",
        gateway_piece_path(&node, &PieceId::of(piece))
    )
}

#[tokio::test]
async fn requests_past_the_limit_are_refused_with_a_wait() {
    let (_directory, coordinator) = start_coordinator(3, u64::MAX).await;
    let http = reqwest::Client::new();
    let url = unlisted_piece_url(&coordinator, b"piece");

    let mut statuses = Vec::new();
    for _ in 0..4 {
        statuses.push(http.get(&url).send().await.unwrap().status());
    }
    let refused = http.get(&url).send().await.unwrap();

    assert_eq!(statuses[..3], [StatusCode::NOT_FOUND; 3]);
    assert_eq!(statuses[3], StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let wait: u64 = refused.headers()["retry-after"]
        .to_str()
        .unwrap()
        .parse()
        .unwrap();
    assert!((1..=60).contains(&wait), "waits {wait} seconds");
}

#[tokio::test]
async fn a_refusal_can_be_read_by_a_page_of_any_origin() {
    let (_directory, coordinator) = start_coordinator(1, u64::MAX).await;
    let http = reqwest::Client::new();
    let url = unlisted_piece_url(&coordinator, b"piece");
    http.get(&url).send().await.unwrap();

    let refused = http.get(&url).send().await.unwrap();

    assert_eq!(refused.status(), StatusCode::TOO_MANY_REQUESTS);
    let headers = refused.headers();
    assert_eq!(headers["access-control-allow-origin"], "*");
    assert_eq!(headers["access-control-expose-headers"], "retry-after");
}

#[tokio::test]
async fn bytes_sent_to_the_gateway_count_against_the_limit() {
    let (_directory, coordinator) = start_coordinator(1000, 1_000).await;
    let http = reqwest::Client::new();
    let bytes = vec![7u8; 600];
    let url = unlisted_piece_url(&coordinator, &bytes);

    let mut statuses = Vec::new();
    for _ in 0..3 {
        let response = http.put(&url).body(bytes.clone()).send().await.unwrap();
        statuses.push(response.status());
    }

    // Each upload is answered, since the node is unlisted, but after two
    // the 1,000 bytes are used up.
    assert_eq!(statuses[..2], [StatusCode::NOT_FOUND; 2]);
    assert_eq!(statuses[2], StatusCode::TOO_MANY_REQUESTS);
}

#[tokio::test]
async fn a_body_longer_than_a_piece_is_refused() {
    let (_directory, coordinator) = start_coordinator(1000, u64::MAX).await;
    let bytes = vec![7u8; mesh_core::protocol::MAX_PIECE_BYTES + 1];
    let url = unlisted_piece_url(&coordinator, &bytes);

    let response = reqwest::Client::new()
        .put(&url)
        .body(bytes)
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn the_limit_covers_the_gateway_and_nothing_else() {
    let (_directory, coordinator) = start_coordinator(1, u64::MAX).await;
    let http = reqwest::Client::new();
    let url = unlisted_piece_url(&coordinator, b"piece");
    http.get(&url).send().await.unwrap();

    let gateway = http.get(&url).send().await.unwrap();
    let prices = http
        .get(format!("{coordinator}/prices"))
        .send()
        .await
        .unwrap();

    assert_eq!(gateway.status(), StatusCode::TOO_MANY_REQUESTS);
    assert_ne!(prices.status(), StatusCode::TOO_MANY_REQUESTS);
}
