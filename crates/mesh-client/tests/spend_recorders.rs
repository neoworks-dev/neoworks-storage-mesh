//! A token's spend recorded at three coordinators: a node takes a token
//! while its issuer is offline, a token pays only one node, a node whose first
//! try failed can try again, and allowance tokens still need their issuer.
//! An issuer that comes back takes in the spends recorded meanwhile, checks
//! them itself, and does not answer new spends before. While it runs it reads
//! the other coordinators again, takes in the spends its own request missed,
//! and credits operators only for spends a recorder confirms.

mod test_nodes;

use std::net::SocketAddr;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mesh_client::account::Account;
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::tabs::new_tab_name;
use mesh_client::token_keys::read_token_keys;
use mesh_client::tokens::get_tokens;
use mesh_client::{NodeClient, NodeList, NodeRequestError};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::NodeId;
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::tokens::{
    MICROTOKENS_PER_TOKEN, RECORD_ROUTE, RECORDED_SPENDS_ROUTE, RecordedSpends,
    RecordedSpendsQuery, SPEND_ROUTE, SpendRequest, SpendResponse, Token, TokenKind,
    spend_recorders,
};
use mesh_node::{NodeSettings, Registration, TokenSettings, register};
use reqwest::StatusCode;
use rusqlite::{Connection, OpenFlags};
use tempfile::TempDir;
use test_nodes::{TestNode, start_nodes};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// One coordinator of the mesh under test.
struct RunningCoordinator {
    directory: TempDir,
    address: SocketAddr,
    settings: CoordinatorSettings,
    task: Option<JoinHandle<()>>,
}

/// Coordinators that share spends, and nodes that take their tokens and are
/// registered at every one of them.
struct Mesh {
    coordinators: Vec<RunningCoordinator>,
    list: CoordinatorList,
    nodes: Vec<TestNode>,
    client: NodeClient,
    auth: [u8; 32],
}

/// Starts `count` coordinators that publish every 100 ms, six nodes that take
/// the coordinators' tokens, and an account `ana@example.org` at the first
/// coordinator with a balance of 50 tokens. The first coordinator also runs
/// the first node, which takes allowance tokens.
async fn start_mesh(count: usize) -> Mesh {
    let mut started = Vec::new();
    let mut listed = Vec::new();
    for index in 0..count {
        let directory = tempfile::tempdir().unwrap();
        let data = CoordinatorData::open(directory.path()).unwrap();
        if index == 0 {
            data.credit("ana@example.org", 50).await.unwrap();
        }
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        listed.push(ListedCoordinator {
            key: data.public_key(),
            url: format!("http://{address}"),
        });
        started.push((directory, data, listener, address));
    }
    let list = CoordinatorList {
        version: 1,
        coordinators: listed,
    };
    let nodes = start_nodes(NodeSettings {
        require_tokens: Some(TokenSettings {
            coordinators: list.clone(),
            price_coordinator: list.coordinators[0].url.clone(),
        }),
        ..NodeSettings::default()
    })
    .await;
    let mut coordinators = Vec::new();
    for (index, (directory, data, listener, address)) in started.into_iter().enumerate() {
        let settings = CoordinatorSettings {
            publish_interval: Duration::from_millis(100),
            // The coordinators' own audits spend tokens at start, before the
            // issuers have filed their keys; the tests should not wait for
            // that miss to be forgotten.
            issuer_key_retry: Duration::from_millis(200),
            // A coordinator that restarts while the others are down asks
            // them again quickly once they are back.
            catch_up_retry: Duration::from_millis(200),
            coordinators: Some(list.clone()),
            own_nodes: if index == 0 {
                vec![nodes[0].id]
            } else {
                vec![]
            },
            ..CoordinatorSettings::default()
        };
        let task = spawn_coordinator(listener, data, settings.clone());
        coordinators.push(RunningCoordinator {
            directory,
            address,
            settings,
            task: Some(task),
        });
    }
    register_nodes_everywhere(&list, &nodes).await;
    let client = NodeClient::new().unwrap();
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    let first_url = &list.coordinators[0].url;
    sign_up(
        &client,
        first_url,
        "ana@example.org",
        "pw",
        &Account::generate(),
        cheap,
    )
    .await
    .unwrap();
    let auth = auth_key(&client, first_url, "ana@example.org", "pw")
        .await
        .unwrap();
    let mesh = Mesh {
        coordinators,
        list,
        nodes,
        client,
        auth,
    };
    for index in 0..count {
        mesh.wait_until_listing_all_nodes(index).await;
    }
    mesh
}

fn spawn_coordinator(
    listener: TcpListener,
    data: CoordinatorData,
    settings: CoordinatorSettings,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _ = mesh_coordinator::serve(listener, data, settings).await;
    })
}

/// Registers every node at every coordinator on `list`.
async fn register_nodes_everywhere(list: &CoordinatorList, nodes: &[TestNode]) {
    let http = reqwest::Client::new();
    for coordinator in &list.coordinators {
        for (index, node) in nodes.iter().enumerate() {
            let registration = Registration {
                coordinator: coordinator.url.clone(),
                url: node.url.clone(),
                operator: format!("operator-{index}"),
                network: format!("network-{index}"),
                region: "de".into(),
                capacity_bytes: 1 << 40,
                operator_email: None,
            };
            register(&http, &node.key, &registration).await.unwrap();
        }
    }
}

impl Mesh {
    fn url(&self, index: usize) -> &str {
        &self.list.coordinators[index].url
    }

    fn issuer(&self) -> CoordinatorKey {
        self.list.coordinators[0].key
    }

    /// Waits until the coordinator `index` lists every node, within ten
    /// seconds, and returns its node list.
    async fn wait_until_listing_all_nodes(&self, index: usize) -> NodeList {
        for _ in 0..100 {
            let fetched = NodeList::fetch(&self.client, self.url(index), &self.list).await;
            if let Ok((list, _)) = fetched {
                if list.nodes.len() == self.nodes.len() {
                    return list;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("coordinator {index} never listed all nodes");
    }

    /// `count` tokens of `kind` from the first coordinator, the issuer.
    async fn tokens(&self, kind: TokenKind, count: usize) -> Vec<Token> {
        get_tokens(
            &self.client,
            self.url(0),
            &self.list,
            "ana@example.org",
            self.auth,
            kind,
            count,
        )
        .await
        .unwrap()
    }

    /// Waits until the issuer has filed its token keys on the nodes, which
    /// is what the other recorders check its tokens against.
    async fn wait_for_token_keys(&self) {
        let list = self.wait_until_listing_all_nodes(1).await;
        for _ in 0..100 {
            if read_token_keys(&self.client, &list, &self.issuer())
                .await
                .is_ok()
            {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the issuer never filed its token keys");
    }

    /// Stops the coordinator `index`: its port refuses connections.
    async fn stop(&mut self, index: usize) {
        let task = self.coordinators[index].task.take().unwrap();
        task.abort();
        // Waiting for the task makes sure its listener is closed.
        let _ = task.await;
    }

    /// Starts the stopped coordinator `index` again on its address, with the
    /// data it had, and waits until it lists every node.
    async fn restart(&mut self, index: usize) {
        let coordinator = &mut self.coordinators[index];
        let data = CoordinatorData::open(coordinator.directory.path()).unwrap();
        let listener = TcpListener::bind(coordinator.address).await.unwrap();
        let task = spawn_coordinator(listener, data, coordinator.settings.clone());
        coordinator.task = Some(task);
        self.wait_until_listing_all_nodes(index).await;
    }

    /// Waits until the coordinator `index` answers spends of paid tokens
    /// again after a restart, within ten seconds, by spending `probe` there
    /// for the last node. The probe is spent by it from then on.
    async fn wait_until_taking_paid_spends(&self, index: usize, probe: &Token) {
        let request = signed_spend(&self.nodes[5].key, probe);
        let http = reqwest::Client::new();
        for _ in 0..100 {
            let (status, _) = post_spend(&http, self.url(index), SPEND_ROUTE, &request).await;
            if status == StatusCode::OK {
                return;
            }
            assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("coordinator {index} never took paid spends again");
    }

    /// How many tokens' earnings the coordinator `index` holds for the node
    /// of `key`, which it counts as zero while its database is busy.
    fn earnings_held_for(&self, index: usize, key: &SigningKey) -> usize {
        let path = self.coordinators[index].directory.path();
        let flags = OpenFlags::SQLITE_OPEN_READ_ONLY;
        let Ok(connection) = Connection::open_with_flags(path.join("earnings.sqlite3"), flags)
        else {
            return 0;
        };
        let node_id = NodeId::of(&key.verifying_key().to_bytes());
        connection
            .query_row(
                "SELECT COUNT(*) FROM held WHERE node_id = ?1",
                [node_id.to_string()],
                |row| row.get(0),
            )
            .unwrap_or(0)
    }

    /// Waits until the coordinator `index` holds earnings of `count` tokens
    /// for the node of `key`, within ten seconds.
    async fn wait_for_earnings(&self, index: usize, key: &SigningKey, count: usize) {
        for _ in 0..100 {
            if self.earnings_held_for(index, key) == count {
                return;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("coordinator {index} never held earnings of {count} tokens for the node");
    }

    /// Pays a new tab on the node `node` with `tokens`.
    async fn pay(
        &self,
        node: usize,
        tokens: &[Token],
    ) -> Result<mesh_core::tabs::TabResponse, NodeRequestError> {
        self.client
            .pay_tab(&self.nodes[node].url, &new_tab_name(), tokens)
            .await
    }
}

/// Whether `result` is a node answering that no token was valid and unspent.
fn is_payment_required<T>(result: &Result<T, NodeRequestError>) -> bool {
    matches!(
        result,
        Err(NodeRequestError::Refused {
            status: StatusCode::PAYMENT_REQUIRED,
            ..
        })
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_pays_a_node_while_its_issuer_is_stopped() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 1).await;
    mesh.wait_for_token_keys().await;
    mesh.stop(0).await;

    let tab = mesh.pay(1, &tokens).await.unwrap();

    assert_eq!(tab.balance_microtokens, MICROTOKENS_PER_TOKEN);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_token_pays_one_node_once_whichever_recorders_are_up() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 2).await;
    mesh.wait_for_token_keys().await;

    // With every coordinator up.
    mesh.pay(1, &tokens[..1]).await.unwrap();
    let to_another_node = mesh.pay(2, &tokens[..1]).await;
    let to_the_same_node_again = mesh.pay(1, &tokens[..1]).await;
    assert!(is_payment_required(&to_another_node));
    assert!(is_payment_required(&to_the_same_node_again));

    // With the issuer stopped, the other two recorders hold the same line.
    mesh.stop(0).await;
    mesh.pay(1, &tokens[1..]).await.unwrap();
    let to_another_node = mesh.pay(2, &tokens[1..]).await;
    let to_the_same_node_again = mesh.pay(1, &tokens[1..]).await;
    assert!(is_payment_required(&to_another_node));
    assert!(is_payment_required(&to_the_same_node_again));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_node_that_was_refused_for_lack_of_recorders_can_try_the_same_token_again() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 1).await;
    mesh.wait_for_token_keys().await;
    mesh.stop(1).await;
    mesh.stop(2).await;

    // Only the issuer answers: one of three is no majority, but the issuer
    // has now recorded the node's spend.
    let first_try = mesh.pay(1, &tokens).await;
    assert!(is_payment_required(&first_try));

    // The issuer says "spent now" again to the same node, which together
    // with the recorder that is back makes two of three.
    mesh.restart(1).await;
    let mut retry = mesh.pay(1, &tokens).await;
    for _ in 0..50 {
        if retry.is_ok() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
        retry = mesh.pay(1, &tokens).await;
    }

    assert_eq!(retry.unwrap().balance_microtokens, MICROTOKENS_PER_TOKEN);
    // Another node still finds the token spent.
    assert!(is_payment_required(&mesh.pay(2, &tokens).await));
}

#[tokio::test(flavor = "multi_thread")]
async fn allowance_tokens_are_taken_only_while_their_issuer_is_up() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Allowance, 2).await;
    mesh.wait_for_token_keys().await;

    // The first node is run by the issuer, so it takes them.
    mesh.pay(0, &tokens[..1]).await.unwrap();

    // The other two coordinators do not record allowance tokens, so with the
    // issuer stopped there is nobody to say they were spent now.
    mesh.stop(0).await;
    let result = mesh.pay(0, &tokens[1..]).await;
    assert!(is_payment_required(&result));
}

/// The spend request of `token` that the node with `key` signs.
fn signed_spend(key: &SigningKey, token: &Token) -> Signed<SpendRequest> {
    let body = SpendRequest {
        node_id: NodeId::of(&key.verifying_key().to_bytes()),
        token: token.clone(),
    };
    Signed::sign(key, body)
}

/// Posts `request` to `route` at `url` and returns the status and whether
/// the answer said the token was spent now.
async fn post_spend(
    client: &reqwest::Client,
    url: &str,
    route: &str,
    request: &Signed<SpendRequest>,
) -> (StatusCode, Option<bool>) {
    let response = client
        .post(format!("{url}{route}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(request).unwrap())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let answer = response.bytes().await.unwrap();
    let spent_now = serde_json::from_slice::<SpendResponse>(&answer)
        .ok()
        .map(|answer| answer.spent_now);
    (status, spent_now)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_coordinator_records_only_tokens_it_is_a_recorder_of() {
    // Four coordinators, so that a token has one that is not a recorder.
    let mesh = start_mesh(4).await;
    let paid = mesh.tokens(TokenKind::Paid, 1).await.remove(0);
    let allowance = mesh.tokens(TokenKind::Allowance, 1).await.remove(0);
    mesh.wait_for_token_keys().await;
    let recorders = spend_recorders(&paid, &mesh.list);
    assert_eq!(recorders.len(), 3);
    let non_recorder = mesh
        .list
        .coordinators
        .iter()
        .find(|coordinator| {
            !recorders
                .iter()
                .any(|recorder| recorder.key == coordinator.key)
        })
        .unwrap();
    let recorder = recorders[1];
    let http = reqwest::Client::new();
    let node = &mesh.nodes[1].key;

    // The issuer takes spends at its own route, not as a record.
    let at_issuer = post_spend(
        &http,
        &recorders[0].url,
        RECORD_ROUTE,
        &signed_spend(node, &paid),
    )
    .await;
    assert_eq!(at_issuer.0, StatusCode::BAD_REQUEST);
    // A coordinator the token does not rank would keep records nobody asks
    // for.
    let at_other = post_spend(
        &http,
        &non_recorder.url,
        RECORD_ROUTE,
        &signed_spend(node, &paid),
    )
    .await;
    assert_eq!(at_other.0, StatusCode::FORBIDDEN);
    // An allowance token is recorded at its issuer alone.
    let allowance_at_recorder = post_spend(
        &http,
        &recorder.url,
        RECORD_ROUTE,
        &signed_spend(node, &allowance),
    )
    .await;
    assert_eq!(allowance_at_recorder.0, StatusCode::FORBIDDEN);
    // A token whose signature does not hold, and a request another key
    // signed.
    let mut forged = paid.clone();
    forged.signature[0] ^= 1;
    let forged_at_recorder = post_spend(
        &http,
        &recorder.url,
        RECORD_ROUTE,
        &signed_spend(node, &forged),
    )
    .await;
    assert_eq!(forged_at_recorder.0, StatusCode::BAD_REQUEST);
    let mut not_by_that_node = signed_spend(node, &paid);
    not_by_that_node.body.node_id = mesh.nodes[2].id;
    let impostor = post_spend(&http, &recorder.url, RECORD_ROUTE, &not_by_that_node).await;
    assert_eq!(impostor.0, StatusCode::BAD_REQUEST);

    // The first node to record a token has it, and may record it again; the
    // next node finds it spent.
    let request = signed_spend(node, &paid);
    let first = post_spend(&http, &recorder.url, RECORD_ROUTE, &request).await;
    let again = post_spend(&http, &recorder.url, RECORD_ROUTE, &request).await;
    let other = signed_spend(&mesh.nodes[2].key, &paid);
    let by_another_node = post_spend(&http, &recorder.url, RECORD_ROUTE, &other).await;
    assert_eq!(first, (StatusCode::OK, Some(true)));
    assert_eq!(again, (StatusCode::OK, Some(true)));
    assert_eq!(by_another_node, (StatusCode::OK, Some(false)));

    // The issuer answers the same way at its own route, and does not take
    // the same token a second time from another node either.
    let at_issuer_first = post_spend(&http, &recorders[0].url, SPEND_ROUTE, &request).await;
    let at_issuer_other = post_spend(&http, &recorders[0].url, SPEND_ROUTE, &other).await;
    assert_eq!(at_issuer_first, (StatusCode::OK, Some(true)));
    assert_eq!(at_issuer_other, (StatusCode::OK, Some(false)));
}

/// Posts a query for recorded spends, signed with `key`, to the coordinator at
/// `url` and returns the status and the spends it answered with.
async fn ask_for_recorded_spends(
    url: &str,
    key: &SigningKey,
    recorder: CoordinatorKey,
) -> (StatusCode, Option<RecordedSpends>) {
    let query = RecordedSpendsQuery {
        recorder,
        since: 0,
        after: 0,
        signed_at: SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_secs(),
    };
    let response = reqwest::Client::new()
        .post(format!("{url}{RECORDED_SPENDS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&Signed::sign(key, query)).unwrap())
        .send()
        .await
        .unwrap();
    let status = response.status();
    let answer = response.bytes().await.unwrap();
    (status, serde_json::from_slice(&answer).ok())
}

#[tokio::test(flavor = "multi_thread")]
async fn recorded_spends_are_only_handed_to_the_coordinators_they_are_recorded_for() {
    let mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 1).await;
    mesh.wait_for_token_keys().await;
    mesh.pay(1, &tokens).await.unwrap();
    let recorder = &mesh.list.coordinators[1];

    // A node, which is not a coordinator, cannot read who was paid.
    let by_a_node = ask_for_recorded_spends(&recorder.url, &mesh.nodes[1].key, recorder.key).await;
    assert_eq!(by_a_node.0, StatusCode::FORBIDDEN);
    assert!(by_a_node.1.is_none());
}

#[tokio::test(flavor = "multi_thread")]
async fn an_issuer_that_was_stopped_takes_in_the_spends_nodes_made_while_it_was_away() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 3).await;
    mesh.wait_for_token_keys().await;
    mesh.stop(0).await;
    // Two of three recorders say it was spent, without the issuer.
    mesh.pay(1, &tokens[..1]).await.unwrap();

    mesh.restart(0).await;
    mesh.wait_until_taking_paid_spends(0, &tokens[2]).await;

    // Asked directly, the issuer now knows which node has the token, as it
    // would have had it been up.
    let http = reqwest::Client::new();
    let from_another_node = signed_spend(&mesh.nodes[2].key, &tokens[0]);
    let from_the_same_node = signed_spend(&mesh.nodes[1].key, &tokens[0]);
    let another_node = post_spend(&http, mesh.url(0), SPEND_ROUTE, &from_another_node).await;
    let same_node = post_spend(&http, mesh.url(0), SPEND_ROUTE, &from_the_same_node).await;
    assert_eq!(another_node, (StatusCode::OK, Some(false)));
    assert_eq!(same_node, (StatusCode::OK, Some(true)));
    // A token nobody spent is still free to spend.
    let unspent = signed_spend(&mesh.nodes[2].key, &tokens[1]);
    let fresh = post_spend(&http, mesh.url(0), SPEND_ROUTE, &unspent).await;
    assert_eq!(fresh, (StatusCode::OK, Some(true)));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_returning_issuer_takes_no_paid_spends_until_it_has_heard_from_the_others() {
    let mut mesh = start_mesh(3).await;
    let paid = mesh.tokens(TokenKind::Paid, 2).await;
    let allowance = mesh.tokens(TokenKind::Allowance, 1).await;
    mesh.wait_for_token_keys().await;
    mesh.stop(0).await;
    mesh.pay(1, &paid[..1]).await.unwrap();
    mesh.stop(1).await;
    mesh.stop(2).await;

    // The issuer is back, but no other coordinator can say what was spent.
    mesh.restart(0).await;
    let http = reqwest::Client::new();
    let another_node = signed_spend(&mesh.nodes[2].key, &paid[0]);
    let too_early = post_spend(&http, mesh.url(0), SPEND_ROUTE, &another_node).await;
    assert_eq!(too_early.0, StatusCode::SERVICE_UNAVAILABLE);
    // An allowance token is recorded nowhere else, so it need not wait.
    let own_node = signed_spend(&mesh.nodes[0].key, &allowance[0]);
    let allowance_spend = post_spend(&http, mesh.url(0), SPEND_ROUTE, &own_node).await;
    assert_eq!(allowance_spend, (StatusCode::OK, Some(true)));

    // One recorder back is enough to know every spend that two of three
    // said was made: it was recorded at both of the token's other recorders.
    mesh.restart(1).await;
    mesh.wait_until_taking_paid_spends(0, &paid[1]).await;
    let after = post_spend(&http, mesh.url(0), SPEND_ROUTE, &another_node).await;
    assert_eq!(after, (StatusCode::OK, Some(false)));
}

/// Serves `spends` to any request on `listener`, as a recorder that is not
/// what it says it is would.
fn serve_canned_spends(listener: TcpListener, spends: &RecordedSpends) -> JoinHandle<()> {
    let body = serde_json::to_string(spends).unwrap();
    let app = axum::Router::new().fallback(axum::routing::post(move || {
        let body = body.clone();
        async move { ([("content-type", "application/json")], body) }
    }));
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_returning_issuer_does_not_believe_recorders_that_hand_over_forged_spends() {
    let mut mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 4).await;
    mesh.wait_for_token_keys().await;
    mesh.stop(0).await;
    mesh.stop(1).await;
    mesh.stop(2).await;

    // The two other recorders hand over one honest spend, one whose token
    // signature was changed, and one whose request was changed after the
    // node signed it.
    let honest = signed_spend(&mesh.nodes[1].key, &tokens[0]);
    let mut bad_token = tokens[1].clone();
    bad_token.signature[0] ^= 1;
    let bad_token_spend = signed_spend(&mesh.nodes[1].key, &bad_token);
    let mut changed_request = signed_spend(&mesh.nodes[1].key, &tokens[2]);
    changed_request.body.node_id = mesh.nodes[2].id;
    let page = RecordedSpends {
        spends: vec![honest, bad_token_spend, changed_request],
        next: None,
    };
    let mut fakes = Vec::new();
    for index in [1, 2] {
        let address = mesh.coordinators[index].address;
        let listener = TcpListener::bind(address).await.unwrap();
        fakes.push(serve_canned_spends(listener, &page));
    }

    mesh.restart(0).await;
    mesh.wait_until_taking_paid_spends(0, &tokens[3]).await;

    // The genuine spend is in, so another node finds the token spent. The
    // others were not, so the real spends of those tokens still go through.
    let http = reqwest::Client::new();
    let url = mesh.url(0);
    let taken_in = signed_spend(&mesh.nodes[2].key, &tokens[0]);
    let after_bad_token = signed_spend(&mesh.nodes[2].key, &tokens[1]);
    let after_changed_request = signed_spend(&mesh.nodes[2].key, &tokens[2]);
    assert_eq!(
        post_spend(&http, url, SPEND_ROUTE, &taken_in).await,
        (StatusCode::OK, Some(false))
    );
    assert_eq!(
        post_spend(&http, url, SPEND_ROUTE, &after_bad_token).await,
        (StatusCode::OK, Some(true))
    );
    assert_eq!(
        post_spend(&http, url, SPEND_ROUTE, &after_changed_request).await,
        (StatusCode::OK, Some(true))
    );
    for fake in fakes {
        fake.abort();
    }
}

/// The key of a node that no coordinator lists, so that the earnings held
/// for it are only those of the spends a test makes, not of the coordinators'
/// own audit tokens, which they spend at every listed node.
fn unlisted_node_key() -> SigningKey {
    SigningKey::from_bytes(&[77; 32])
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spend_the_issuer_missed_while_running_is_taken_in_and_credited() {
    let mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 1).await;
    mesh.wait_for_token_keys().await;
    let http = reqwest::Client::new();
    let node_key = unlisted_node_key();
    let request = signed_spend(&node_key, &tokens[0]);

    // The node's request to the issuer failed, but both other recorders took
    // the spend, so the node accepted the token.
    for recorder in &spend_recorders(&tokens[0], &mesh.list)[1..] {
        let at_recorder = post_spend(&http, &recorder.url, RECORD_ROUTE, &request).await;
        assert_eq!(at_recorder, (StatusCode::OK, Some(true)));
    }

    // A later pass of the issuer reads them and credits the node's operator.
    mesh.wait_for_earnings(0, &node_key, 1).await;
    let other_node = signed_spend(&mesh.nodes[2].key, &tokens[0]);
    let by_another = post_spend(&http, mesh.url(0), SPEND_ROUTE, &other_node).await;
    assert_eq!(by_another, (StatusCode::OK, Some(false)));
    // Passes go on reading the same spends, which credit it only once.
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(mesh.earnings_held_for(0, &node_key), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_spend_made_at_the_issuer_earns_only_once_a_recorder_holds_it_too() {
    let mesh = start_mesh(3).await;
    let tokens = mesh.tokens(TokenKind::Paid, 2).await;
    mesh.wait_for_token_keys().await;
    mesh.wait_until_taking_paid_spends(0, &tokens[1]).await;
    let http = reqwest::Client::new();
    let node_key = unlisted_node_key();
    let request = signed_spend(&node_key, &tokens[0]);

    // The issuer says "spent now", but no recorder has heard of the node, so
    // it has not got its majority: it did not accept the token, and its
    // operator is owed nothing however many passes go by.
    let at_issuer = post_spend(&http, mesh.url(0), SPEND_ROUTE, &request).await;
    assert_eq!(at_issuer, (StatusCode::OK, Some(true)));
    tokio::time::sleep(Duration::from_secs(1)).await;
    assert_eq!(mesh.earnings_held_for(0, &node_key), 0);

    // The node tries again and a recorder takes it: now it has a majority.
    let recorder = spend_recorders(&tokens[0], &mesh.list)[1];
    let at_recorder = post_spend(&http, &recorder.url, RECORD_ROUTE, &request).await;
    assert_eq!(at_recorder, (StatusCode::OK, Some(true)));
    mesh.wait_for_earnings(0, &node_key, 1).await;

    // Asking the issuer again earns nothing more.
    let again = post_spend(&http, mesh.url(0), SPEND_ROUTE, &request).await;
    assert_eq!(again, (StatusCode::OK, Some(true)));
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(mesh.earnings_held_for(0, &node_key), 1);
}
