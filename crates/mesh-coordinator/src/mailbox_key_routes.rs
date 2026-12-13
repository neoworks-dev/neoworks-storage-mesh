//! Filing and looking up mailbox keys over HTTP; `mesh_core::mailbox`
//! describes the requests, `mesh_core::email_record` the records that answer
//! them and [`crate::mailbox_keys`] what is kept.
//!
//! The coordinator keeps a key only for itself. What other coordinators and
//! devices rely on is the record it signs, which the person's device stores
//! in the mesh; a lookup reads the records there, so it is answered the same
//! at a coordinator that never saw the key.

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Query, State};
use axum::http::StatusCode;
use axum::http::header::RETRY_AFTER;
use axum::response::{IntoResponse, Response};
use axum::routing::put;
use axum::{Json, Router};
use mesh_client::NodeList;
use mesh_client::email_records::{FoundRecord, find_record, issue_record, listed_keys};
use mesh_core::email_record::RECORD_LIFETIME_SECONDS;
use mesh_core::mailbox::{MAILBOX_KEYS_ROUTE, MailboxKeyQuery, PublishMailboxKey};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::pointer::{Pointer, PointerError};

use crate::clock::unix_now;
use crate::routes::Coordinator;
use crate::sign_in_routes::check_sign_in;

/// The mailbox key routes.
pub fn routes() -> Router<Coordinator> {
    Router::new().route(MAILBOX_KEYS_ROUTE, put(publish).get(look_up))
}

/// A record that could not be made.
#[derive(Debug, thiserror::Error)]
enum IssueError {
    #[error("{0}")]
    Database(#[from] rusqlite::Error),
    #[error("signing the record: {0}")]
    Signing(#[from] PointerError),
}

/// `PUT /mailbox-keys`: files a signed-in account's mailbox key and answers
/// with the signed record of it, which the account's device stores in the
/// mesh.
async fn publish(
    State(coordinator): State<Coordinator>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Json(request): Json<PublishMailboxKey>,
) -> Response {
    // The route answers whether an auth key is right, so its failures count
    // toward the same lock as sign-ins; otherwise it would be a way around it.
    let checked = check_sign_in(
        &coordinator,
        address.ip(),
        &request.email,
        &request.auth_key,
    )
    .await;
    if let Err(refusal) = checked {
        return refusal.into_response();
    }
    let stored = coordinator
        .mailbox_keys
        .publish(&request.email, &request.public_key)
        .await;
    if let Err(error) = stored {
        return internal_error(&error);
    }
    let now = unix_now();
    let record = issue_record(
        &coordinator.key,
        &request.email,
        request.public_key,
        now,
        now + RECORD_LIFETIME_SECONDS,
    );
    match record {
        Ok(pointer) => Json(pointer).into_response(),
        Err(error) => internal_error(&error),
    }
}

/// `GET /mailbox-keys?email=E`: a record of the mailbox key of `E`, signed
/// by this coordinator.
async fn look_up(
    State(coordinator): State<Coordinator>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Query(query): Query<MailboxKeyQuery>,
) -> Response {
    let now = unix_now();
    let counted = coordinator
        .lookup_limits
        .lock()
        .await
        .count(address.ip(), now);
    if let Err(wait) = counted {
        let headers = [(RETRY_AFTER, wait.to_string())];
        return (StatusCode::TOO_MANY_REQUESTS, headers).into_response();
    }
    match answer(&coordinator, &query.email, now).await {
        Ok(pointer) => Json(pointer).into_response(),
        Err(error) => internal_error(&error),
    }
}

/// The record this coordinator answers a lookup of `email` with.
///
/// The key comes from the mesh when a record of it is there, wherever it was
/// signed, and else from what this coordinator holds, which is a made-up key
/// for an email it has none for. Either way the answer is signed here, at
/// this coordinator's place, so a lookup does not tell from whom the record
/// came, and so not whether the email has an account.
async fn answer(coordinator: &Coordinator, email: &str, now: u64) -> Result<Pointer, IssueError> {
    let (mailbox_key, expires_at) = match find_in_mesh(coordinator, email, now).await {
        // Vouching for a record does not lengthen its life.
        Some(found) => (found.record.public_key, found.record.expires_at),
        None => {
            let held = coordinator.mailbox_keys.key_of(email).await?;
            (held, now + RECORD_LIFETIME_SECONDS)
        }
    };
    let pointer = issue_record(&coordinator.key, email, mailbox_key, now, expires_at)?;
    Ok(pointer)
}

/// The newest valid record of `email` in the mesh, if the coordinator knows
/// nodes to ask and one is there.
async fn find_in_mesh(coordinator: &Coordinator, email: &str, now: u64) -> Option<FoundRecord> {
    let snapshot = coordinator.latest.read().await.clone()?;
    // The coordinator signed the snapshot itself, so this only fails if its
    // key changed under it; there is nothing to ask until the next snapshot.
    let own = CoordinatorList {
        version: 0,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(coordinator.key.verifying_key().to_bytes()),
            url: String::new(),
        }],
    };
    let nodes = NodeList::from_snapshot(&snapshot, &own).ok()?;
    find_record(
        &coordinator.node_client,
        &nodes,
        &trusted_keys(coordinator),
        email,
        now,
    )
    .await
}

/// The coordinators whose records this one reads: itself, the others on the
/// list, and those that left it recently.
fn trusted_keys(coordinator: &Coordinator) -> Vec<CoordinatorKey> {
    let mut trusted = vec![CoordinatorKey(coordinator.key.verifying_key().to_bytes())];
    if let Some(list) = &coordinator.chunk_owners {
        trusted.extend(listed_keys(list));
    }
    trusted.extend(coordinator.former_coordinators.iter().copied());
    // Listed twice would be read twice.
    trusted.sort_by_key(|key| key.0);
    trusted.dedup();
    trusted
}

/// A failure: logged on the coordinator, answered without detail.
fn internal_error(error: &dyn std::fmt::Display) -> Response {
    eprintln!("mailbox keys: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
