//! A local port that forwards to a node, for clients that speak plain HTTP.
//!
//! This is the smallest possible change to the client: its `reqwest` calls
//! go to `http://127.0.0.1:<port>` instead of the node's URL, and every TCP
//! connection to that port becomes one stream to the node.

use std::io;
use std::net::SocketAddr;

use iroh::endpoint::Connection;
use tokio::net::{TcpListener, TcpStream};

/// Opens a port on the loopback address that forwards every connection to
/// the node behind `connection`, and returns its address. The forwarding
/// stops when the connection closes.
pub async fn bridge_to_node(connection: Connection) -> io::Result<SocketAddr> {
    let listener = TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    tokio::spawn(async move {
        while let Ok((local, _)) = listener.accept().await {
            let connection = connection.clone();
            tokio::spawn(forward(local, connection));
        }
    });
    Ok(address)
}

/// Copies bytes both ways between `local` and a new stream to the node, until
/// either side closes.
async fn forward(mut local: TcpStream, connection: Connection) {
    // A stream that cannot be opened closes `local`, which the HTTP client
    // sees as a connection error.
    let Ok((send, receive)) = connection.open_bi().await else {
        return;
    };
    let mut stream = tokio::io::join(receive, send);
    let _ = tokio::io::copy_bidirectional(&mut local, &mut stream).await;
}
