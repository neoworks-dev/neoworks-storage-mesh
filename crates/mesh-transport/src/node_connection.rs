//! The client side: HTTP requests to a node over one iroh connection.

use axum::body::Bytes;
use http_body_util::{BodyExt, Full};
use hyper::client::conn::http1;
use hyper::{Request, Response};
use hyper_util::rt::TokioIo;
use iroh::endpoint::Connection;
use iroh::{Endpoint, EndpointAddr};

/// A request that could not reach the node or did not get an answer.
#[derive(Debug, thiserror::Error)]
pub enum TransportError {
    #[error("could not connect to the node: {0}")]
    Connect(String),
    #[error("could not open a stream on the connection: {0}")]
    Stream(String),
    #[error("the request failed: {0}")]
    Request(#[from] hyper::Error),
}

/// A connection to one node, dialed by its endpoint id. Every request opens
/// its own stream on it, so requests do not wait for each other.
#[derive(Clone)]
pub struct NodeConnection {
    connection: Connection,
}

impl NodeConnection {
    /// Connects `endpoint` to the node at `address`, which holds its endpoint
    /// id and, when known, the relay it listens at and direct addresses.
    ///
    /// The handshake proves the node holds the key behind the id, so a wrong
    /// node at the same address is refused rather than trusted.
    pub async fn connect(
        endpoint: &Endpoint,
        address: impl Into<EndpointAddr>,
    ) -> Result<Self, TransportError> {
        let connection = endpoint
            .connect(address, crate::ALPN)
            .await
            .map_err(|error| TransportError::Connect(error.to_string()))?;
        Ok(NodeConnection { connection })
    }

    /// The connection itself, for asking which paths it uses.
    pub fn connection(&self) -> &Connection {
        &self.connection
    }

    /// Sends `request` and returns the whole answer.
    pub async fn send(
        &self,
        request: Request<Full<Bytes>>,
    ) -> Result<Response<Bytes>, TransportError> {
        let (send, receive) = self
            .connection
            .open_bi()
            .await
            .map_err(|error| TransportError::Stream(error.to_string()))?;
        let stream = TokioIo::new(tokio::io::join(receive, send));
        let (mut sender, driver) = http1::handshake(stream).await?;
        // Ends when the answer is complete and `sender` is dropped.
        tokio::spawn(driver);

        let response = sender.send_request(request).await?;
        let (parts, body) = response.into_parts();
        let body = body.collect().await?.to_bytes();
        Ok(Response::from_parts(parts, body))
    }
}
