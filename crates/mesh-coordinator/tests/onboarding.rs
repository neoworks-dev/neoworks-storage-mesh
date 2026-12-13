//! Setting a node up from its dashboard against a real coordinator and real
//! nodes: the coordinator times the node's upload, and signing in finds the
//! operator's account in the mesh, links the node to it and keeps the
//! account's key.

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mesh_client::account::Account;
use mesh_client::sign_in_bundle::{BundlePlace, store_bundle};
use mesh_client::{NodeClient, NodeList};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::NodeId;
use mesh_core::earnings::{EarningsRequest, NodeEarnings};
use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::speed_test::{DOWNLOAD_TEST_ROUTE, SpeedTestRequest, UPLOAD_TEST_ROUTE};
use mesh_node::dashboard_api::{
    ApiError, EARNINGS_ROUTE as DASHBOARD_EARNINGS_ROUTE, ONBOARDING_ACCOUNT_ROUTE,
    ONBOARDING_ROUTE, ONBOARDING_SPEED_TEST_ROUTE, OnboardingStatus, OnboardingStep, SESSION_ROUTE,
    SETUP_ROUTE, SetupRequest, TokenEarnings,
};
use mesh_node::{
    DashboardSettings, NodeData, NodeSettings, OfferedCapacity, OnboardingSettings, Registration,
    register,
};
use reqwest::StatusCode;
use tempfile::TempDir;
use tokio::net::TcpListener;

const PASSWORD: &str = "a password that is long";

/// The account's email and password, which only the test knows.
const EMAIL: &str = "ana@example.org";
const ACCOUNT_PASSWORD: &str = "correct horse battery staple";

/// Nodes that hold the account's bundle, besides the node being set up.
const OTHER_NODES: usize = 12;

/// Cheap enough for a debug build; real accounts use `BUNDLE_KDF`.
const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
};

/// A coordinator that publishes and probes every 100 ms, so tests need not
/// wait. Also its URL and its coordinator list.
async fn start_coordinator() -> (TempDir, String, CoordinatorList) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let coordinators = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: data.public_key(),
            url: url.clone(),
        }],
    };
    let settings = CoordinatorSettings {
        publish_interval: Duration::from_millis(100),
        speed_test_interval: Duration::from_secs(60 * 60),
        probe_interval: Duration::from_millis(100),
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    (directory, url, coordinators)
}

/// A node running in this process, and the data it keeps.
struct RunningNode {
    _data: TempDir,
    key: SigningKey,
    piece_url: String,
}

/// Starts a plain node and registers it with `coordinator`.
async fn start_plain_node(coordinator: &str) -> RunningNode {
    let data = tempfile::tempdir().unwrap();
    let node_data = NodeData::open(data.path()).await.unwrap();
    let key = node_data.key.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let piece_url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(mesh_node::serve(
        listener,
        node_data,
        NodeSettings::default(),
    ));
    let node = RunningNode {
        _data: data,
        key,
        piece_url,
    };
    register_with(coordinator, &node).await;
    node
}

async fn register_with(coordinator: &str, node: &RunningNode) {
    let registration = Registration {
        coordinator: coordinator.to_string(),
        url: node.piece_url.clone(),
        operator: "alice".into(),
        network: "AS3320".into(),
        region: "de".into(),
        capacity_bytes: 1_000_000,
        operator_email: None,
    };
    register(&reqwest::Client::new(), &node.key, &registration)
        .await
        .unwrap();
}

/// A node with a dashboard that the operator is signed in to, running in this
/// process.
struct DashboardNode {
    node: RunningNode,
    data_directory: std::path::PathBuf,
    _files: TempDir,
    dashboard_url: String,
    /// The `name=value` of the session cookie.
    cookie: String,
}

/// Starts a node with a dashboard that takes any upload of at least one bit
/// per second, so the speed of the machine does not decide the test, and
/// signs in to its dashboard. It is registered with `coordinator` if
/// `registered` is set.
async fn start_dashboard_node(coordinator: &str, registered: bool) -> DashboardNode {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node_data = NodeData::open(data.path()).await.unwrap();
    let key = node_data.key.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dashboard_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let piece_url = format!("http://{}", listener.local_addr().unwrap());
    let dashboard_url = format!("http://{}", dashboard_listener.local_addr().unwrap());
    let capacity = Arc::new(OfferedCapacity::open(data.path(), Some(1_000_000)).unwrap());
    let mut settings = DashboardSettings::new(
        data.path().to_path_buf(),
        files.path().to_path_buf(),
        capacity,
    );
    settings.coordinator = Some(coordinator.to_string());
    settings.password_kdf = CHEAP;
    settings.onboarding = OnboardingSettings {
        minimum_upload_bits_per_second: 1,
        account_kdf: CHEAP,
    };
    tokio::spawn(mesh_node::serve_with_dashboard(
        listener,
        node_data,
        NodeSettings::default(),
        dashboard_listener,
        settings,
    ));
    let cookie = sign_in_to_dashboard(&dashboard_url, data.path()).await;
    let node = RunningNode {
        _data: data,
        key,
        piece_url,
    };
    if registered {
        register_with(coordinator, &node).await;
    }
    let data_directory = node._data.path().to_path_buf();
    DashboardNode {
        node,
        data_directory,
        _files: files,
        dashboard_url,
        cookie,
    }
}

/// Exchanges the node's setup code for a password and returns the session
/// cookie, once the dashboard is serving.
async fn sign_in_to_dashboard(dashboard_url: &str, data_directory: &Path) -> String {
    for _ in 0..200 {
        let answered = reqwest::get(format!("{dashboard_url}{SESSION_ROUTE}")).await;
        if answered.is_ok_and(|response| response.status().is_success()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let setup_code = std::fs::read_to_string(data_directory.join("dashboard_setup_code")).unwrap();
    let request = SetupRequest {
        setup_code: setup_code.trim().to_string(),
        password: PASSWORD.to_string(),
    };
    let response = reqwest::Client::new()
        .post(format!("{dashboard_url}{SETUP_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap();
    let set_cookie = response.headers()["set-cookie"].to_str().unwrap();
    set_cookie.split(';').next().unwrap().to_string()
}

impl DashboardNode {
    fn node_id(&self) -> NodeId {
        NodeId::of(&self.node.key.verifying_key().to_bytes())
    }

    async fn get(&self, route: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(format!("{}{route}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap()
    }

    async fn post(&self, route: &str, body: &impl serde::Serialize) -> reqwest::Response {
        reqwest::Client::new()
            .post(format!("{}{route}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .header("content-type", "application/json")
            .body(serde_json::to_vec(body).unwrap())
            .send()
            .await
            .unwrap()
    }

    async fn status(&self) -> OnboardingStatus {
        read(self.get(ONBOARDING_ROUTE).await).await
    }

    /// Signs in to the NeoWorks account with `email` and `password`.
    async fn sign_in_to_account(&self, email: &str, password: &str) -> reqwest::Response {
        self.post(
            ONBOARDING_ACCOUNT_ROUTE,
            &serde_json::json!({ "email": email, "password": password }),
        )
        .await
    }
}

async fn read<T: serde::de::DeserializeOwned>(response: reqwest::Response) -> T {
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Starts `others` plain nodes and returns them once the coordinator lists
/// `expected_in_list` nodes, and the list a client builds from it.
async fn nodes_that_hold_the_mesh(
    coordinator: &str,
    coordinators: &CoordinatorList,
    others: usize,
    expected_in_list: usize,
) -> (Vec<RunningNode>, NodeList) {
    let mut nodes = Vec::new();
    for _ in 0..others {
        nodes.push(start_plain_node(coordinator).await);
    }
    let client = NodeClient::new().unwrap();
    for _ in 0..100 {
        if let Ok((list, _)) = NodeList::fetch(&client, coordinator, coordinators).await
            && list.nodes.len() == expected_in_list
        {
            return (nodes, list);
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not list {expected_in_list} nodes");
}

/// Keeps `email`'s account secret in the mesh, as signing up does, and
/// returns the account.
async fn store_account(list: &NodeList, email: &str, password: &str) -> Account {
    let account = Account::generate();
    let place = BundlePlace::derive(email, password, CHEAP).unwrap();
    store_bundle(
        &NodeClient::new().unwrap(),
        list,
        &place,
        &account,
        Duration::from_secs(24 * 60 * 60),
    )
    .await
    .unwrap();
    account
}

/// A request for a speed test, signed by `signer` for the node `node_id` at
/// `signed_at`, posted to `route` of the coordinator.
async fn ask_for_speed_test(
    coordinator: &str,
    route: &str,
    signer: &SigningKey,
    node_id: NodeId,
    signed_at: u64,
) -> reqwest::Response {
    let request = Signed::sign(signer, SpeedTestRequest { node_id, signed_at });
    reqwest::Client::new()
        .post(format!("{coordinator}{route}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn the_coordinator_times_the_nodes_upload_and_the_node_its_download() {
    let (_directory, coordinator, _coordinators) = start_coordinator().await;
    let node = start_dashboard_node(&coordinator, true).await;

    let first = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;
    let again = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    let status: OnboardingStatus = read(first).await;
    let speed_test = status.speed_test.unwrap();
    assert!(
        speed_test
            .upload_bits_per_second
            .is_some_and(|bits| bits > 0)
    );
    assert!(
        speed_test
            .download_bits_per_second
            .is_some_and(|bits| bits > 0)
    );
    assert!(speed_test.passed);
    assert_eq!(status.next_step, Some(OnboardingStep::Account));
    // The coordinator moves 8 MB for every test, so a node waits between
    // them.
    assert_eq!(again.status(), StatusCode::TOO_MANY_REQUESTS);
    assert!(again.headers().contains_key("retry-after"));
}

#[tokio::test]
async fn a_node_the_coordinator_does_not_know_cannot_be_measured() {
    let (_directory, coordinator, _coordinators) = start_coordinator().await;
    let node = start_dashboard_node(&coordinator, false).await;

    let response = node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    assert_eq!(response.status(), StatusCode::CONFLICT);
    assert_eq!(
        node.status().await.next_step,
        Some(OnboardingStep::SpeedTest)
    );
}

#[tokio::test]
async fn only_a_registered_node_can_ask_for_a_speed_test_itself() {
    let (_directory, coordinator, _coordinators) = start_coordinator().await;
    let registered = start_plain_node(&coordinator).await;
    let someone_else = SigningKey::from_bytes(&[9; 32]);
    let registered_id = NodeId::of(&registered.key.verifying_key().to_bytes());
    let stranger_id = NodeId::of(&someone_else.verifying_key().to_bytes());

    for route in [UPLOAD_TEST_ROUTE, DOWNLOAD_TEST_ROUTE] {
        // Signed by another key, naming the registered node.
        let named = ask_for_speed_test(
            &coordinator,
            route,
            &someone_else,
            registered_id,
            unix_now(),
        )
        .await;
        // Signed by the node a day ago, as a recorded request would be.
        let recorded = ask_for_speed_test(
            &coordinator,
            route,
            &registered.key,
            registered_id,
            unix_now() - 24 * 60 * 60,
        )
        .await;
        // A node nobody registered.
        let stranger =
            ask_for_speed_test(&coordinator, route, &someone_else, stranger_id, unix_now()).await;
        let current = ask_for_speed_test(
            &coordinator,
            route,
            &registered.key,
            registered_id,
            unix_now(),
        )
        .await;

        assert_eq!(named.status(), StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(recorded.status(), StatusCode::BAD_REQUEST, "{route}");
        assert_eq!(stranger.status(), StatusCode::CONFLICT, "{route}");
        assert_eq!(current.status(), StatusCode::OK, "{route}");
    }
}

#[tokio::test]
async fn signing_in_links_the_node_and_keeps_the_key_for_its_user_alone() {
    let (_directory, coordinator, coordinators) = start_coordinator().await;
    let node = start_dashboard_node(&coordinator, true).await;
    // The dashboard's node is in the list too.
    let (_others, list) =
        nodes_that_hold_the_mesh(&coordinator, &coordinators, OTHER_NODES, OTHER_NODES + 1).await;
    let account = store_account(&list, EMAIL, ACCOUNT_PASSWORD).await;
    node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    // Typed the way a person types it: capitals and a trailing space.
    let response = node
        .sign_in_to_account("Ana@Example.org ", ACCOUNT_PASSWORD)
        .await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = response.text().await.unwrap();
    // Neither the password nor the key is in the answer.
    assert!(!body.contains(ACCOUNT_PASSWORD));
    assert!(!body.contains(&account.to_hex()));
    let status: OnboardingStatus = serde_json::from_str(&body).unwrap();
    assert_eq!(status.account_email.as_deref(), Some(EMAIL));
    assert_eq!(status.next_step, Some(OnboardingStep::Space));
    // The key is the account's, and nobody but the node's user can read it.
    let key_path = node.data_directory.join("operator_account.key");
    let kept = std::fs::read_to_string(&key_path).unwrap();
    assert_eq!(Account::from_hex(&kept).unwrap().to_hex(), account.to_hex());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(&key_path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // The coordinator credits the node's earnings to the account now.
    let earnings: TokenEarnings = read(node.get(DASHBOARD_EARNINGS_ROUTE).await).await;
    assert_eq!(earnings.operator_email.as_deref(), Some(EMAIL));
    assert_eq!(
        node.earnings_at_coordinator(&coordinator)
            .await
            .operator_email,
        Some(EMAIL.to_string())
    );
}

#[tokio::test]
async fn a_wrong_password_is_refused_and_nothing_is_stored() {
    let (_directory, coordinator, coordinators) = start_coordinator().await;
    let node = start_dashboard_node(&coordinator, true).await;
    let (_others, list) =
        nodes_that_hold_the_mesh(&coordinator, &coordinators, OTHER_NODES, OTHER_NODES + 1).await;
    store_account(&list, EMAIL, ACCOUNT_PASSWORD).await;
    node.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;

    let wrong_password = node.sign_in_to_account(EMAIL, "battery staple horse").await;
    let unknown_email = node
        .sign_in_to_account("nobody@example.org", ACCOUNT_PASSWORD)
        .await;

    // Both look the same, so an answer never tells whether an email has an
    // account.
    assert_eq!(wrong_password.status(), StatusCode::UNAUTHORIZED);
    assert_eq!(unknown_email.status(), StatusCode::UNAUTHORIZED);
    let wrong_password: ApiError =
        serde_json::from_slice(&wrong_password.bytes().await.unwrap()).unwrap();
    let unknown_email: ApiError =
        serde_json::from_slice(&unknown_email.bytes().await.unwrap()).unwrap();
    assert_eq!(wrong_password.message, unknown_email.message);
    assert!(!node.data_directory.join("operator_account.key").exists());
    assert!(!node.data_directory.join("operator_email").exists());
    let status = node.status().await;
    assert_eq!(status.account_email, None);
    assert_eq!(status.next_step, Some(OnboardingStep::Account));
    assert_eq!(
        node.earnings_at_coordinator(&coordinator)
            .await
            .operator_email,
        None
    );
}

impl DashboardNode {
    /// What the coordinator holds for this node, asked directly.
    async fn earnings_at_coordinator(&self, coordinator: &str) -> NodeEarnings {
        let request = Signed::sign(
            &self.node.key,
            EarningsRequest {
                node_id: self.node_id(),
                signed_at: unix_now(),
            },
        );
        let response = reqwest::Client::new()
            .post(format!(
                "{coordinator}{}",
                mesh_core::earnings::EARNINGS_ROUTE
            ))
            .header("content-type", "application/json")
            .body(serde_json::to_vec(&request).unwrap())
            .send()
            .await
            .unwrap();
        read(response).await
    }
}
