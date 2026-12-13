//! A client takes the changes to the coordinator list that coordinators
//! serve, and only those most of the list before them signed.

use std::path::PathBuf;

use axum::routing::get;
use axum::{Json, Router};
use mesh_client::NodeClient;
use mesh_client::coordinator_list::{CoordinatorListError, read_newest, update};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::node_list::{
    CoordinatorKey, CoordinatorList, CoordinatorListChanges, ListedCoordinator, TrustError,
};
use mesh_core::signed::{MultiSigned, SigningKey};
use tempfile::TempDir;
use tokio::net::TcpListener;

/// A running coordinator that is the only one on version 1 of the list.
struct Started {
    _directory: TempDir,
    url: String,
    starting: CoordinatorList,
}

/// Opens a coordinator, lets `prepare` give it changes to serve, and starts
/// it. `prepare` gets the data and the list a client starts with.
async fn start_coordinator(
    prepare: impl AsyncFnOnce(&CoordinatorData, &CoordinatorList),
) -> Started {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let starting = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: data.public_key(),
            url: url.clone(),
            leaving_at: None,
        }],
    };
    prepare(&data, &starting).await;
    tokio::spawn(mesh_coordinator::serve(
        listener,
        data,
        CoordinatorSettings::default(),
    ));
    Started {
        _directory: directory,
        url,
        starting,
    }
}

/// `starting` with one more coordinator, as version 2.
fn with_another(starting: &CoordinatorList) -> CoordinatorList {
    let mut next = starting.clone();
    next.version = 2;
    next.coordinators.push(ListedCoordinator {
        key: CoordinatorKey([9; 32]),
        url: "https://second.example.org".into(),
        leaving_at: None,
    });
    next
}

/// A coordinator that has signed the change to `with_another`, and serves it.
async fn start_coordinator_with_a_change() -> Started {
    start_coordinator(async |data, starting| {
        let change = data.sign_list_change(with_another(starting), None).unwrap();
        data.add_list_change(&change, Some(starting)).await.unwrap();
    })
    .await
}

/// Where a test keeps what the client keeps.
fn kept_path(directory: &TempDir) -> PathBuf {
    directory.path().join("mesh-coordinators.json")
}

#[tokio::test]
async fn a_client_takes_a_change_the_coordinator_serves() {
    let started = start_coordinator_with_a_change().await;
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();

    let updated = update(&client, &started.url, &started.starting, &kept_path(&kept))
        .await
        .unwrap();

    assert!(updated.problem.is_none());
    assert_eq!(updated.list, with_another(&started.starting));
    // The next run knows the list without asking, from the file alone.
    let remembered = read_newest(&started.starting, &kept_path(&kept)).unwrap();
    assert_eq!(remembered, updated.list);
}

#[tokio::test]
async fn a_client_that_holds_the_newest_list_is_served_nothing() {
    let started = start_coordinator_with_a_change().await;
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();
    update(&client, &started.url, &started.starting, &kept_path(&kept))
        .await
        .unwrap();

    let again = update(&client, &started.url, &started.starting, &kept_path(&kept))
        .await
        .unwrap();

    assert!(again.problem.is_none());
    assert_eq!(again.list.version, 2);
}

#[tokio::test]
async fn another_coordinator_on_the_list_is_asked_when_the_first_is_down() {
    let started = start_coordinator_with_a_change().await;
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);

    let updated = update(&client, &dead_url, &started.starting, &kept_path(&kept))
        .await
        .unwrap();

    assert!(updated.problem.is_none());
    assert_eq!(updated.list.version, 2);
}

#[tokio::test]
async fn a_client_keeps_its_list_while_no_coordinator_answers() {
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let starting = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey([1; 32]),
            url: dead_url.clone(),
            leaving_at: None,
        }],
    };

    let updated = update(&client, &dead_url, &starting, &kept_path(&kept))
        .await
        .unwrap();

    assert_eq!(updated.list, starting);
    assert!(matches!(
        updated.problem,
        Some(CoordinatorListError::Fetch(_))
    ));
}

/// A server that answers every request for changes with `changes`, as a
/// coordinator that is lying would.
async fn serve_changes(changes: CoordinatorListChanges) -> String {
    let router = Router::new().route(
        "/coordinator-list",
        get(move || {
            let changes = changes.clone();
            async move { Json(changes) }
        }),
    );
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await });
    url
}

#[tokio::test]
async fn a_change_the_list_before_it_did_not_sign_is_refused() {
    let honest = SigningKey::from_bytes(&[1; 32]);
    let thief = SigningKey::from_bytes(&[2; 32]);
    let starting = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(honest.verifying_key().to_bytes()),
            url: "https://first.example.org".into(),
            leaving_at: None,
        }],
    };
    // The thief replaces every coordinator with itself, signed by itself.
    let takeover = CoordinatorList {
        version: 2,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(thief.verifying_key().to_bytes()),
            url: "https://thief.example.org".into(),
            leaving_at: None,
        }],
    };
    let url = serve_changes(CoordinatorListChanges {
        changes: vec![MultiSigned::sign(&[&thief], takeover)],
    })
    .await;
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();

    let updated = update(&client, &url, &starting, &kept_path(&kept))
        .await
        .unwrap();

    assert_eq!(updated.list, starting);
    assert!(matches!(
        updated.problem,
        Some(CoordinatorListError::Untrusted(
            TrustError::TooFewSignatures { .. }
        ))
    ));
    assert!(!kept_path(&kept).exists());
}

#[tokio::test]
async fn kept_changes_the_starting_list_did_not_sign_are_ignored() {
    let honest = SigningKey::from_bytes(&[1; 32]);
    let thief = SigningKey::from_bytes(&[2; 32]);
    let starting = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(honest.verifying_key().to_bytes()),
            url: "https://first.example.org".into(),
            leaving_at: None,
        }],
    };
    let takeover = CoordinatorList {
        version: 2,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey(thief.verifying_key().to_bytes()),
            url: "https://thief.example.org".into(),
            leaving_at: None,
        }],
    };
    let kept = tempfile::tempdir().unwrap();
    let forged = vec![MultiSigned::sign(&[&thief], takeover)];
    std::fs::write(kept_path(&kept), serde_json::to_vec(&forged).unwrap()).unwrap();

    let newest = read_newest(&starting, &kept_path(&kept)).unwrap();

    assert_eq!(newest, starting);
}
