//! A real node served over iroh behind a relay, on the key in its data
//! directory.
//!
//! `cargo run --example nat_node -- <data directory> <relay url>` prints the
//! node's endpoint id, which is its public key, and serves until killed.

use std::sync::Arc;

use anyhow::Context;
use iroh::endpoint::presets;
use iroh::tls::CaTlsConfig;
use iroh::{Endpoint, RelayMap, RelayMode, RelayUrl};
use mesh_node::{NodeData, NodeSettings};
use mesh_transport::{ALPN, node_id_of, secret_key_of, serve};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    // `RUST_LOG=iroh=debug` shows what iroh does to find a direct path.
    tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .init();
    let mut arguments = std::env::args().skip(1);
    let directory = arguments.next().context("usage: nat_node <dir> <relay>")?;
    let relay_url: RelayUrl = arguments
        .next()
        .context("usage: nat_node <dir> <relay>")?
        .parse()?;

    let data = NodeData::open(&directory).await?;
    let endpoint = Endpoint::builder(presets::Minimal)
        .secret_key(secret_key_of(&data.key))
        .alpns(vec![ALPN.to_vec()])
        .relay_mode(RelayMode::Custom(RelayMap::from(relay_url)))
        // The example relay's certificate is self-signed.
        .ca_tls_config(CaTlsConfig::insecure_skip_verify())
        .bind()
        .await?;
    let router = mesh_node::router(
        Arc::new(data.pieces),
        Arc::new(data.pointers),
        Arc::new(data.tabs),
        Arc::new(data.mailboxes),
        data.key,
        &NodeSettings::default(),
    );
    endpoint.online().await;
    println!("endpoint id {}", endpoint.id());
    println!("node id {}", node_id_of(&endpoint.id()));
    println!("addresses {:?}", endpoint.addr());
    serve(endpoint, router).await;
    Ok(())
}
