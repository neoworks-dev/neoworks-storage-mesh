//! Times storing and fetching 1 MiB pieces on one machine over plain HTTP and
//! over iroh, to show what the transport itself costs. Both reach the same
//! node code, so the difference is TCP against QUIC with its encryption.
//!
//! `cargo run --release --example compare`

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::body::Bytes;
use http_body_util::Full;
use hyper::{Method, Request};
use iroh::endpoint::presets;
use iroh::{Endpoint, RelayMode, SecretKey};
use mesh_client::NodeClient;
use mesh_core::PieceId;
use mesh_core::protocol::piece_path;
use mesh_node::{NodeData, NodeSettings};
use mesh_transport::{ALPN, NodeConnection, secret_key_of, serve};
use tokio::net::TcpListener;

const PIECE_BYTES: usize = 1024 * 1024;
const PIECES: usize = 30;

/// A piece that differs from every other `index`.
fn piece(index: usize) -> Vec<u8> {
    let mut bytes = vec![(index % 251) as u8; PIECE_BYTES];
    bytes[..8].copy_from_slice(&(index as u64).to_le_bytes());
    bytes
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let directory = tempfile::tempdir()?;
    let data = NodeData::open(directory.path()).await?;
    let key = secret_key_of(&data.key);
    let router = mesh_node::router(
        Arc::new(data.pieces),
        Arc::new(data.pointers),
        Arc::new(data.tabs),
        Arc::new(data.mailboxes),
        data.key,
        &NodeSettings::default(),
    );

    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let http_url = format!("http://{}", listener.local_addr()?);
    // Both servers share the router, and so the stores behind it.
    let http_router = router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(
            listener,
            http_router.into_make_service_with_connect_info::<std::net::SocketAddr>(),
        )
        .await;
    });
    let node = Endpoint::builder(presets::Minimal)
        .secret_key(key)
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await?;
    tokio::spawn(serve(node.clone(), router));

    let client = Endpoint::builder(presets::Minimal)
        .secret_key(SecretKey::generate())
        .relay_mode(RelayMode::Disabled)
        .bind()
        .await?;
    let started = Instant::now();
    let connection = NodeConnection::connect(&client, node.addr()).await?;
    println!("iroh connect on loopback: {:?}", started.elapsed());

    let http = NodeClient::new()?;
    let started = Instant::now();
    for index in 0..PIECES {
        let bytes = piece(index);
        let id = PieceId::of(&bytes);
        http.put(&http_url, &id, bytes, Duration::from_secs(60))
            .await?;
        http.get(&http_url, &id).await?;
    }
    report("HTTP over TCP", started.elapsed());

    let started = Instant::now();
    for index in 0..PIECES {
        let bytes = piece(index);
        let path = piece_path(&PieceId::of(&bytes));
        let store = Request::builder()
            .method(Method::PUT)
            .uri(format!("{path}?lease_seconds=60"))
            .body(Full::new(Bytes::from(bytes)))?;
        connection.send(store).await?;
        let fetch = Request::builder().uri(path).body(Full::new(Bytes::new()))?;
        connection.send(fetch).await?;
    }
    report("HTTP over iroh", started.elapsed());

    client.close().await;
    node.close().await;
    Ok(())
}

/// Prints how long `PIECES` pieces of 1 MiB took to store and fetch.
fn report(name: &str, elapsed: Duration) {
    let megabytes = (PIECES * PIECE_BYTES * 2) as f64 / (1024.0 * 1024.0);
    println!(
        "{name}: {PIECES} pieces stored and fetched in {elapsed:?}, {:.0} MiB/s",
        megabytes / elapsed.as_secs_f64()
    );
}
