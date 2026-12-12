//! A real node served over iroh: its key is its endpoint id, a piece is stored
//! and fetched directly and through a relay, and the existing HTTP client
//! reaches it through a local bridge without a line changed.

use std::net::Ipv4Addr;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Bytes;
use http_body_util::Full;
use hyper::{Method, Request, StatusCode};
use iroh::endpoint::presets;
use iroh::test_utils::run_relay_server;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, RelayMap, RelayMode, RelayUrl, SecretKey};
use mesh_client::NodeClient;
use mesh_core::PieceId;
use mesh_core::protocol::{NodeIdentity, piece_path};
use mesh_node::{NodeData, NodeSettings};
use mesh_transport::{ALPN, NodeConnection, bridge_to_node, node_id_of, secret_key_of, serve};
use tempfile::TempDir;

/// How an endpoint may be reached.
enum Reach<'a> {
    /// Only through its loopback address, with no relay.
    Directly,
    /// Only through the relay, the way a node behind a router that blocks
    /// hole punching is.
    ThroughRelay(&'a RelayMap),
    /// Through its loopback address or the relay, like a node whose router
    /// lets hole punching work.
    EitherWay(&'a RelayMap),
}

/// An endpoint with `secret_key` that listens as `reach` says.
async fn endpoint(secret_key: SecretKey, reach: Reach<'_>) -> Endpoint {
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key)
        .alpns(vec![ALPN.to_vec()]);
    // The local relay's certificate is self-signed.
    let builder = builder.ca_tls_config(CaTlsConfig::insecure_skip_verify());
    let builder = match reach {
        Reach::Directly => builder.relay_mode(RelayMode::Disabled),
        Reach::ThroughRelay(relays) => builder.relay_mode(RelayMode::Custom(relays.clone())),
        Reach::EitherWay(relays) => builder.relay_mode(RelayMode::Custom(relays.clone())),
    };
    let builder = builder.clear_ip_transports();
    // The relay is the only path when there is no socket for direct packets.
    let builder = match reach {
        Reach::ThroughRelay(_) => builder,
        Reach::Directly | Reach::EitherWay(_) => {
            builder.bind_addr((Ipv4Addr::LOCALHOST, 0)).unwrap()
        }
    };
    builder.bind().await.unwrap()
}

/// A node with its own data, served over iroh on its own key.
struct RunningNode {
    endpoint: Endpoint,
    identity: NodeIdentity,
    _directory: TempDir,
}

/// Starts a node whose endpoint is made from its node key file.
async fn start_node(reach: Reach<'_>) -> RunningNode {
    let directory = tempfile::tempdir().unwrap();
    let data = NodeData::open(directory.path()).await.unwrap();
    let identity = data.identity();
    let endpoint = endpoint(secret_key_of(&data.key), reach).await;
    let router = mesh_node::router(
        Arc::new(data.pieces),
        Arc::new(data.pointers),
        Arc::new(data.tabs),
        Arc::new(data.mailboxes),
        data.key,
        &NodeSettings::default(),
    );
    tokio::spawn(serve(endpoint.clone(), router));
    RunningNode {
        endpoint,
        identity,
        _directory: directory,
    }
}

/// A client endpoint with a key of its own that listens as `reach` says.
async fn start_client(reach: Reach<'_>) -> Endpoint {
    endpoint(SecretKey::generate(), reach).await
}

/// The address of `node` that only names its relay.
fn address_through(node: &RunningNode, relay_url: &RelayUrl) -> EndpointAddr {
    EndpointAddr::new(node.endpoint.id()).with_relay_url(relay_url.clone())
}

/// Bytes that differ from piece to piece.
fn piece_bytes(len: usize) -> Vec<u8> {
    (0..len)
        .map(|index| (index as u8).wrapping_mul(31))
        .collect()
}

/// Stores `bytes` on the node behind `connection` and returns what fetching
/// them back answers.
async fn store_and_fetch(connection: &NodeConnection, bytes: &[u8]) -> Bytes {
    let piece_id = PieceId::of(bytes);
    let path = piece_path(&piece_id);

    let store = Request::builder()
        .method(Method::PUT)
        .uri(format!("{path}?lease_seconds=60"))
        .body(Full::new(Bytes::copy_from_slice(bytes)))
        .unwrap();
    let stored = connection.send(store).await.unwrap();
    assert_eq!(stored.status(), StatusCode::CREATED);

    let fetch = Request::builder()
        .uri(path)
        .body(Full::new(Bytes::new()))
        .unwrap();
    let fetched = connection.send(fetch).await.unwrap();
    assert_eq!(fetched.status(), StatusCode::OK);
    fetched.into_body()
}

/// Whether `connection` has a direct path selected for its data.
fn sends_directly(connection: &NodeConnection) -> bool {
    connection
        .connection()
        .paths()
        .iter()
        .any(|path| path.is_selected() && path.is_ip())
}

#[tokio::test]
async fn the_node_key_is_the_endpoint_id() {
    let node = start_node(Reach::Directly).await;

    let endpoint_id = node.endpoint.id();

    assert_eq!(endpoint_id.as_bytes(), &node.identity.public_key);
    assert_eq!(node_id_of(&endpoint_id), node.identity.node_id);
}

#[tokio::test]
async fn a_piece_is_stored_and_fetched_over_a_direct_connection() {
    let node = start_node(Reach::Directly).await;
    let client = start_client(Reach::Directly).await;
    let connection = NodeConnection::connect(&client, node.endpoint.addr())
        .await
        .unwrap();
    let bytes = piece_bytes(100_000);

    let fetched = store_and_fetch(&connection, &bytes).await;

    assert_eq!(fetched.as_ref(), bytes.as_slice());
    assert!(sends_directly(&connection));
}

#[tokio::test]
async fn a_piece_is_stored_and_fetched_through_a_relay() {
    let (relays, relay_url, _relay) = run_relay_server().await.unwrap();
    let node = start_node(Reach::ThroughRelay(&relays)).await;
    let client = start_client(Reach::ThroughRelay(&relays)).await;
    node.endpoint.online().await;
    let connection = NodeConnection::connect(&client, address_through(&node, &relay_url))
        .await
        .unwrap();
    let bytes = piece_bytes(100_000);

    let fetched = store_and_fetch(&connection, &bytes).await;

    assert_eq!(fetched.as_ref(), bytes.as_slice());
    assert!(!sends_directly(&connection));
}

#[tokio::test]
async fn a_connection_started_at_the_relay_moves_to_a_direct_path() {
    let (relays, relay_url, _relay) = run_relay_server().await.unwrap();
    let node = start_node(Reach::EitherWay(&relays)).await;
    let client = start_client(Reach::EitherWay(&relays)).await;
    node.endpoint.online().await;
    // The client is given the relay only, as it would learn from a node list.
    let connection = NodeConnection::connect(&client, address_through(&node, &relay_url))
        .await
        .unwrap();

    let moved = tokio::time::timeout(Duration::from_secs(10), async {
        while !sends_directly(&connection) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await;

    assert!(moved.is_ok(), "the connection never found a direct path");
    store_and_fetch(&connection, &piece_bytes(1_000)).await;
}

#[tokio::test]
async fn a_node_with_another_key_at_the_same_address_is_refused() {
    let node = start_node(Reach::Directly).await;
    let client = start_client(Reach::Directly).await;
    let someone_else = SecretKey::generate().public();
    let node_address = node.endpoint.addr();
    let node_socket = node_address.ip_addrs().next().unwrap();
    let wrong_address = EndpointAddr::new(someone_else).with_ip_addr(*node_socket);

    let result = tokio::time::timeout(
        Duration::from_secs(10),
        NodeConnection::connect(&client, wrong_address),
    )
    .await;

    assert!(matches!(result, Ok(Err(_))));
}

#[tokio::test]
async fn the_existing_client_reaches_a_node_through_the_bridge() {
    let node = start_node(Reach::Directly).await;
    let client = start_client(Reach::Directly).await;
    let connection = NodeConnection::connect(&client, node.endpoint.addr())
        .await
        .unwrap();
    let bridge = bridge_to_node(connection.connection().clone())
        .await
        .unwrap();
    let node_url = format!("http://{bridge}");
    let node_client = NodeClient::new().unwrap();
    let bytes = piece_bytes(50_000);
    let piece_id = PieceId::of(&bytes);

    node_client
        .put(&node_url, &piece_id, bytes.clone(), Duration::from_secs(60))
        .await
        .unwrap();
    let fetched = node_client.get(&node_url, &piece_id).await.unwrap();
    let identity = node_client.identity(&node_url).await.unwrap();

    assert_eq!(fetched, Some(bytes));
    assert_eq!(identity, node.identity);
}

/// What a node's rate limit on contact mailboxes needs from the transport: the
/// sender's IP address, which axum takes from the TCP connection. Over iroh
/// there is no such address, and a relayed peer has none the node can trust,
/// so the migration has to replace the limit. This pins down that the request
/// fails today rather than silently counting everyone as one sender.
#[tokio::test]
async fn contact_mailboxes_cannot_tell_senders_apart_over_iroh() {
    let node = start_node(Reach::Directly).await;
    let client = start_client(Reach::Directly).await;
    let connection = NodeConnection::connect(&client, node.endpoint.addr())
        .await
        .unwrap();
    let address = "00".repeat(32);
    let request = Request::builder()
        .method(Method::PUT)
        .uri(format!("/contact-mailboxes/{address}?week=1&nonce=1"))
        .body(Full::new(Bytes::from_static(b"hello")))
        .unwrap();

    let response = connection.send(request).await.unwrap();

    assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
}
