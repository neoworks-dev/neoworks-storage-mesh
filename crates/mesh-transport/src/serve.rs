//! The node side: a router served over iroh connections.

use axum::Router;
use hyper::server::conn::http1;
use hyper_util::rt::TokioIo;
use hyper_util::service::TowerToHyperService;
use iroh::Endpoint;
use iroh::endpoint::Connection;

/// Serves `router` to everyone who connects to `endpoint` with [`crate::ALPN`],
/// until the endpoint is closed.
///
/// Anyone who knows the endpoint id may connect, like anyone who knows a
/// node's URL today; the router decides what a request may do.
pub async fn serve(endpoint: Endpoint, router: Router) {
    while let Some(incoming) = endpoint.accept().await {
        let router = router.clone();
        tokio::spawn(async move {
            // A handshake that fails concerns one peer only, and there is
            // nobody to report it to.
            let Ok(connection) = incoming.await else {
                return;
            };
            serve_connection(connection, router).await;
        });
    }
}

/// Serves each stream the peer opens on `connection` as one HTTP/1.1
/// connection, until the peer closes it.
async fn serve_connection(connection: Connection, router: Router) {
    while let Ok((send, receive)) = connection.accept_bi().await {
        let router = router.clone();
        tokio::spawn(async move {
            let stream = TokioIo::new(tokio::io::join(receive, send));
            // A request that breaks off ends its stream and nothing else.
            let _ = http1::Builder::new()
                .serve_connection(stream, TowerToHyperService::new(router))
                .await;
        });
    }
}
