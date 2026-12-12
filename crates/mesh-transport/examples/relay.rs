//! An iroh relay that listens on a real address, for trying nodes behind NAT.
//!
//! `cargo run --example relay -- <public ip>` serves the relay protocol over
//! HTTPS on port 3443 and address discovery over QUIC on port 7842, with a
//! self-signed certificate that the other examples accept. A coordinator
//! would run the same server with a real certificate.

use std::net::{IpAddr, SocketAddr};

use anyhow::Context;
use iroh_relay::server::{
    CertConfig, QuicConfig, RelayConfig, RelayUrls, Server, ServerConfig, TlsConfig, testing,
};

const HTTPS_PORT: u16 = 3443;
const QUIC_PORT: u16 = 7842;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let ip: IpAddr = std::env::args()
        .nth(1)
        .context("usage: relay <public ip>")?
        .parse()?;
    let (_certificates, server_config) = testing::self_signed_tls_certs_and_config();

    // The http port is only for the captive portal probe; the relay itself is
    // on the HTTPS port.
    let mut relay = RelayConfig::new(SocketAddr::new(ip, 3480));
    relay.tls = Some(TlsConfig::new(
        SocketAddr::new(ip, HTTPS_PORT),
        CertConfig::Manual { server_config },
    ));
    relay.relay_urls = Some(RelayUrls::new([
        format!("https://{ip}:{HTTPS_PORT}").parse()?
    ])?);
    let mut config = ServerConfig::default();
    config.relay = Some(relay);
    config.quic = Some(QuicConfig::new(SocketAddr::new(ip, QUIC_PORT)));

    let server = Server::spawn(config).await?;
    println!("relay at https://{ip}:{HTTPS_PORT}");
    // Runs until the process is killed.
    let _server = server;
    std::future::pending::<()>().await;
    Ok(())
}
