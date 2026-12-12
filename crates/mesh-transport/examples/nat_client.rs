//! Measures a connection from a client to a node it knows only by endpoint id
//! and relay: how long connecting and the first request take, how long until
//! a direct path replaces the relay, and how long a 1 MiB piece takes to store
//! and fetch on whichever path ends up in use.
//!
//! `cargo run --example nat_client -- <endpoint id> <relay url>`

use std::time::{Duration, Instant};

use anyhow::Context;
use axum::body::Bytes;
use http_body_util::Full;
use hyper::{Method, Request};
use iroh::endpoint::presets;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMap, RelayMode, RelayUrl, SecretKey};
use mesh_core::PieceId;
use mesh_core::protocol::piece_path;
use mesh_transport::{ALPN, NodeConnection};

/// The bytes in the piece that is timed.
const PIECE_BYTES: usize = 1024 * 1024;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `RUST_LOG=iroh=debug` shows what iroh does to find a direct path.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut arguments = std::env::args().skip(1);
    let usage = "usage: nat_client <endpoint id> <relay url>";
    let node_id: EndpointId = arguments.next().context(usage)?.parse()?;
    let relay_url: RelayUrl = arguments.next().context(usage)?.parse()?;

    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Custom(RelayMap::from(relay_url.clone())))
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .bind()
        .await?;
    endpoint.online().await;

    let started = Instant::now();
    let address = EndpointAddr::new(node_id).with_relay_url(relay_url);
    let connection = NodeConnection::connect(&endpoint, address).await?;
    println!("connected in {:?}", started.elapsed());

    let identity = Request::builder()
        .uri("/identity")
        .body(Full::new(Bytes::new()))?;
    let request_started = Instant::now();
    let answer = connection.send(identity).await?;
    println!(
        "first request, GET /identity: {} in {:?}, over {}",
        answer.status(),
        request_started.elapsed(),
        selected_path(&connection)
    );

    if wait_for_direct_path(&connection).await {
        println!("direct path {:?} after connecting", started.elapsed());
    } else {
        println!("no direct path {:?} after connecting", started.elapsed());
    }
    println!("paths: {}", describe_paths(&connection));

    let bytes: Vec<u8> = (0..PIECE_BYTES).map(|index| (index * 7) as u8).collect();
    // The first transfer on a connection starts slow while QUIC finds how much
    // the path carries, so a few are timed.
    for _ in 0..3 {
        let (store_time, fetch_time) = store_and_fetch(&connection, &bytes).await?;
        println!(
            "1 MiB piece: store {store_time:?}, fetch {fetch_time:?}, over {}",
            selected_path(&connection)
        );
    }
    endpoint.close().await;
    Ok(())
}

/// How long storing `bytes` and fetching them back take.
async fn store_and_fetch(
    connection: &NodeConnection,
    bytes: &[u8],
) -> anyhow::Result<(Duration, Duration)> {
    // A new id each time, so a repeat is not answered from what the node has.
    let mut salted = bytes.to_vec();
    let nanos = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH)?;
    salted.extend_from_slice(&nanos.as_nanos().to_le_bytes());
    let path = piece_path(&PieceId::of(&salted));

    let store = Request::builder()
        .method(Method::PUT)
        .uri(format!("{path}?lease_seconds=60"))
        .body(Full::new(Bytes::from(salted.clone())))?;
    let started = Instant::now();
    let stored = connection.send(store).await?;
    anyhow::ensure!(stored.status().is_success(), "store: {}", stored.status());
    let store_time = started.elapsed();

    let fetch = Request::builder().uri(path).body(Full::new(Bytes::new()))?;
    let started = Instant::now();
    let fetched = connection.send(fetch).await?;
    anyhow::ensure!(fetched.body().as_ref() == salted.as_slice(), "wrong bytes");
    Ok((store_time, started.elapsed()))
}

/// Every path the connection has opened, for working out why one was not used.
fn describe_paths(connection: &NodeConnection) -> String {
    let paths = connection.connection().paths();
    paths
        .iter()
        .map(|path| format!("{:?} selected={}", path.remote_addr(), path.is_selected()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Which kind of path the connection sends on.
fn selected_path(connection: &NodeConnection) -> &'static str {
    let paths = connection.connection().paths();
    if paths.iter().any(|path| path.is_selected() && path.is_ip()) {
        "a direct path"
    } else {
        "the relay"
    }
}

/// Whether a direct path is selected within 20 seconds.
async fn wait_for_direct_path(connection: &NodeConnection) -> bool {
    let deadline = Instant::now() + Duration::from_secs(20);
    while Instant::now() < deadline {
        if selected_path(connection) == "a direct path" {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    false
}
