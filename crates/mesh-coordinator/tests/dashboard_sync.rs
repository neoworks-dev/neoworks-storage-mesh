//! A node's dashboard reading the operator's own account from a real mesh:
//! the files an account stored through a real index show up in
//! `/api/account-sync`, and reading them writes nothing to the account.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mesh_client::account::Account;
use mesh_client::index::{Index, Session};
use mesh_client::sign_in_bundle::{BundlePlace, store_bundle};
use mesh_client::{NodeClient, NodeList, upload};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::protocol::pointer_path;
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::SigningKey;
use mesh_node::dashboard_api::{
    ACCOUNT_SYNC_ROUTE, AccountSync, ONBOARDING_ACCOUNT_ROUTE, ONBOARDING_SPEED_TEST_ROUTE,
    RENEWAL_WARNING_SECONDS, SESSION_ROUTE, SETUP_ROUTE, SetupRequest,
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

/// Nodes that hold the account's data, besides the node being set up.
const OTHER_NODES: usize = 12;

const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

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
    data: TempDir,
    key: SigningKey,
    piece_url: String,
}

impl RunningNode {
    /// The names of the piece files the node holds.
    fn piece_names(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.data.path().join("pieces"))
            .unwrap()
            .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        names.sort();
        names
    }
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
        data,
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
    _files: TempDir,
    dashboard_url: String,
    /// The `name=value` of the session cookie.
    cookie: String,
}

/// Starts a node with a dashboard that takes any upload speed and reads the
/// operator's account through `coordinator` every `read_interval`. It is not
/// registered with the coordinator yet.
async fn start_dashboard_node(coordinator: &str, read_interval: Duration) -> DashboardNode {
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
    settings.account_read_interval = read_interval;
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
        data,
        key,
        piece_url,
    };
    DashboardNode {
        node,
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

    /// Signs in to the NeoWorks account, which links the node to it.
    async fn link_account(&self) {
        let speed_test = self.post(ONBOARDING_SPEED_TEST_ROUTE, &()).await;
        assert_eq!(speed_test.status(), StatusCode::OK);
        let linked = self
            .post(
                ONBOARDING_ACCOUNT_ROUTE,
                &serde_json::json!({ "email": EMAIL, "password": ACCOUNT_PASSWORD }),
            )
            .await;
        assert_eq!(linked.status(), StatusCode::OK);
    }

    async fn account_sync(&self) -> AccountSync {
        let response = self.get(ACCOUNT_SYNC_ROUTE).await;
        assert_eq!(response.status(), StatusCode::OK);
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
    }

    /// The account's sync status once `ready` says it is the one waited for.
    async fn account_sync_when(&self, ready: impl Fn(&AccountSync) -> bool) -> AccountSync {
        for _ in 0..200 {
            let sync = self.account_sync().await;
            if ready(&sync) {
                return sync;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the account's sync status did not reach what the test waits for");
    }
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
    store_bundle(&NodeClient::new().unwrap(), list, &place, &account, LEASE)
        .await
        .unwrap();
    account
}

/// Stores a file of `len` bytes through `index` as `name`, to be renewed by
/// `renew_by`.
async fn store_file(
    index: &mut Index,
    session: &Session<'_>,
    name: &str,
    len: usize,
    renew_by: u64,
) {
    let bytes: Vec<u8> = (0..len)
        .map(|position| (position * 7 + len) as u8)
        .collect();
    let manifest = upload(
        session.client,
        session.list,
        &session.account.dedup_key(),
        bytes.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();
    index
        .add_file(session, name, &manifest, renew_by)
        .await
        .unwrap();
}

/// Everything the mesh holds of the account that a write could change: the
/// piece files of every node, and the account's pointer on every node.
async fn what_the_mesh_holds(
    nodes: &[&RunningNode],
    account: &Account,
) -> Vec<(Vec<String>, String)> {
    let mut held = Vec::new();
    for node in nodes {
        let pointer = reqwest::get(format!(
            "{}{}",
            node.piece_url,
            pointer_path(&account.pointer_owner())
        ))
        .await
        .unwrap();
        let pointer = pointer.text().await.unwrap();
        held.push((node.piece_names(), pointer));
    }
    held
}

#[tokio::test]
async fn the_files_an_account_stored_show_up_and_reading_them_writes_nothing() {
    let (_directory, coordinator, coordinators) = start_coordinator().await;
    // Reads often, so the test sees several of them. Linking the account
    // makes the first one at once.
    let dashboard = start_dashboard_node(&coordinator, Duration::from_millis(300)).await;
    register_with(&coordinator, &dashboard.node).await;
    let (others, list) =
        nodes_that_hold_the_mesh(&coordinator, &coordinators, OTHER_NODES, OTHER_NODES + 1).await;
    let account = store_account(&list, EMAIL, ACCOUNT_PASSWORD).await;
    let before_linking = dashboard.account_sync().await;
    assert!(!before_linking.linked);

    dashboard.link_account().await;

    // An account that stored nothing yet has an index without files.
    let empty = dashboard
        .account_sync_when(|sync| sync.files.is_some())
        .await;
    assert!(empty.linked);
    assert_eq!(empty.email.as_deref(), Some(EMAIL));
    assert_eq!(empty.error, None);
    let files = empty.files.unwrap();
    assert_eq!(files.file_count, 0);
    assert_eq!(files.total_bytes, 0);
    assert_eq!(files.earliest_renew_by, None);
    assert_eq!(files.files_at_risk, 0);
    assert_eq!(files.index_changed_at, None);

    // Another device of the account stores two files through its index, both
    // due for renewal beyond the warning window.
    let client = NodeClient::new().unwrap();
    let session = Session {
        client: &client,
        list: &list,
        account: &account,
        device: "laptop".to_string(),
        lease: LEASE,
        coordinators: None,
    };
    let mut index = Index::default();
    let stored_at = unix_now();
    let due_first = stored_at + 10 * 24 * 60 * 60;
    let due_later = stored_at + 20 * 24 * 60 * 60;
    store_file(&mut index, &session, "photo.jpg", 50_000, due_later).await;
    store_file(&mut index, &session, "notes.txt", 12_000, due_first).await;
    let stored_by = unix_now();
    let mut everyone = vec![&dashboard.node];
    everyone.extend(others.iter());
    let held_before = what_the_mesh_holds(&everyone, &account).await;

    let synced = dashboard
        .account_sync_when(|sync| {
            sync.files
                .as_ref()
                .is_some_and(|files| files.file_count == 2)
        })
        .await;
    // Let the node read a few more times while nobody changes the account.
    tokio::time::sleep(Duration::from_millis(1_200)).await;

    let files = synced.files.unwrap();
    assert_eq!(files.total_bytes, 62_000);
    assert_eq!(files.earliest_renew_by, Some(due_first));
    assert_eq!(files.files_at_risk, 0);
    assert_eq!(files.risk_window_seconds, RENEWAL_WARNING_SECONDS);
    let changed_at = files.index_changed_at.unwrap();
    assert!((stored_at..=stored_by).contains(&changed_at));
    assert!(synced.read_at.is_some_and(|read_at| read_at >= stored_at));
    // The node only read: no piece, and no new version of the account's
    // pointer, appeared anywhere in the mesh.
    assert_eq!(what_the_mesh_holds(&everyone, &account).await, held_before);
    // And the answer holds nothing secret.
    let body = serde_json::to_string(&dashboard.account_sync().await).unwrap();
    assert!(!body.contains(&account.to_hex()));
    assert!(!body.contains(ACCOUNT_PASSWORD));
}

#[tokio::test]
async fn files_whose_renewal_is_near_count_as_at_risk() {
    let (_directory, coordinator, coordinators) = start_coordinator().await;
    let dashboard = start_dashboard_node(&coordinator, Duration::from_millis(300)).await;
    register_with(&coordinator, &dashboard.node).await;
    let (_others, list) =
        nodes_that_hold_the_mesh(&coordinator, &coordinators, OTHER_NODES, OTHER_NODES + 1).await;
    let account = store_account(&list, EMAIL, ACCOUNT_PASSWORD).await;
    let client = NodeClient::new().unwrap();
    let session = Session {
        client: &client,
        list: &list,
        account: &account,
        device: "laptop".to_string(),
        lease: LEASE,
        coordinators: None,
    };
    let mut index = Index::default();
    let now = unix_now();
    // One file that should have been renewed already, one due within the
    // warning window, one far off.
    store_file(&mut index, &session, "late.bin", 1_000, now - 3_600).await;
    store_file(&mut index, &session, "soon.bin", 2_000, now + 3_600).await;
    store_file(
        &mut index,
        &session,
        "later.bin",
        3_000,
        now + 30 * 24 * 3_600,
    )
    .await;

    dashboard.link_account().await;

    let synced = dashboard
        .account_sync_when(|sync| sync.files.is_some())
        .await;
    let files = synced.files.unwrap();
    assert_eq!(files.file_count, 3);
    assert_eq!(files.earliest_renew_by, Some(now - 3_600));
    assert_eq!(files.files_at_risk, 2);
}

#[tokio::test]
async fn an_account_the_mesh_cannot_be_asked_about_is_reported_not_hidden() {
    // The key is the node's, as signing in leaves it, but nothing answers at
    // the coordinator's address, so there is no list of nodes to ask.
    let dashboard = start_dashboard_node("http://127.0.0.1:9", Duration::from_millis(300)).await;
    write_account_key(dashboard.node.data.path(), &Account::generate());

    let synced = dashboard
        .account_sync_when(|sync| sync.error.is_some())
        .await;

    assert!(synced.linked);
    assert_eq!(synced.files, None);
    assert!(
        synced
            .error
            .is_some_and(|message| message.contains("could not be"))
    );
}

/// Keeps `account` as the node's operator account, as signing in does.
fn write_account_key(data_directory: &Path, account: &Account) {
    let path: PathBuf = data_directory.join("operator_account.key");
    std::fs::write(path, format!("{}\n", account.to_hex())).unwrap();
}
