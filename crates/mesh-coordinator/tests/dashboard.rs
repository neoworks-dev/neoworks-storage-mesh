//! A node's dashboard against a real coordinator: what the node earned, the
//! price it would earn at, and the space it offers.

use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mesh_client::NodeClient;
use mesh_client::account::Account;
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::tokens::get_tokens;
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::NodeId;
use mesh_core::PieceId;
use mesh_core::earnings::{EARNINGS_ROUTE, EarningsRequest, NodeEarnings};
use mesh_core::node_list::{CoordinatorList, ListedCoordinator, NodeSnapshot};
use mesh_core::prices::{NodeClass, PriceTable};
use mesh_core::protocol::piece_path;
use mesh_core::repair_mark::RepairMark;
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::tokens::{SPEND_ROUTE, SpendRequest, Token, TokenKind};
use mesh_node::dashboard_api::{
    ACTIVITY_ROUTE, EARNINGS_ROUTE as DASHBOARD_EARNINGS_ROUTE, EstimatedReturns, NodeActivity,
    OperatorSettings, RETURNS_ROUTE, SESSION_ROUTE, SETTINGS_ROUTE, SETUP_ROUTE, SettingsUpdate,
    SetupRequest, TokenEarnings,
};
use mesh_node::{
    DashboardSettings, NodeData, NodeSettings, OfferedCapacity, OperatorEmail, Registration,
    register, register_forever,
};
use reqwest::StatusCode;
use tempfile::TempDir;
use tokio::net::TcpListener;

const PASSWORD: &str = "a password that is long";

/// A coordinator that publishes, probes and measures every 100 ms, so tests
/// need not wait, and the accounts' credit it holds. Also its URL and its
/// coordinator list.
async fn start_coordinator(credit: &[(&str, u64)]) -> (TempDir, String, CoordinatorList) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    for (email, tokens) in credit {
        data.credit(email, *tokens).await.unwrap();
    }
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
        speed_test_interval: Duration::from_millis(100),
        probe_interval: Duration::from_millis(100),
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    (directory, url, coordinators)
}

/// A node with a dashboard that is signed in, running in this process.
struct DashboardNode {
    _data: TempDir,
    _files: TempDir,
    key: SigningKey,
    piece_url: String,
    dashboard_url: String,
    capacity: Arc<OfferedCapacity>,
    /// The `name=value` of the session cookie.
    cookie: String,
}

/// Starts a node that offers `offered_bytes`, has `coordinator` as its
/// coordinator, and signs in to its dashboard.
async fn start_node(coordinator: &str, offered_bytes: u64) -> DashboardNode {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let node_data = NodeData::open(data.path()).await.unwrap();
    let key = node_data.key.clone();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dashboard_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let piece_url = format!("http://{}", listener.local_addr().unwrap());
    let dashboard_url = format!("http://{}", dashboard_listener.local_addr().unwrap());
    let capacity = Arc::new(OfferedCapacity::open(data.path(), Some(offered_bytes)).unwrap());
    let mut settings = DashboardSettings::new(
        data.path().to_path_buf(),
        files.path().to_path_buf(),
        capacity.clone(),
    );
    settings.coordinator = Some(coordinator.to_string());
    // A cheap hash keeps the tests fast; real nodes use the default.
    settings.password_kdf = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    tokio::spawn(mesh_node::serve_with_dashboard(
        listener,
        node_data,
        NodeSettings {
            coordinator: Some(coordinator.to_string()),
            ..NodeSettings::default()
        },
        dashboard_listener,
        settings,
    ));
    let cookie = sign_in_to_dashboard(&dashboard_url, &data).await;
    DashboardNode {
        _data: data,
        _files: files,
        key,
        piece_url,
        dashboard_url,
        capacity,
        cookie,
    }
}

/// Exchanges the node's setup code for a password and returns the session
/// cookie, once the dashboard is serving.
async fn sign_in_to_dashboard(dashboard_url: &str, data: &TempDir) -> String {
    for _ in 0..200 {
        let answered = reqwest::get(format!("{dashboard_url}{SESSION_ROUTE}")).await;
        if answered.is_ok_and(|response| response.status().is_success()) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let setup_code = std::fs::read_to_string(data.path().join("dashboard_setup_code")).unwrap();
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
        NodeId::of(&self.key.verifying_key().to_bytes())
    }

    /// Registers the node with `coordinator`, as an operator who earns for
    /// `Op@Example.org`.
    async fn register(&self, coordinator: &str) {
        let registration = Registration {
            coordinator: coordinator.to_string(),
            url: self.piece_url.clone(),
            operator: "alice".into(),
            network: "AS3320".into(),
            region: "de".into(),
            capacity_bytes: self.capacity.bytes().unwrap(),
            operator_email: Some("Op@Example.org".into()),
        };
        register(&reqwest::Client::new(), &self.key, &registration)
            .await
            .unwrap();
    }

    async fn get(&self, route: &str) -> reqwest::Response {
        reqwest::Client::new()
            .get(format!("{}{route}", self.dashboard_url))
            .header("cookie", &self.cookie)
            .send()
            .await
            .unwrap()
    }

    async fn store_piece(&self, piece: Vec<u8>) {
        let stored = reqwest::Client::new()
            .put(format!(
                "{}{}?lease_seconds=3600",
                self.piece_url,
                piece_path(&PieceId::of(&piece))
            ))
            .body(piece)
            .send()
            .await
            .unwrap();
        assert!(stored.status().is_success());
    }
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// `ana@example.org`, signed up at `coordinator`, buys `count` paid tokens.
async fn paid_tokens(
    coordinator: &str,
    coordinators: &CoordinatorList,
    count: usize,
) -> Vec<Token> {
    let client = NodeClient::new().unwrap();
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    sign_up(
        &client,
        coordinator,
        "ana@example.org",
        "pw",
        &Account::generate(),
        cheap,
    )
    .await
    .unwrap();
    let auth = auth_key(&client, coordinator, "ana@example.org", "pw")
        .await
        .unwrap();
    get_tokens(
        &client,
        coordinator,
        coordinators,
        "ana@example.org",
        auth,
        TokenKind::Paid,
        count,
    )
    .await
    .unwrap()
}

/// What a user paying a node does: the node tells the coordinator it was
/// paid with `token`.
async fn spend(coordinator: &str, node_key: &SigningKey, token: Token) {
    let request = SpendRequest {
        node_id: NodeId::of(&node_key.verifying_key().to_bytes()),
        token,
    };
    let response = reqwest::Client::new()
        .post(format!("{coordinator}{SPEND_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&Signed::sign(node_key, request)).unwrap())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success(), "{}", response.status());
}

/// What the coordinator lists as `node_id`'s class and price, once it lists
/// one, within ten seconds.
async fn listed_price(coordinator: &str, node_id: NodeId) -> (NodeClass, u64) {
    for _ in 0..100 {
        if let Some(listed) = listed_price_now(coordinator, node_id).await {
            return listed;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not price the node");
}

async fn listed_price_now(coordinator: &str, node_id: NodeId) -> Option<(NodeClass, u64)> {
    let snapshot = reqwest::get(format!("{coordinator}/node-list"))
        .await
        .ok()?;
    let snapshot: Signed<NodeSnapshot> =
        serde_json::from_slice(&snapshot.bytes().await.ok()?).ok()?;
    let table = reqwest::get(format!("{coordinator}/prices")).await.ok()?;
    let table: Signed<PriceTable> = serde_json::from_slice(&table.bytes().await.ok()?).ok()?;
    let listed = snapshot
        .body
        .nodes
        .iter()
        .find(|node| node.record.body.node_id == node_id)?;
    let class = table.body.class_of(listed)?;
    Some((class, table.body.price_of(class)?))
}

#[tokio::test]
async fn the_coordinator_answers_a_node_with_what_it_holds_for_it() {
    let (_directory, coordinator, coordinators) =
        start_coordinator(&[("ana@example.org", 5)]).await;
    let node = start_node(&coordinator, 1_000).await;
    let before_paid = ask_earnings(&coordinator, &node.key).await;
    node.register(&coordinator).await;

    for token in paid_tokens(&coordinator, &coordinators, 2).await {
        spend(&coordinator, &node.key, token).await;
    }

    assert_eq!(
        before_paid,
        NodeEarnings {
            held_microtokens: 0,
            released_microtokens: 0,
            credited_microtokens: 0,
            operator_email: None,
        }
    );
    // Each spent token is held for the month, and the operator's email is
    // kept the way accounts are, in lowercase.
    assert_eq!(
        ask_earnings(&coordinator, &node.key).await,
        NodeEarnings {
            held_microtokens: 2_000_000,
            released_microtokens: 0,
            credited_microtokens: 0,
            operator_email: Some("op@example.org".into()),
        }
    );
}

/// Asks `coordinator` what `key`'s node earned, as the dashboard does.
async fn ask_earnings(coordinator: &str, key: &SigningKey) -> NodeEarnings {
    let response = post_earnings_request(coordinator, key, unix_now()).await;
    assert_eq!(response.status(), StatusCode::OK);
    serde_json::from_slice(&response.bytes().await.unwrap()).unwrap()
}

async fn post_earnings_request(
    coordinator: &str,
    signer: &SigningKey,
    signed_at: u64,
) -> reqwest::Response {
    let request = EarningsRequest {
        node_id: NodeId::of(&signer.verifying_key().to_bytes()),
        signed_at,
    };
    post_signed_request(coordinator, signer, request).await
}

async fn post_signed_request(
    coordinator: &str,
    signer: &SigningKey,
    request: EarningsRequest,
) -> reqwest::Response {
    reqwest::Client::new()
        .post(format!("{coordinator}{EARNINGS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&Signed::sign(signer, request)).unwrap())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn a_node_is_shown_the_tokens_it_was_paid_through_its_dashboard() {
    let (_directory, coordinator, coordinators) =
        start_coordinator(&[("ana@example.org", 5)]).await;
    let node = start_node(&coordinator, 1_000).await;
    node.register(&coordinator).await;
    for token in paid_tokens(&coordinator, &coordinators, 3).await {
        spend(&coordinator, &node.key, token).await;
    }

    let earnings = node.get(DASHBOARD_EARNINGS_ROUTE).await;

    assert_eq!(earnings.status(), StatusCode::OK);
    let earnings: TokenEarnings = serde_json::from_slice(&earnings.bytes().await.unwrap()).unwrap();
    assert_eq!(
        earnings,
        TokenEarnings {
            held_microtokens: 3_000_000,
            released_microtokens: 0,
            spendable_microtokens: 0,
            operator_email: Some("op@example.org".into()),
        }
    );
}

#[tokio::test]
async fn a_page_that_polls_does_not_make_the_node_ask_the_coordinator_again() {
    let (_directory, coordinator, coordinators) =
        start_coordinator(&[("ana@example.org", 5)]).await;
    let node = start_node(&coordinator, 1_000).await;
    node.register(&coordinator).await;
    let first = node.get(DASHBOARD_EARNINGS_ROUTE).await;
    let first: TokenEarnings = serde_json::from_slice(&first.bytes().await.unwrap()).unwrap();

    for token in paid_tokens(&coordinator, &coordinators, 1).await {
        spend(&coordinator, &node.key, token).await;
    }
    let second = node.get(DASHBOARD_EARNINGS_ROUTE).await;
    let second: TokenEarnings = serde_json::from_slice(&second.bytes().await.unwrap()).unwrap();

    // The coordinator holds a token's value now, but the node answers from
    // the answer it kept.
    assert_eq!(first.held_microtokens, 0);
    assert_eq!(second, first);
    assert_eq!(
        ask_earnings(&coordinator, &node.key).await.held_microtokens,
        1_000_000
    );
}

#[tokio::test]
async fn a_coordinator_that_cannot_be_reached_is_a_bad_gateway() {
    // A port nothing listens on: bound to find a free one, then dropped.
    let unused = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator = format!("http://{}", unused.local_addr().unwrap());
    drop(unused);
    let node = start_node(&coordinator, 1_000).await;

    let earnings = node.get(DASHBOARD_EARNINGS_ROUTE).await;
    let returns = node.get(RETURNS_ROUTE).await;

    assert_eq!(earnings.status(), StatusCode::BAD_GATEWAY);
    // The price is a number the page can do without.
    assert_eq!(returns.status(), StatusCode::OK);
    let returns: EstimatedReturns =
        serde_json::from_slice(&returns.bytes().await.unwrap()).unwrap();
    assert_eq!(returns.tokens_per_tb_month, None);
}

#[tokio::test]
async fn only_the_node_itself_can_read_its_earnings() {
    let (_directory, coordinator, _coordinators) = start_coordinator(&[]).await;
    let node = start_node(&coordinator, 1_000).await;
    let someone_else = SigningKey::from_bytes(&[9; 32]);

    // Signed by another key, naming the node.
    let impostor = EarningsRequest {
        node_id: node.node_id(),
        signed_at: unix_now(),
    };
    let named = post_signed_request(&coordinator, &someone_else, impostor).await;
    // Signed by the node a day ago, as a recorded request would be.
    let recorded = post_earnings_request(&coordinator, &node.key, unix_now() - 24 * 60 * 60).await;
    let current = post_earnings_request(&coordinator, &node.key, unix_now()).await;

    assert_eq!(named.status(), StatusCode::BAD_REQUEST);
    assert_eq!(recorded.status(), StatusCode::BAD_REQUEST);
    assert_eq!(current.status(), StatusCode::OK);
}

#[tokio::test]
async fn the_estimated_returns_follow_the_coordinators_price_table() {
    let (_directory, coordinator, _coordinators) = start_coordinator(&[]).await;
    let two_tb = 2_000_000_000_000;
    let node = start_node(&coordinator, two_tb).await;
    node.register(&coordinator).await;
    node.store_piece(vec![7u8; 1_000_000]).await;
    // The node asks once it is listed; a node asking sooner is told for a
    // minute that it has no price.
    let (class, price) = listed_price(&coordinator, node.node_id()).await;

    let returns = node.get(RETURNS_ROUTE).await;

    assert_eq!(returns.status(), StatusCode::OK);
    let returns: EstimatedReturns =
        serde_json::from_slice(&returns.bytes().await.unwrap()).unwrap();
    assert_eq!(returns.class, Some(class));
    assert_eq!(returns.tokens_per_tb_month, Some(price));
    assert_eq!(returns.offered_bytes, Some(two_tb));
    assert_eq!(returns.used_bytes, 1_000_000);
    // 2 TB at the price, in millionths of a token.
    assert_eq!(
        returns.estimated_microtokens_per_month_if_full,
        Some(price * 2 * 1_000_000)
    );
    // 1 MB is a millionth of a TB: the price, in millionths of a token.
    assert_eq!(
        returns.estimated_microtokens_per_month_at_current_use,
        Some(price)
    );
    assert!(returns.note.contains("Estimates"));
}

#[tokio::test]
async fn a_change_of_the_offered_space_reaches_the_coordinator() {
    let (_directory, coordinator, _coordinators) = start_coordinator(&[]).await;
    let node = start_node(&coordinator, 1_000_000).await;
    let registration = Registration {
        coordinator: coordinator.clone(),
        url: node.piece_url.clone(),
        operator: "alice".into(),
        network: "AS3320".into(),
        region: "de".into(),
        capacity_bytes: 1_000_000,
        operator_email: None,
    };
    tokio::spawn(register_forever(
        node.key.clone(),
        registration,
        // An hour: only the change makes the node register again.
        Duration::from_secs(60 * 60),
        node.capacity.clone(),
        Arc::new(OperatorEmail::in_memory(None)),
    ));
    wait_for_listed_capacity(&coordinator, node.node_id(), 1_000_000).await;
    // The coordinator takes a record only if it is signed in a later second
    // than the one it holds.
    tokio::time::sleep(Duration::from_millis(1_100)).await;

    let changed = reqwest::Client::new()
        .put(format!("{}{SETTINGS_ROUTE}", node.dashboard_url))
        .header("cookie", &node.cookie)
        .header("content-type", "application/json")
        .body(
            serde_json::to_vec(&SettingsUpdate {
                capacity_bytes: 9_000_000,
            })
            .unwrap(),
        )
        .send()
        .await
        .unwrap();

    assert_eq!(changed.status(), StatusCode::OK);
    let answer: OperatorSettings = serde_json::from_slice(&changed.bytes().await.unwrap()).unwrap();
    assert_eq!(answer.capacity_bytes, Some(9_000_000));
    wait_for_listed_capacity(&coordinator, node.node_id(), 9_000_000).await;
}

/// The key the coordinator in `directory` signs with.
fn coordinator_signing_key(directory: &TempDir) -> SigningKey {
    let text = std::fs::read_to_string(directory.path().join("coordinator.key")).unwrap();
    let mut seed = [0u8; 32];
    hex::decode_to_slice(text.trim(), &mut seed).unwrap();
    SigningKey::from_bytes(&seed)
}

/// Waits until the coordinator publishes a node list, which is what a node
/// learns the coordinator's key from.
async fn wait_for_a_node_list(coordinator: &str) {
    for _ in 0..100 {
        let answered = reqwest::get(format!("{coordinator}/node-list")).await;
        if answered.is_ok_and(|response| response.status().is_success()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator published no node list");
}

fn repair_mark(key: &SigningKey, piece: &[u8], node_id: NodeId) -> Signed<RepairMark> {
    Signed::sign(
        key,
        RepairMark {
            piece_id: PieceId::of(piece),
            node_id,
            issued_at: unix_now(),
        },
    )
}

#[tokio::test]
async fn a_repair_the_coordinator_signed_is_counted_apart_from_other_stores() {
    let (coordinator_directory, coordinator, _) = start_coordinator(&[]).await;
    wait_for_a_node_list(&coordinator).await;
    let node = start_node(&coordinator, 1_000_000).await;
    let coordinator_key = coordinator_signing_key(&coordinator_directory);
    let forger = SigningKey::from_bytes(&[5; 32]);
    let client = NodeClient::new().unwrap();
    let lease = Duration::from_secs(3600);
    let repaired = vec![1u8; 300];
    let forged = vec![2u8; 300];
    let replayed = vec![3u8; 300];
    let by_a_user = vec![4u8; 300];

    // A repair with the coordinator's mark.
    let mark = repair_mark(&coordinator_key, &repaired, node.node_id());
    client
        .put_repair(
            &node.piece_url,
            &PieceId::of(&repaired),
            repaired,
            lease,
            &mark,
        )
        .await
        .unwrap();
    // A user claiming a repair with a mark of their own.
    let mark = repair_mark(&forger, &forged, node.node_id());
    client
        .put_repair(&node.piece_url, &PieceId::of(&forged), forged, lease, &mark)
        .await
        .unwrap();
    // A user reusing the coordinator's mark of the first piece on another.
    let mark = repair_mark(&coordinator_key, b"the repaired piece", node.node_id());
    client
        .put_repair(
            &node.piece_url,
            &PieceId::of(&replayed),
            replayed,
            lease,
            &mark,
        )
        .await
        .unwrap();
    // A user storing a piece the usual way.
    node.store_piece(by_a_user).await;

    let answer = node.get(ACTIVITY_ROUTE).await;
    let activity: NodeActivity = serde_json::from_slice(&answer.bytes().await.unwrap()).unwrap();
    assert_eq!(activity.totals.repairs_received, 1);
    assert_eq!(activity.totals.pieces_stored, 3);
}

/// Waits until the coordinator's node list has `node_id` with `capacity_bytes`.
async fn wait_for_listed_capacity(coordinator: &str, node_id: NodeId, capacity_bytes: u64) {
    for _ in 0..100 {
        if let Ok(response) = reqwest::get(format!("{coordinator}/node-list")).await
            && let Ok(body) = response.bytes().await
            && let Ok(snapshot) = serde_json::from_slice::<Signed<NodeSnapshot>>(&body)
            && snapshot.body.nodes.iter().any(|node| {
                node.record.body.node_id == node_id
                    && node.record.body.capacity_bytes == capacity_bytes
            })
        {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not list the node with {capacity_bytes} bytes");
}
