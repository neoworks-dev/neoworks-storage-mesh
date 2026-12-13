//! Storing on nodes that require tokens: paying tabs, storing against them,
//! and renewing by moving pieces into next month's tab.

mod test_nodes;

use std::collections::{BTreeMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, Query, State};
use axum::http::{HeaderMap, Method, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{post, put};
use axum::{Json, Router};
use mesh_client::account::Account;
use mesh_client::chunking::{AVERAGE_CHUNK_BYTES, MAX_CHUNK_BYTES};
use mesh_client::erasure::TOTAL_PIECES;
use mesh_client::index::{Index, Session, unix_now};
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::tab_payer::TabPayer;
use mesh_client::tab_renewal::NodePrices;
use mesh_client::tabs::{move_into_tabs, new_tab_name, open_tabs};
use mesh_client::tokens::get_tokens;
use mesh_client::wallet::Wallet;
use mesh_client::{Manifest, NodeClient, NodeList, NodeRequestError, UploadError, upload};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::PieceId;
use mesh_core::node_list::{CoordinatorList, ListedCoordinator, NodeSnapshot};
use mesh_core::protocol::{BatchRenewRequest, BatchRenewResponse, LeaseResponse};
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::Signed;
use mesh_core::tabs::{StoreQuery, TabResponse};
use mesh_core::tokens::{Token, TokenKind};
use mesh_node::{NodeSettings, Registration, register};
use reqwest::StatusCode;
use tempfile::TempDir;
use test_nodes::{TestNode, download_bytes, node_list, random_file, start_nodes, urls};
use tokio::net::TcpListener;

const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

/// A coordinator, six nodes registered there that require its tokens and
/// have a price, and 20 paid tokens; also the coordinator's URL, its list
/// and `ana`'s auth key.
async fn start() -> (TempDir, Vec<TestNode>, Vec<Token>) {
    let (directory, nodes, tokens, _coordinator, _coordinators, _auth) = start_with_account().await;
    (directory, nodes, tokens)
}

async fn start_with_account() -> (
    TempDir,
    Vec<TestNode>,
    Vec<Token>,
    String,
    CoordinatorList,
    [u8; 32],
) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    data.credit("ana@example.org", 20).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let coordinator = format!("http://{}", listener.local_addr().unwrap());
    let coordinators = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: data.public_key(),
            url: coordinator.clone(),
        }],
    };
    // Fast rounds, so the nodes are measured, listed and priced at once.
    let settings = CoordinatorSettings {
        publish_interval: Duration::from_millis(100),
        probe_interval: Duration::from_millis(100),
        speed_test_interval: Duration::from_millis(100),
        ..CoordinatorSettings::default()
    };
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    let nodes = start_nodes(NodeSettings {
        require_tokens: Some(coordinator.clone()),
        ..NodeSettings::default()
    })
    .await;
    register_all(&coordinator, &nodes).await;
    let client = NodeClient::new().unwrap();
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    sign_up(
        &client,
        &coordinator,
        "ana@example.org",
        "pw",
        &Account::generate(),
        cheap,
    )
    .await
    .unwrap();
    let auth = auth_key(&client, &coordinator, "ana@example.org", "pw")
        .await
        .unwrap();
    let tokens = get_tokens(
        &client,
        &coordinator,
        &coordinators,
        "ana@example.org",
        auth,
        TokenKind::Paid,
        20,
    )
    .await
    .unwrap();
    (directory, nodes, tokens, coordinator, coordinators, auth)
}

/// Registers every node at `coordinator` and waits until it prices them all.
async fn register_all(coordinator: &str, nodes: &[TestNode]) {
    let http = reqwest::Client::new();
    for (index, node) in nodes.iter().enumerate() {
        let registration = Registration {
            coordinator: coordinator.to_string(),
            url: node.url.clone(),
            operator: format!("operator-{index}"),
            network: format!("network-{index}"),
            region: "de".into(),
            capacity_bytes: 1 << 40,
            operator_email: Some("op@example.org".into()),
        };
        register(&http, &node.key, &registration).await.unwrap();
    }
    for _ in 0..100 {
        if all_priced(&http, coordinator, nodes.len()).await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not price the nodes");
}

/// Whether the coordinator lists `count` nodes and has prices out.
async fn all_priced(http: &reqwest::Client, coordinator: &str, count: usize) -> bool {
    let Ok(list) = http.get(format!("{coordinator}/node-list")).send().await else {
        return false;
    };
    let Ok(list) = list.bytes().await else {
        return false;
    };
    let Ok(snapshot) = serde_json::from_slice::<Signed<NodeSnapshot>>(&list) else {
        return false;
    };
    let prices = http.get(format!("{coordinator}/prices")).send().await;
    snapshot.body.nodes.len() == count
        && prices.is_ok_and(|response| response.status() == StatusCode::OK)
}

#[tokio::test]
async fn a_node_that_requires_tokens_refuses_free_storage() {
    let (_data, nodes, _tokens) = start().await;
    let client = NodeClient::new().unwrap();
    let bytes = b"piece".to_vec();

    let result = client
        .put(&nodes[0].url, &PieceId::of(&bytes), bytes, LEASE)
        .await;

    assert!(matches!(
        result,
        Err(NodeRequestError::Refused {
            status: StatusCode::PAYMENT_REQUIRED,
            ..
        })
    ));
}

#[tokio::test]
async fn a_file_stored_against_paid_tabs_comes_back_and_renews() {
    let (_data, nodes, mut wallet) = start().await;
    let client = NodeClient::new().unwrap();
    let node_urls = urls(&nodes);
    let nodes_by_url: Vec<&str> = node_urls.iter().map(String::as_str).collect();
    open_tabs(&client, &nodes_by_url, &mut wallet, 1)
        .await
        .unwrap();
    let file = random_file(100_000, 6);

    let list = node_list(&nodes);
    let manifest = upload(
        &client,
        &list,
        &Account::generate().dedup_key(),
        file.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );

    // Next month: new tabs, and every piece moved into them.
    let next_tabs = open_tabs(&client, &nodes_by_url, &mut wallet, 1)
        .await
        .unwrap();
    let mut pieces: BTreeMap<String, Vec<PieceId>> = BTreeMap::new();
    for piece in manifest.chunks.iter().flat_map(|chunk| &chunk.pieces) {
        let url = list.url_of(&piece.node).unwrap().to_string();
        pieces.entry(url).or_default().push(piece.id);
    }
    let renewed = move_into_tabs(&client, &next_tabs, &pieces).await.unwrap();

    assert_eq!(renewed, manifest.chunks.len() * 6);
    assert_eq!(wallet.len(), 20 - 12);
}

#[tokio::test]
async fn an_account_renews_through_tabs_paid_from_its_wallet() {
    let (_data, nodes, mut tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let client = NodeClient::new().unwrap();
    let list = node_list(&nodes);
    let account = Account::generate();
    let session = Session {
        client: &client,
        list: &list,
        account: &account,
        device: "laptop".into(),
        lease: LEASE,
        coordinators: None,
    };
    // Storing pays this month's tabs, one token per node.
    let node_urls = urls(&nodes);
    let nodes_by_url: Vec<&str> = node_urls.iter().map(String::as_str).collect();
    open_tabs(&client, &nodes_by_url, &mut tokens, 1)
        .await
        .unwrap();
    let mut index = Index::default();
    let file = random_file(100_000, 7);
    let manifest = upload(
        &client,
        &list,
        &account.dedup_key(),
        file.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();
    index
        .add_file(&session, "photo.jpg", &manifest, unix_now() + 60)
        .await
        .unwrap();
    index.add_tokens(&session, &tokens).await.unwrap();
    // The wallet's entries are not files.
    assert_eq!(index.files().unwrap().len(), 1);
    // Another device of the account spent the token the wallet hands out
    // first in the meantime.
    let first = index.wallet().unwrap().take(1, false);
    NodeClient::new()
        .unwrap()
        .pay_tab(&nodes[0].url, &new_tab_name(), &first)
        .await
        .unwrap();
    let prices = NodePrices::fetch(&client, &coordinator, &coordinators)
        .await
        .unwrap();

    let renewal = index.renew_through_tabs(&session, &prices).await.unwrap();

    assert_eq!(renewal.pieces_not_renewed, 0);
    assert!(renewal.at_risk.is_empty());
    assert!(index.file("photo.jpg").unwrap().unwrap().renew_by > unix_now() + 60);
    // A month of these few pieces costs well under one token per node, so
    // six tabs take six tokens, and the spent one was replaced by the next.
    assert_eq!(index.wallet().unwrap().tokens().len(), 14 - 7);
}

#[tokio::test]
async fn a_node_the_coordinator_does_not_run_refuses_allowance_tokens() {
    let (_data, nodes, _paid, coordinator, coordinators, auth) = start_with_account().await;
    let client = NodeClient::new().unwrap();
    let allowance = get_tokens(
        &client,
        &coordinator,
        &coordinators,
        "ana@example.org",
        auth,
        TokenKind::Allowance,
        1,
    )
    .await
    .unwrap();

    let result = client
        .pay_tab(&nodes[0].url, &new_tab_name(), &allowance)
        .await;

    assert!(matches!(
        result,
        Err(NodeRequestError::Refused {
            status: StatusCode::PAYMENT_REQUIRED,
            ..
        })
    ));
}

/// A client that opens a tab on any node that asks for one, drawing on
/// `tokens` at the prices the coordinator lists for `nodes`.
async fn paying_client(
    coordinator: &str,
    coordinators: &CoordinatorList,
    nodes: &[TestNode],
    tokens: Vec<Token>,
) -> NodeClient {
    paying_client_on(coordinator, coordinators, &node_list(nodes), tokens).await
}

/// Like [`paying_client`], for the nodes of `list`.
async fn paying_client_on(
    coordinator: &str,
    coordinators: &CoordinatorList,
    list: &NodeList,
    tokens: Vec<Token>,
) -> NodeClient {
    let client = NodeClient::new().unwrap();
    let prices = NodePrices::fetch(&client, coordinator, coordinators)
        .await
        .unwrap();
    let payer = TabPayer::new(Wallet::new(tokens), list, &prices);
    client.paying_with(Arc::new(payer))
}

/// How many requests of each kind reached the nodes behind a counting proxy.
#[derive(Default)]
struct RequestCounts {
    piece_puts: AtomicUsize,
    tab_moves: AtomicUsize,
    lease_renewals: AtomicUsize,
}

impl RequestCounts {
    /// Pieces uploaded, whether the node took them or asked for payment.
    fn piece_puts(&self) -> usize {
        self.piece_puts.load(Ordering::SeqCst)
    }

    /// Requests to move pieces into a tab.
    fn tab_moves(&self) -> usize {
        self.tab_moves.load(Ordering::SeqCst)
    }

    /// Requests to renew the lease of one piece.
    fn lease_renewals(&self) -> usize {
        self.lease_renewals.load(Ordering::SeqCst)
    }
}

/// The URL of a proxy that forwards every request to the node at `target`
/// and counts them in `counts`. It runs until the test ends.
async fn start_counting_proxy(target: String, counts: Arc<RequestCounts>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let http = reqwest::Client::new();
    let forward = move |method: Method, uri: Uri, headers: HeaderMap, body: Bytes| {
        let (target, counts, http) = (target.clone(), counts.clone(), http.clone());
        async move {
            let path = uri.path();
            if method == Method::PUT && path.starts_with("/pieces/") {
                counts.piece_puts.fetch_add(1, Ordering::SeqCst);
            }
            if method == Method::POST && path.starts_with("/tabs/") && path.ends_with("/pieces") {
                counts.tab_moves.fetch_add(1, Ordering::SeqCst);
            }
            if method == Method::POST && path.starts_with("/pieces/") && path.ends_with("/lease") {
                counts.lease_renewals.fetch_add(1, Ordering::SeqCst);
            }
            let method = reqwest::Method::from_bytes(method.as_str().as_bytes()).unwrap();
            let mut request = http.request(method, format!("{target}{uri}")).body(body);
            if let Some(content_type) = headers.get("content-type") {
                request = request.header("content-type", content_type.as_bytes());
            }
            let response = request.send().await.unwrap();
            let status = StatusCode::from_u16(response.status().as_u16()).unwrap();
            (status, response.bytes().await.unwrap())
        }
    };
    // Pieces are larger than the default limit on what axum buffers.
    let app = Router::new()
        .fallback(forward)
        .layer(DefaultBodyLimit::disable());
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

/// A node list of `nodes` whose addresses are counting proxies, and the
/// counts.
async fn counted_list(nodes: &[TestNode]) -> (NodeList, Arc<RequestCounts>) {
    let counts = Arc::new(RequestCounts::default());
    let mut list = node_list(nodes);
    for node in &mut list.nodes {
        node.url = start_counting_proxy(node.url.clone(), counts.clone()).await;
    }
    (list, counts)
}

/// How many different chunks `manifest` names.
fn distinct_chunks(manifest: &Manifest) -> usize {
    let keys: HashSet<_> = manifest.chunks.iter().map(|chunk| &chunk.key).collect();
    keys.len()
}

/// The chunks of `manifest` that `earlier` has too, and those it does not,
/// each counted once.
fn kept_and_new_chunks(manifest: &Manifest, earlier: &Manifest) -> (usize, usize) {
    let known: HashSet<_> = earlier.chunks.iter().map(|chunk| &chunk.key).collect();
    let keys: HashSet<_> = manifest.chunks.iter().map(|chunk| &chunk.key).collect();
    let kept = keys.iter().filter(|key| known.contains(*key)).count();
    (kept, keys.len() - kept)
}

#[tokio::test]
async fn a_file_is_stored_on_a_paid_network_with_no_tab_opened_beforehand() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let client = paying_client(&coordinator, &coordinators, &nodes, tokens).await;
    let list = node_list(&nodes);
    let file = random_file(100_000, 8);

    let manifest = upload(
        &client,
        &list,
        &Account::generate().dedup_key(),
        file.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();

    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
    // Each of the six nodes the pieces went to got a tab of one token, which
    // is more than these pieces cost there.
    let payer = client.payer().unwrap();
    assert_eq!(payer.spent().await.len(), 6);
    // The tabs end in a month, and so do the pieces stored against them.
    let thirty_days = Duration::from_secs(30 * 24 * 60 * 60);
    let two_months = 2 * thirty_days;
    assert!(payer.lasts(two_months).await < two_months);
    assert_eq!(payer.lasts(Duration::from_secs(60)).await.as_secs(), 60);
}

#[tokio::test]
async fn a_second_file_draws_on_the_tabs_the_first_opened() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let client = paying_client(&coordinator, &coordinators, &nodes, tokens).await;
    let list = node_list(&nodes);
    let dedup_key = Account::generate().dedup_key();

    for seed in [9, 10] {
        let file = random_file(100_000, seed);
        upload(&client, &list, &dedup_key, file.as_slice(), LEASE, &[])
            .await
            .unwrap();
    }

    assert_eq!(client.payer().unwrap().spent().await.len(), 6);
}

#[tokio::test]
async fn an_empty_wallet_leaves_the_nodes_that_require_tokens_unpaid() {
    let (_data, nodes, _tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let client = paying_client(&coordinator, &coordinators, &nodes, Vec::new()).await;
    let file = random_file(100_000, 11);

    let result = upload(
        &client,
        &node_list(&nodes),
        &Account::generate().dedup_key(),
        file.as_slice(),
        LEASE,
        &[],
    )
    .await;

    assert!(matches!(result, Err(UploadError::NotEnoughNodes { .. })));
    assert!(client.payer().unwrap().spent().await.is_empty());
}

#[tokio::test]
async fn devices_save_and_merge_the_index_on_a_paid_network_without_opening_tabs_first() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let list = node_list(&nodes);
    let account = Account::generate();
    let dedup_key = account.dedup_key();

    // The first device has no tokens in hand: the ones it adds pay for the
    // commit that records them.
    let first = paying_client(&coordinator, &coordinators, &nodes, Vec::new()).await;
    let first_session = session(&first, &list, &account, "laptop");
    let mut first_index = Index::default();
    first_index
        .add_tokens(&first_session, &tokens)
        .await
        .unwrap();
    let file = random_file(100_000, 12);
    let manifest = upload(&first, &list, &dedup_key, file.as_slice(), LEASE, &[])
        .await
        .unwrap();
    first_index
        .add_file(&first_session, "one.jpg", &manifest, unix_now() + 60)
        .await
        .unwrap();
    // Six tabs were opened, and the tokens they took left the wallet.
    assert_eq!(first_index.wallet().unwrap().tokens().len(), 20 - 6);

    // A new device finds the wallet in the index and pays its own tabs.
    let second = paying_client(&coordinator, &coordinators, &nodes, Vec::new()).await;
    let second_session = session(&second, &list, &account, "phone");
    let mut second_index = Index::default();
    second_index.pull(&second_session).await.unwrap();
    let file = random_file(100_000, 13);
    let manifest = upload(&second, &list, &dedup_key, file.as_slice(), LEASE, &[])
        .await
        .unwrap();
    second_index
        .add_file(&second_session, "two.jpg", &manifest, unix_now() + 60)
        .await
        .unwrap();
    assert_eq!(second_index.wallet().unwrap().tokens().len(), 20 - 12);

    // The first device comes back, with the wallet it last saw, and saves
    // something while the second device's head is the pointer's: its commit
    // and the merge with the other head are stored on nodes it has no tab on
    // yet. The tokens the second device spent are refused, and replaced.
    let first = paying_client(
        &coordinator,
        &coordinators,
        &nodes,
        first_index.wallet().unwrap().tokens().to_vec(),
    )
    .await;
    let first_session = session(&first, &list, &account, "laptop");
    let file = random_file(100_000, 14);
    let manifest = upload(&first, &list, &dedup_key, file.as_slice(), LEASE, &[])
        .await
        .unwrap();
    first_index
        .add_file(&first_session, "three.jpg", &manifest, unix_now() + 60)
        .await
        .unwrap();

    let mut names: Vec<String> = first_index
        .files()
        .unwrap()
        .into_iter()
        .map(|file| file.name)
        .collect();
    names.sort();
    assert_eq!(names, ["one.jpg", "three.jpg", "two.jpg"]);
    assert_eq!(first_index.wallet().unwrap().tokens().len(), 20 - 18);
    assert!(first.payer().unwrap().spent().await.is_empty());
}

fn session<'a>(
    client: &'a NodeClient,
    list: &'a NodeList,
    account: &'a Account,
    device: &str,
) -> Session<'a> {
    Session {
        client,
        list,
        account,
        device: device.into(),
        lease: LEASE,
        coordinators: None,
    }
}

/// What the node that runs dry saw.
#[derive(Default)]
struct DryNodeLog {
    /// The names of the tabs paid, in order.
    tabs_paid: Vec<String>,
    /// How many pieces it took.
    pieces_taken: usize,
}

/// A node that asks for a tab, takes one piece against it, and then runs the
/// tab dry, so that the next piece only goes in after a second payment to the
/// same tab.
async fn start_node_that_runs_dry() -> (String, Arc<Mutex<DryNodeLog>>) {
    let log = Arc::new(Mutex::new(DryNodeLog::default()));
    let app = Router::new()
        .route("/pieces/{id}", put(store_piece))
        .route("/pieces/{id}/lease", post(refuse_lease))
        .route("/tabs/{name}", post(pay_tab))
        .route("/tabs/{name}/pieces", post(move_pieces))
        .with_state(log.clone());
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await });
    (url, log)
}

async fn store_piece(
    State(log): State<Arc<Mutex<DryNodeLog>>>,
    Query(query): Query<StoreQuery>,
) -> Response {
    let mut log = log.lock().unwrap();
    if query.tab.is_none() {
        return StatusCode::PAYMENT_REQUIRED.into_response();
    }
    // The first payment covers one piece and no more.
    if log.pieces_taken == 1 && log.tabs_paid.len() < 2 {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    }
    log.pieces_taken += 1;
    (
        StatusCode::CREATED,
        Json(LeaseResponse { expires_at: 1_000 }),
    )
        .into_response()
}

/// A node that requires tokens takes no free renewals.
async fn refuse_lease() -> StatusCode {
    StatusCode::PAYMENT_REQUIRED
}

/// Like [`store_piece`], for pieces moved into a tab: it knows a tab once one
/// was paid, and the first payment covers one piece.
async fn move_pieces(
    State(log): State<Arc<Mutex<DryNodeLog>>>,
    Json(request): Json<BatchRenewRequest>,
) -> Response {
    let mut log = log.lock().unwrap();
    if log.tabs_paid.is_empty() {
        return StatusCode::PAYMENT_REQUIRED.into_response();
    }
    if log.pieces_taken == 1 && log.tabs_paid.len() < 2 {
        return StatusCode::INSUFFICIENT_STORAGE.into_response();
    }
    log.pieces_taken += request.pieces.len();
    let lease_ends = vec![Some(1_000); request.pieces.len()];
    Json(BatchRenewResponse { lease_ends }).into_response()
}

async fn pay_tab(
    State(log): State<Arc<Mutex<DryNodeLog>>>,
    Path(name): Path<String>,
) -> Json<TabResponse> {
    log.lock().unwrap().tabs_paid.push(name);
    Json(TabResponse {
        balance_microtokens: 1_000_000,
        expires_at: 1_000,
    })
}

#[tokio::test]
async fn a_tab_that_runs_dry_is_topped_up_instead_of_replaced() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let (url, log) = start_node_that_runs_dry().await;
    // The dry node is listed under a real node's id, which has a price.
    let mut list = node_list(&nodes[..1]);
    list.nodes[0].url = url.clone();
    let prices = NodePrices::fetch(&NodeClient::new().unwrap(), &coordinator, &coordinators)
        .await
        .unwrap();
    let payer = Arc::new(TabPayer::new(Wallet::new(tokens), &list, &prices));
    let client = NodeClient::new().unwrap().paying_with(payer.clone());

    for piece in [b"first".to_vec(), b"second".to_vec()] {
        client
            .put(&url, &PieceId::of(&piece), piece, LEASE)
            .await
            .unwrap();
    }

    assert_eq!(payer.spent().await.len(), 2);
    let log = log.lock().unwrap();
    assert_eq!(log.pieces_taken, 2);
    assert_eq!(log.tabs_paid.len(), 2);
    assert_eq!(log.tabs_paid[0], log.tabs_paid[1]);
}

#[tokio::test]
async fn a_spent_token_does_not_pay_a_second_tab() {
    let (_data, nodes, wallet) = start().await;
    let client = NodeClient::new().unwrap();
    client
        .pay_tab(&nodes[0].url, &new_tab_name(), &wallet[..1])
        .await
        .unwrap();

    let again = client
        .pay_tab(&nodes[1].url, &new_tab_name(), &wallet[..1])
        .await;

    assert!(matches!(
        again,
        Err(NodeRequestError::Refused {
            status: StatusCode::PAYMENT_REQUIRED,
            ..
        })
    ));
}

#[tokio::test]
async fn an_edited_file_stored_again_uploads_only_the_changed_chunks() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let (list, counts) = counted_list(&nodes).await;
    let client = paying_client_on(&coordinator, &coordinators, &list, tokens).await;
    let dedup_key = Account::generate().dedup_key();
    let original = random_file(AVERAGE_CHUNK_BYTES * 4, 15);
    // A few bytes inserted near the start change the first chunk or two and
    // leave the rest as they were.
    let mut edited = original[..1000].to_vec();
    edited.extend_from_slice(b"a short insertion");
    edited.extend_from_slice(&original[1000..]);
    let first = upload(&client, &list, &dedup_key, original.as_slice(), LEASE, &[])
        .await
        .unwrap();
    let tokens_spent = client.payer().unwrap().spent().await.len();
    let puts_before = counts.piece_puts();

    let second = upload(
        &client,
        &list,
        &dedup_key,
        edited.as_slice(),
        LEASE,
        std::slice::from_ref(&first),
    )
    .await
    .unwrap();

    let (kept, new) = kept_and_new_chunks(&second, &first);
    assert!(kept > 0 && new > 0, "kept {kept}, new {new}");
    // Every node holds one piece of every chunk: the new chunks went up
    // once, and the kept ones were moved into the tabs instead.
    assert_eq!(counts.piece_puts() - puts_before, new * TOTAL_PIECES);
    assert_eq!(counts.tab_moves(), kept * TOTAL_PIECES);
    assert_eq!(counts.lease_renewals(), 0);
    // The tabs of the first upload were enough.
    assert_eq!(client.payer().unwrap().spent().await.len(), tokens_spent);
    assert_eq!(
        download_bytes(&client, &list, &second).await.unwrap(),
        edited
    );
}

#[tokio::test]
async fn a_device_without_tabs_opens_them_to_keep_a_stored_chunk() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let (list, counts) = counted_list(&nodes).await;
    let dedup_key = Account::generate().dedup_key();
    let file = random_file(100_000, 16);
    let (first_tokens, second_tokens) = tokens.split_at(10);
    let first_client =
        paying_client_on(&coordinator, &coordinators, &list, first_tokens.to_vec()).await;
    let first = upload(
        &first_client,
        &list,
        &dedup_key,
        file.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();
    let puts_before = counts.piece_puts();
    // Another device of the account: it has the manifest and tokens, and no
    // tab on any node.
    let second_client =
        paying_client_on(&coordinator, &coordinators, &list, second_tokens.to_vec()).await;

    let second = upload(
        &second_client,
        &list,
        &dedup_key,
        file.as_slice(),
        LEASE,
        std::slice::from_ref(&first),
    )
    .await
    .unwrap();

    let ids = |manifest: &Manifest| -> Vec<PieceId> {
        let pieces = manifest.chunks.iter().flat_map(|chunk| &chunk.pieces);
        pieces.map(|piece| piece.id).collect()
    };
    assert_eq!(ids(&second), ids(&first));
    assert_eq!(counts.piece_puts(), puts_before);
    // A file this small is one chunk, with one piece on each node.
    assert_eq!(counts.tab_moves(), TOTAL_PIECES);
    // One tab of one token per node, opened to keep the pieces.
    assert_eq!(
        second_client.payer().unwrap().spent().await.len(),
        TOTAL_PIECES
    );
    assert_eq!(
        download_bytes(&second_client, &list, &second)
            .await
            .unwrap(),
        file
    );
}

#[tokio::test]
async fn a_chunk_repeated_in_a_file_is_kept_and_paid_once() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let (list, counts) = counted_list(&nodes).await;
    let client = paying_client_on(&coordinator, &coordinators, &list, tokens).await;
    let dedup_key = Account::generate().dedup_key();
    // Identical bytes are cut into identical chunks.
    let file = vec![7u8; MAX_CHUNK_BYTES * 2];
    let first = upload(&client, &list, &dedup_key, file.as_slice(), LEASE, &[])
        .await
        .unwrap();
    let distinct = distinct_chunks(&first);
    assert!(distinct < first.chunks.len(), "the file has no repeats");
    let puts_before = counts.piece_puts();

    upload(
        &client,
        &list,
        &dedup_key,
        file.as_slice(),
        LEASE,
        std::slice::from_ref(&first),
    )
    .await
    .unwrap();

    assert_eq!(counts.piece_puts(), puts_before);
    assert_eq!(counts.tab_moves(), distinct * TOTAL_PIECES);
}

#[tokio::test]
async fn nodes_that_grant_leases_still_renew_the_chunks_a_file_keeps() {
    let nodes = start_nodes(NodeSettings::default()).await;
    let (list, counts) = counted_list(&nodes).await;
    let client = NodeClient::new().unwrap();
    let dedup_key = Account::generate().dedup_key();
    let file = vec![7u8; MAX_CHUNK_BYTES * 2];
    let first = upload(&client, &list, &dedup_key, file.as_slice(), LEASE, &[])
        .await
        .unwrap();
    let distinct = distinct_chunks(&first);
    let puts_before = counts.piece_puts();

    upload(
        &client,
        &list,
        &dedup_key,
        file.as_slice(),
        LEASE,
        std::slice::from_ref(&first),
    )
    .await
    .unwrap();

    assert_eq!(counts.piece_puts(), puts_before);
    assert_eq!(counts.lease_renewals(), distinct * TOTAL_PIECES);
    assert_eq!(counts.tab_moves(), 0);
}

#[tokio::test]
async fn a_tab_that_runs_dry_while_keeping_pieces_is_topped_up() {
    let (_data, nodes, tokens, coordinator, coordinators, _auth) = start_with_account().await;
    let (url, log) = start_node_that_runs_dry().await;
    // The dry node is listed under a real node's id, which has a price.
    let mut list = node_list(&nodes[..1]);
    list.nodes[0].url = url.clone();
    let prices = NodePrices::fetch(&NodeClient::new().unwrap(), &coordinator, &coordinators)
        .await
        .unwrap();
    let payer = Arc::new(TabPayer::new(Wallet::new(tokens), &list, &prices));
    let client = NodeClient::new().unwrap().paying_with(payer.clone());

    for piece in [b"first".to_vec(), b"second".to_vec()] {
        let lease_ends = client
            .keep_pieces(&url, &[(PieceId::of(&piece), 5)], LEASE)
            .await
            .unwrap();
        assert_eq!(lease_ends, [Some(1_000)]);
    }

    assert_eq!(payer.spent().await.len(), 2);
    let log = log.lock().unwrap();
    assert_eq!(log.pieces_taken, 2);
    assert_eq!(log.tabs_paid.len(), 2);
    assert_eq!(log.tabs_paid[0], log.tabs_paid[1]);
}

#[tokio::test]
async fn keeping_pieces_on_a_node_that_requires_tokens_without_a_payer_is_refused() {
    let (_data, nodes, _tokens) = start().await;
    let client = NodeClient::new().unwrap();

    let result = client
        .keep_pieces(&nodes[0].url, &[(PieceId::of(b"piece"), 5)], LEASE)
        .await;

    assert!(matches!(
        result,
        Err(NodeRequestError::Refused {
            status: StatusCode::PAYMENT_REQUIRED,
            ..
        })
    ));
}
