//! Signing up against a real coordinator, which checks the password and
//! keeps no secret, while the account's secret is found in the mesh.

mod test_nodes;

use std::time::Duration;

use mesh_client::NodeClient;
use mesh_client::account::Account;
use mesh_client::sign_in::{SignInError, check_password, sign_up};
use mesh_client::sign_in_bundle::{BundlePlace, open_bundle, store_bundle};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::sign_in::{KdfParams, SIGN_IN_ROUTE, SignInRequest};
use mesh_node::NodeSettings;
use tempfile::TempDir;
use test_nodes::{TestNode, node_list};
use tokio::net::TcpListener;

/// Argon2 settings cheap enough for a debug build; real accounts use more.
const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
};

async fn start_coordinator() -> (TempDir, String) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let settings = CoordinatorSettings {
        publish_interval: Duration::from_secs(60),
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    (directory, url)
}

#[tokio::test]
async fn the_coordinator_accepts_the_password_it_signed_up_with() {
    let (_data, coordinator) = start_coordinator().await;
    let client = NodeClient::new().unwrap();
    sign_up(
        &client,
        &coordinator,
        "ana@example.org",
        "correct horse",
        CHEAP,
    )
    .await
    .unwrap();

    check_password(&client, &coordinator, "Ana@Example.org", "correct horse")
        .await
        .unwrap();
}

#[tokio::test]
async fn the_coordinator_answers_a_sign_in_with_nothing_to_hand_out() {
    let (_data, coordinator) = start_coordinator().await;
    let client = NodeClient::new().unwrap();
    sign_up(&client, &coordinator, "ana@example.org", "pw", CHEAP)
        .await
        .unwrap();
    let auth_key = mesh_client::sign_in::auth_key(&client, &coordinator, "ana@example.org", "pw")
        .await
        .unwrap();

    let response = reqwest::Client::new()
        .post(format!("{coordinator}{SIGN_IN_ROUTE}"))
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&SignInRequest {
                email: "ana@example.org".into(),
                auth_key,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();

    assert_eq!(response.status(), reqwest::StatusCode::NO_CONTENT);
    assert!(response.bytes().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_new_device_signs_in_from_the_mesh_to_the_same_account() {
    let (_data, coordinator) = start_coordinator().await;
    let mut nodes = Vec::new();
    for _ in 0..12 {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    let account = Account::generate();

    // The first device signs up with the coordinator, which gets no secret,
    // and locks the secret in the mesh.
    sign_up(
        &client,
        &coordinator,
        "ana@example.org",
        "correct horse",
        CHEAP,
    )
    .await
    .unwrap();
    let place = BundlePlace::derive("ana@example.org", "correct horse", CHEAP).unwrap();
    store_bundle(
        &client,
        &list,
        &place,
        &account,
        Duration::from_secs(60 * 60),
    )
    .await
    .unwrap();

    // The second device needs the node list and the password, and no
    // coordinator.
    let found_place = BundlePlace::derive("Ana@Example.org", "correct horse", CHEAP).unwrap();
    let signed_in = open_bundle(&client, &list, &found_place).await.unwrap();

    assert_eq!(signed_in.to_hex(), account.to_hex());
}

#[tokio::test]
async fn a_wrong_password_and_an_unknown_email_look_the_same() {
    let (_data, coordinator) = start_coordinator().await;
    let client = NodeClient::new().unwrap();
    sign_up(
        &client,
        &coordinator,
        "ana@example.org",
        "correct horse",
        CHEAP,
    )
    .await
    .unwrap();

    let wrong_password = check_password(&client, &coordinator, "ana@example.org", "guess").await;
    // An unknown email gets a made-up salt and the default cost, which takes
    // a moment in a debug build.
    let unknown_email = check_password(&client, &coordinator, "bob@example.org", "guess").await;

    assert!(matches!(wrong_password, Err(SignInError::WrongPassword)));
    assert!(matches!(unknown_email, Err(SignInError::WrongPassword)));
}

#[tokio::test]
async fn an_email_signs_up_once() {
    let (_data, coordinator) = start_coordinator().await;
    let client = NodeClient::new().unwrap();
    sign_up(&client, &coordinator, "ana@example.org", "one", CHEAP)
        .await
        .unwrap();

    let again = sign_up(&client, &coordinator, "ana@example.org", "two", CHEAP).await;

    assert!(matches!(again, Err(SignInError::Taken)));
}
