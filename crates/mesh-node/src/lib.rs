//! A storage node of the mesh.
//!
//! A node keeps pieces under their hash for as long as their lease lasts and
//! hands them back. It knows nothing about whose pieces they are or what they
//! hold: every piece arrives encrypted and erasure-coded by a client. It also
//! keeps signed pointers, the newest record per owner key, which tell devices
//! where the newest version of something is, and mailboxes of small sealed
//! messages people leave for each other. A node is known by its id, the
//! hash of its own public key, so it stays the same node when its address
//! changes, and tells a coordinator where it is with a record signed by that
//! key ([`register`]). The `mesh-node` binary runs one; tests start nodes
//! in-process through [`serve`].
//!
//! A node can also serve a dashboard for its operator on a second port
//! ([`serve_with_dashboard`], [`dashboard_api`]), which is never the port
//! clients use.

mod account_sync;
mod activity_log;
mod bucket;
mod clock;
mod dashboard;
pub mod dashboard_api;
mod dashboard_auth;
mod dashboard_credentials;
mod dashboard_files;
mod dashboard_hosts;
mod dashboard_onboarding;
mod dashboard_sessions;
mod dashboard_throttle;
mod lease_table;
mod mailbox_routes;
mod mailbox_senders;
mod mailbox_store;
mod node_data;
mod node_key;
mod offered_capacity;
mod onboarding_state;
mod operator_account_key;
mod operator_email;
mod operator_sign_in;
mod own_earnings;
mod own_price;
mod own_speed_test;
mod piece_directory;
mod piece_store;
mod pointer_store;
mod registration;
mod repair_marks;
mod returns_estimate;
mod routes;
mod settings;
mod speed_test;
mod sweep;
pub mod tab_book;
mod tab_routes;
mod usage;

pub use bucket::{Bucket, BucketError, BucketSettings};
pub use dashboard::DashboardSettings;
pub use dashboard_onboarding::OnboardingSettings;
pub use mailbox_store::{Appended, MailboxStore};
pub use node_data::{NodeData, OpenError};
pub use node_key::NodeKeyError;
pub use offered_capacity::{CapacityError, OfferedCapacity};
pub use operator_email::OperatorEmail;
pub use piece_store::{ChallengeAnswer, PieceStore, StoreError};
pub use pointer_store::{PointerPut, PointerStore, PointerStoreError};
pub use registration::{Registration, RegistrationError, register, register_forever};
pub use routes::router;
pub use settings::NodeSettings;
pub use tab_book::TabBook;

use std::net::SocketAddr;
use std::sync::Arc;

use tokio::net::TcpListener;

/// Serves `data` on `listener` and sweeps ended leases, until the task is
/// dropped or the server fails.
pub async fn serve(
    listener: TcpListener,
    data: NodeData,
    settings: NodeSettings,
) -> std::io::Result<()> {
    run(listener, data, settings, None).await
}

/// Serves `data` like [`serve`], and the node's dashboard on
/// `dashboard_listener`, a port of its own. The dashboard is not served on
/// `listener`, which faces the internet.
pub async fn serve_with_dashboard(
    listener: TcpListener,
    data: NodeData,
    settings: NodeSettings,
    dashboard_listener: TcpListener,
    dashboard: DashboardSettings,
) -> std::io::Result<()> {
    run(
        listener,
        data,
        settings,
        Some((dashboard_listener, dashboard)),
    )
    .await
}

/// Serves the node, with its dashboard when it has one.
async fn run(
    listener: TcpListener,
    data: NodeData,
    settings: NodeSettings,
    dashboard: Option<(TcpListener, DashboardSettings)>,
) -> std::io::Result<()> {
    let pieces = Arc::new(data.pieces);
    let pointers = Arc::new(data.pointers);
    let tabs = Arc::new(data.tabs);
    let mailboxes = Arc::new(data.mailboxes);
    let app = router(
        pieces.clone(),
        pointers.clone(),
        tabs.clone(),
        mailboxes.clone(),
        data.key.clone(),
        &settings,
    );
    // Contact mailboxes count messages by the address that sent them.
    let server = axum::serve(
        listener,
        app.into_make_service_with_connect_info::<SocketAddr>(),
    );
    let dashboard_server = async {
        let Some((dashboard_listener, dashboard_settings)) = dashboard else {
            return std::future::pending().await;
        };
        dashboard::serve(
            dashboard_listener,
            pieces.clone(),
            data.key,
            dashboard_settings,
        )
        .await
    };
    let stores = sweep::Swept {
        pieces: pieces.clone(),
        pointers,
        tabs,
        mailboxes,
    };
    // All run on this task, so stopping the node stops its sweep and its
    // dashboard too.
    tokio::select! {
        result = server => result,
        result = dashboard_server => result,
        () = sweep::sweep_forever(stores, settings.sweep_interval) => Ok(()),
    }
}
