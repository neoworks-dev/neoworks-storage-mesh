//! A coordinator that announces it leaves: the announcement reaches clients
//! through the coordinator list, and an account takes its balance out before
//! the date, into its wallet, and not after it.

mod test_nodes;

use std::time::Duration;

use mesh_client::NodeClient;
use mesh_client::account::Account;
use mesh_client::coordinator_list::update;
use mesh_client::index::{Index, Session, unix_now};
use mesh_client::leaving_coordinators::{
    RESCUE_WINDOW_SECONDS, RescueOutcome, rescue_balances, rescue_into_wallet,
};
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::tokens::{balance, token_key};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::sign_in::KdfParams;
use mesh_core::tokens::TokenKind;
use mesh_node::NodeSettings;
use tempfile::TempDir;
use test_nodes::{TestNode, node_list, start_nodes};
use tokio::net::TcpListener;

const EMAIL: &str = "ana@example.org";
const PASSWORD: &str = "pw";
const DAY_SECONDS: u64 = 24 * 60 * 60;

/// Cheap enough for a test to sign up twice.
const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
};

/// Two running coordinators, one of which announces it leaves, and nodes for
/// the index.
struct Network {
    _directories: Vec<TempDir>,
    nodes: Vec<TestNode>,
    leaving_url: String,
    staying_url: String,
    /// The list clients start with: both coordinators, nobody leaving.
    starting: CoordinatorList,
}

/// How many paid tokens `ana` holds at the coordinator that is leaving, and
/// at the one that stays.
const LEAVING_BALANCE: u64 = 5;
const STAYING_BALANCE: u64 = 3;

/// Starts both coordinators with `ana` signed up and holding a balance at
/// each, and has both sign and serve the change that announces the first
/// leaves at `leaves_at`.
async fn start(leaves_at: u64) -> Network {
    let leaving_directory = tempfile::tempdir().unwrap();
    let staying_directory = tempfile::tempdir().unwrap();
    let leaving = CoordinatorData::open(leaving_directory.path()).unwrap();
    let staying = CoordinatorData::open(staying_directory.path()).unwrap();
    leaving.credit(EMAIL, LEAVING_BALANCE).await.unwrap();
    staying.credit(EMAIL, STAYING_BALANCE).await.unwrap();
    let leaving_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let staying_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let leaving_url = format!("http://{}", leaving_listener.local_addr().unwrap());
    let staying_url = format!("http://{}", staying_listener.local_addr().unwrap());
    let starting = CoordinatorList {
        version: 1,
        coordinators: vec![
            ListedCoordinator {
                key: leaving.public_key(),
                url: leaving_url.clone(),
                leaving_at: None,
            },
            ListedCoordinator {
                key: staying.public_key(),
                url: staying_url.clone(),
                leaving_at: None,
            },
        ],
    };
    let mut announced = starting.clone();
    announced.version = 2;
    announced.coordinators[0].leaving_at = Some(leaves_at);
    // Both coordinators sign: the first list has two, so a majority is both.
    let by_leaving = leaving.sign_list_change(announced.clone(), None).unwrap();
    let change = staying
        .sign_list_change(announced, Some(by_leaving))
        .unwrap();
    for data in [&leaving, &staying] {
        data.add_list_change(&change, Some(&starting))
            .await
            .unwrap();
    }
    let settings = CoordinatorSettings {
        publish_interval: Duration::from_secs(60),
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(
        leaving_listener,
        leaving,
        settings.clone(),
    ));
    tokio::spawn(mesh_coordinator::serve(staying_listener, staying, settings));
    let client = NodeClient::new().unwrap();
    for url in [&leaving_url, &staying_url] {
        sign_up(&client, url, EMAIL, PASSWORD, &Account::generate(), CHEAP)
            .await
            .unwrap();
    }
    Network {
        _directories: vec![leaving_directory, staying_directory],
        nodes: start_nodes(NodeSettings::default()).await,
        leaving_url,
        staying_url,
        starting,
    }
}

/// The list a client ends up with after asking the staying coordinator for
/// changes, as `mesh` does before any command.
async fn list_a_client_takes(network: &Network) -> CoordinatorList {
    let kept = tempfile::tempdir().unwrap();
    let client = NodeClient::new().unwrap();
    let updated = update(
        &client,
        &network.staying_url,
        &network.starting,
        &kept.path().join("mesh-coordinators.json"),
    )
    .await
    .unwrap();
    assert!(updated.problem.is_none());
    updated.list
}

/// How many paid tokens `ana` can still take at `coordinator`.
async fn balance_at(coordinator: &str) -> u64 {
    let client = NodeClient::new().unwrap();
    let auth = auth_key(&client, coordinator, EMAIL, PASSWORD)
        .await
        .unwrap();
    balance(&client, coordinator, EMAIL, auth).await.unwrap()
}

/// An account's session on the nodes of `network`.
fn session<'a>(
    client: &'a NodeClient,
    list: &'a mesh_client::NodeList,
    account: &'a Account,
    coordinators: &'a CoordinatorList,
) -> Session<'a> {
    Session {
        client,
        list,
        account,
        device: "laptop".into(),
        lease: Duration::from_secs(DAY_SECONDS),
        coordinators: Some(coordinators),
    }
}

#[tokio::test]
async fn the_announcement_reaches_a_client_through_the_coordinator_list() {
    let leaves_at = unix_now() + 3 * DAY_SECONDS;
    let network = start(leaves_at).await;

    let list = list_a_client_takes(&network).await;

    assert!(network.starting.leaving().is_empty());
    let leaving = list.leaving();
    assert_eq!(leaving.len(), 1);
    assert_eq!(leaving[0].0.url, network.leaving_url);
    assert_eq!(leaving[0].1, leaves_at);
}

#[tokio::test]
async fn the_balance_is_taken_into_the_wallet_before_the_date() {
    let now = unix_now();
    let network = start(now + 3 * DAY_SECONDS).await;
    let list = list_a_client_takes(&network).await;
    let client = NodeClient::new().unwrap();
    let nodes = node_list(&network.nodes);
    let account = Account::generate();
    let session = session(&client, &nodes, &account, &list);
    let mut index = Index::default();

    let rescues = rescue_into_wallet(&mut index, &session, &list, EMAIL, PASSWORD, now)
        .await
        .unwrap();

    assert_eq!(rescues.len(), 1);
    assert_eq!(rescues[0].coordinator.url, network.leaving_url);
    let RescueOutcome::Taken { tokens } = &rescues[0].outcome else {
        panic!("expected the balance to be taken, got {:?}", rescues[0]);
    };
    assert_eq!(tokens.len() as u64, LEAVING_BALANCE);
    // The wallet holds the tokens, and they are signed by the leaving
    // coordinator's key, so nodes take them.
    let wallet = index.wallet().unwrap();
    assert_eq!(wallet.tokens().len() as u64, LEAVING_BALANCE);
    let key = token_key(&client, &network.leaving_url, &list, TokenKind::Paid)
        .await
        .unwrap();
    assert!(
        wallet
            .tokens()
            .iter()
            .all(|token| token.kind == TokenKind::Paid && token.is_signed_by(&key.public_key))
    );
    // Nothing is left there, and the coordinator that stays was not touched.
    assert_eq!(balance_at(&network.leaving_url).await, 0);
    assert_eq!(balance_at(&network.staying_url).await, STAYING_BALANCE);
}

#[tokio::test]
async fn a_second_run_finds_nothing_left_to_take() {
    let now = unix_now();
    let network = start(now + 3 * DAY_SECONDS).await;
    let list = list_a_client_takes(&network).await;
    let client = NodeClient::new().unwrap();

    rescue_balances(&client, &list, EMAIL, PASSWORD, now).await;
    let again = rescue_balances(&client, &list, EMAIL, PASSWORD, now + DAY_SECONDS).await;

    assert!(matches!(
        &again[0].outcome,
        RescueOutcome::Taken { tokens } if tokens.is_empty()
    ));
}

#[tokio::test]
async fn after_the_date_nothing_is_attempted() {
    let leaves_at = unix_now() + 3 * DAY_SECONDS;
    let network = start(leaves_at).await;
    let list = list_a_client_takes(&network).await;
    let client = NodeClient::new().unwrap();
    let nodes = node_list(&network.nodes);
    let account = Account::generate();
    let session = session(&client, &nodes, &account, &list);
    let mut index = Index::default();

    let rescues = rescue_into_wallet(&mut index, &session, &list, EMAIL, PASSWORD, leaves_at)
        .await
        .unwrap();

    assert!(matches!(rescues[0].outcome, RescueOutcome::AlreadyLeft));
    assert!(index.wallet().unwrap().tokens().is_empty());
    assert_eq!(balance_at(&network.leaving_url).await, LEAVING_BALANCE);
}

#[tokio::test]
async fn a_date_beyond_the_window_is_reported_but_nothing_is_taken_yet() {
    let now = unix_now();
    let network = start(now + RESCUE_WINDOW_SECONDS + DAY_SECONDS).await;
    let list = list_a_client_takes(&network).await;
    let client = NodeClient::new().unwrap();

    let rescues = rescue_balances(&client, &list, EMAIL, PASSWORD, now).await;

    assert!(matches!(
        rescues[0].outcome,
        RescueOutcome::TooEarly {
            balance: LEAVING_BALANCE
        }
    ));
    assert_eq!(balance_at(&network.leaving_url).await, LEAVING_BALANCE);

    // A day later the date is inside the window, and the balance comes out.
    let later = rescue_balances(&client, &list, EMAIL, PASSWORD, now + DAY_SECONDS).await;
    assert!(matches!(
        &later[0].outcome,
        RescueOutcome::Taken { tokens } if tokens.len() as u64 == LEAVING_BALANCE
    ));
}

#[tokio::test]
async fn coordinators_that_announce_nothing_are_left_alone() {
    let network = start(unix_now() + 3 * DAY_SECONDS).await;
    let client = NodeClient::new().unwrap();

    // The list before the announcement has nobody leaving.
    let rescues = rescue_balances(&client, &network.starting, EMAIL, PASSWORD, unix_now()).await;

    assert!(rescues.is_empty());
    assert_eq!(balance_at(&network.leaving_url).await, LEAVING_BALANCE);
    assert_eq!(balance_at(&network.staying_url).await, STAYING_BALANCE);
}

#[tokio::test]
async fn a_leaving_coordinator_that_does_not_answer_is_reported_as_failed() {
    let dead = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_url = format!("http://{}", dead.local_addr().unwrap());
    drop(dead);
    let now = unix_now();
    let list = CoordinatorList {
        version: 2,
        coordinators: vec![ListedCoordinator {
            key: CoordinatorKey([1; 32]),
            url: dead_url,
            leaving_at: Some(now + DAY_SECONDS),
        }],
    };
    let client = NodeClient::new().unwrap();

    let rescues = rescue_balances(&client, &list, EMAIL, PASSWORD, now).await;

    assert!(matches!(
        &rescues[0].outcome,
        RescueOutcome::Failed { taken, left: None, .. } if taken.is_empty()
    ));
}
