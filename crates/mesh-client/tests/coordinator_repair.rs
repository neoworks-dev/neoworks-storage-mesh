//! The coordinator repairing registered chunks while the owner's device is
//! off: at once when a chunk has no spare piece left, not before the delay
//! while it has one, paying nodes that require tokens, and only for the
//! chunks it is a keeper of; the second keeper of a chunk repairing while
//! the first is offline, or answered for by someone who isn't it, and not
//! repairing early when someone who isn't it says the chunk is not kept; a
//! client only believing the coordinator its list names, "not kept"
//! included; an account's index registering its files and
//! commits and taking in where the coordinator moved them; and asking where
//! many chunks are in one request per keeper.

mod test_nodes;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use axum::extract::Path;
use axum::routing::{get, post};
use axum::{Json, Router};
use mesh_client::account::Account;
use mesh_client::chunk_registration::{
    RegisterError, locations_at, register, registration_of, send_registrations,
    take_all_new_locations, take_new_locations,
};
use mesh_client::commits::read_head;
use mesh_client::index::{Index, Session};
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::tabs::open_tabs;
use mesh_client::tokens::get_tokens;
use mesh_client::{Manifest, NodeClient, NodeList, upload};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::chunk_registry::{
    CHUNK_LOCATIONS_ROUTE, CHUNK_ROUTE, CHUNKS_ROUTE, ChunkLocations, ChunkRegistration,
    LocateChunks, LocateChunksResponse, LocationsError, MAX_CHUNKS_PER_REQUEST, RegisterChunks,
    RegisterChunksResponse, RegisteredPiece, check_locations, chunk_id, chunk_keepers, chunk_path,
};
use mesh_core::layout::Layout;
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::tokens::TokenKind;
use mesh_core::{NodeId, PieceId};
use mesh_node::{NodeSettings, Registration};
use tempfile::TempDir;
use test_nodes::{
    TestNode, download_bytes, node_list, random_file, start_counting_proxy, start_nodes, store_on,
    urls,
};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Settings that probe, publish and look for repairs every 100 ms, wait
/// `repair_delay` while a chunk has a spare piece, and share the chunks
/// among `coordinators` if given.
fn fast_settings(
    repair_delay: Duration,
    coordinators: Option<CoordinatorList>,
) -> CoordinatorSettings {
    CoordinatorSettings {
        publish_interval: Duration::from_millis(100),
        probe_interval: Duration::from_millis(100),
        speed_test_interval: Duration::from_millis(100),
        repair_interval: Duration::from_millis(100),
        repair_delay,
        coordinators,
        ..CoordinatorSettings::default()
    }
}

/// A coordinator with [`fast_settings`]. With `others`, it shares the
/// chunks with those coordinators.
async fn start_coordinator(
    repair_delay: Duration,
    others: &[ListedCoordinator],
) -> (TempDir, String, CoordinatorList) {
    let directory = tempfile::tempdir().unwrap();
    let data = CoordinatorData::open(directory.path()).unwrap();
    data.credit("ana@example.org", 50).await.unwrap();
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let coordinators = CoordinatorList {
        version: 1,
        coordinators: vec![ListedCoordinator {
            key: data.public_key(),
            url: url.clone(),
        }],
    };
    let coordinators_for_chunks = (!others.is_empty()).then(|| {
        let mut all = coordinators.clone();
        all.coordinators.extend_from_slice(others);
        all
    });
    let settings = fast_settings(repair_delay, coordinators_for_chunks);
    tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    (directory, url, coordinators)
}

/// `count` coordinators with [`fast_settings`] that share the chunks among
/// them, the list of all of them, and their tasks, which stop a coordinator
/// when aborted.
async fn start_coordinators(
    count: usize,
    repair_delay: Duration,
) -> (Vec<TempDir>, CoordinatorList, Vec<JoinHandle<()>>) {
    start_coordinators_with(count, |all| fast_settings(repair_delay, Some(all))).await
}

/// `count` coordinators like [`start_coordinators`], each with the settings
/// `settings_for` makes from the list of all of them.
async fn start_coordinators_with(
    count: usize,
    settings_for: impl Fn(CoordinatorList) -> CoordinatorSettings,
) -> (Vec<TempDir>, CoordinatorList, Vec<JoinHandle<()>>) {
    let mut directories = Vec::new();
    let mut started = Vec::new();
    let mut listed = Vec::new();
    for _ in 0..count {
        let directory = tempfile::tempdir().unwrap();
        let data = CoordinatorData::open(directory.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listed.push(ListedCoordinator {
            key: data.public_key(),
            url: format!("http://{}", listener.local_addr().unwrap()),
        });
        directories.push(directory);
        started.push((data, listener));
    }
    let all = CoordinatorList {
        version: 1,
        coordinators: listed,
    };
    let mut tasks = Vec::new();
    for (data, listener) in started {
        let settings = settings_for(all.clone());
        tasks.push(tokio::spawn(async move {
            let _ = mesh_coordinator::serve(listener, data, settings).await;
        }));
    }
    (directories, all, tasks)
}

/// `count` nodes with `settings`, registered at `coordinator`, once its node
/// list holds them all.
async fn start_registered_nodes(
    coordinator: &str,
    coordinators: &CoordinatorList,
    count: usize,
    settings: NodeSettings,
) -> (Vec<TestNode>, NodeList) {
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(TestNode::start(settings.clone()).await);
    }
    register_nodes(&nodes, coordinator).await;
    let list = list_where(coordinator, coordinators, |list| list.nodes.len() == count).await;
    (nodes, list)
}

/// Registers each of `nodes` at `coordinator`.
async fn register_nodes(nodes: &[TestNode], coordinator: &str) {
    let http = reqwest::Client::new();
    for (index, node) in nodes.iter().enumerate() {
        let registration = Registration {
            coordinator: coordinator.to_string(),
            url: node.url.clone(),
            operator: format!("operator-{index}"),
            network: format!("network-{index}"),
            region: "de".into(),
            capacity_bytes: 1 << 40,
            operator_email: None,
        };
        mesh_node::register(&http, &node.key, &registration)
            .await
            .unwrap();
    }
}

/// `count` default nodes registered at every coordinator on `coordinators`,
/// once each one's node list holds them all, and the first's list.
async fn start_nodes_at_all(
    coordinators: &CoordinatorList,
    count: usize,
) -> (Vec<TestNode>, NodeList) {
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    let mut lists = Vec::new();
    for coordinator in &coordinators.coordinators {
        register_nodes(&nodes, &coordinator.url).await;
        let list = list_where(&coordinator.url, coordinators, |list| {
            list.nodes.len() == count
        })
        .await;
        lists.push(list);
    }
    (nodes, lists.swap_remove(0))
}

/// The nodes of `nodes` that hold pieces of the first chunk of `manifest`,
/// at most `count` of them.
fn holders<'a>(nodes: &'a [TestNode], manifest: &Manifest, count: usize) -> Vec<&'a TestNode> {
    nodes
        .iter()
        .filter(|node| {
            manifest.chunks[0]
                .pieces
                .iter()
                .any(|piece| piece.node == node.id)
        })
        .take(count)
        .collect()
}

/// The first node list `wanted` accepts, within ten seconds.
async fn list_where(
    coordinator: &str,
    coordinators: &CoordinatorList,
    wanted: impl Fn(&NodeList) -> bool,
) -> NodeList {
    let client = NodeClient::new().unwrap();
    for _ in 0..100 {
        if let Ok((list, _)) = NodeList::fetch(&client, coordinator, coordinators).await {
            if wanted(&list) {
                return list;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no node list as wanted was published");
}

/// Takes in new locations until no piece of `manifest` is on `gone`, within
/// ten seconds, and returns how many moved.
async fn wait_for_repair(
    coordinators: &CoordinatorList,
    manifest: &mut Manifest,
    gone: &[&TestNode],
) -> usize {
    let client = NodeClient::new().unwrap();
    let mut moved = 0;
    for _ in 0..100 {
        moved += take_new_locations(&client, coordinators, manifest)
            .await
            .unwrap();
        let on_gone = manifest
            .chunks
            .iter()
            .flat_map(|chunk| &chunk.pieces)
            .any(|piece| gone.iter().any(|node| node.id == piece.node));
        if !on_gone {
            return moved;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not repair the chunks");
}

#[tokio::test]
async fn a_chunk_without_a_spare_is_repaired_at_once() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    let (nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 8, NodeSettings::default()).await;
    // Smaller than the smallest chunk, so the file is one chunk. With more,
    // the nodes leaving could take only one piece of another chunk, which
    // then waits the hour for its spare.
    let file = random_file(200_000, 21);
    let mut manifest = store_on(&list, &file, LEASE).await.unwrap();
    assert_eq!(manifest.chunks.len(), 1);
    let client = NodeClient::new().unwrap();
    let kept = register(&client, &coordinators, &manifest, now() + 3_600)
        .await
        .unwrap();
    assert_eq!(kept, manifest.chunks.len());
    // Two nodes that hold pieces of the first chunk leave: no spare is left.
    let holders = holders(&nodes, &manifest, 2);
    for node in &holders {
        node.stop();
    }

    let moved = wait_for_repair(&coordinators, &mut manifest, &holders).await;

    assert!(moved >= 2);
    // With the repaired pieces in place, two more nodes can go.
    let remaining: Vec<&TestNode> = nodes
        .iter()
        .filter(|node| !holders.iter().any(|gone| gone.id == node.id))
        .collect();
    remaining[0].stop();
    remaining[1].stop();
    let list = list_where(&coordinator, &coordinators, |list| list.nodes.len() <= 6).await;
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
}

#[tokio::test]
async fn a_chunk_with_a_spare_waits_for_the_delay() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    let (nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 7, NodeSettings::default()).await;
    let mut manifest = store_on(&list, &random_file(300_000, 22), LEASE)
        .await
        .unwrap();
    let client = NodeClient::new().unwrap();
    register(&client, &coordinators, &manifest, now() + 3_600)
        .await
        .unwrap();
    let holder = nodes
        .iter()
        .find(|node| manifest.chunks[0].pieces[0].node == node.id)
        .unwrap();

    holder.stop();
    // Long enough for the node to be marked down and several repair rounds.
    tokio::time::sleep(Duration::from_secs(2)).await;

    let moved = take_new_locations(&client, &coordinators, &mut manifest)
        .await
        .unwrap();
    assert_eq!(moved, 0);
}

#[tokio::test]
async fn nodes_that_require_tokens_are_paid_for_rebuilt_pieces() {
    let (_data, coordinator, coordinators) = start_coordinator(Duration::ZERO, &[]).await;
    let settings = NodeSettings {
        require_tokens: Some(coordinator.clone()),
        ..NodeSettings::default()
    };
    let (nodes, _) = start_registered_nodes(&coordinator, &coordinators, 7, settings).await;
    // Nodes take tokens only once the coordinator prices them.
    let list = list_where(&coordinator, &coordinators, |list| list.nodes.len() == 7).await;
    wait_for_prices(&coordinator).await;
    let client = NodeClient::new().unwrap();
    let cheap = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    let account = Account::generate();
    sign_up(
        &client,
        &coordinator,
        "ana@example.org",
        "pw",
        &account,
        cheap,
    )
    .await
    .unwrap();
    let auth = auth_key(&client, &coordinator, "ana@example.org", "pw")
        .await
        .unwrap();
    let mut wallet = get_tokens(
        &client,
        &coordinator,
        &coordinators,
        "ana@example.org",
        auth,
        TokenKind::Paid,
        7,
    )
    .await
    .unwrap();
    let node_urls = urls(&nodes);
    let by_url: Vec<&str> = node_urls.iter().map(String::as_str).collect();
    open_tabs(&client, &by_url, &mut wallet, 1).await.unwrap();
    let file = random_file(300_000, 23);
    let mut manifest = mesh_client::upload(
        &client,
        &list,
        &account.dedup_key(),
        file.as_slice(),
        LEASE,
        &[],
    )
    .await
    .unwrap();
    register(&client, &coordinators, &manifest, now() + 3_600)
        .await
        .unwrap();
    let holder = nodes
        .iter()
        .find(|node| manifest.chunks[0].pieces[0].node == node.id)
        .unwrap();

    holder.stop();
    let moved = wait_for_repair(&coordinators, &mut manifest, &[holder]).await;

    assert!(moved >= 1);
    let list = list_where(&coordinator, &coordinators, |list| list.nodes.len() == 6).await;
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
}

/// Waits up to ten seconds for the coordinator's first price table.
async fn wait_for_prices(coordinator: &str) {
    for _ in 0..100 {
        let response = reqwest::get(format!("{coordinator}/prices")).await;
        if response.is_ok_and(|response| response.status().is_success()) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator published no prices");
}

#[tokio::test]
async fn a_coordinator_keeps_only_the_chunks_it_is_a_keeper_of() {
    // Two more coordinators that never answer; this test only asks the
    // first. With three, each keeps about two thirds of the chunks.
    let others = [7, 8].map(|byte| ListedCoordinator {
        key: CoordinatorKey([byte; 32]),
        url: "http://127.0.0.1:9".into(),
    });
    let (_data, coordinator, own) = start_coordinator(Duration::ZERO, &others).await;
    let mut all = own.clone();
    all.coordinators.extend_from_slice(&others);
    // Registering checks no nodes, so made-up pieces do. Sixty chunks, so
    // that some are kept elsewhere whatever the coordinator's key.
    let chunks: Vec<ChunkRegistration> = (0..60u8)
        .map(|number| ChunkRegistration {
            secret: [number; 32],
            layout: Layout::new(2, 1).unwrap(),
            regions: 1,
            sealed_len: 100,
            expires_at: now() + 3_600,
            pieces: (0..3u8)
                .map(|position| RegisteredPiece {
                    id: PieceId::of(&[number, position]),
                    node: NodeId::of(&[position; 32]),
                })
                .collect(),
        })
        .collect();
    let request = RegisterChunks { chunks };

    let response = reqwest::Client::new()
        .post(format!("{coordinator}{CHUNKS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap();
    let answer: RegisterChunksResponse =
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();

    let expected: Vec<bool> = request
        .chunks
        .iter()
        .map(|chunk| {
            let id = chunk_id(chunk.pieces.iter().map(|piece| &piece.id));
            chunk_keepers(&id, &all).contains(&&own.coordinators[0])
        })
        .collect();
    assert_eq!(answer.accepted, expected);
    assert!(expected.contains(&false) && expected.contains(&true));
}

#[tokio::test]
async fn each_chunk_is_registered_with_its_two_keepers() {
    let hour = Duration::from_secs(60 * 60);
    let (_directories, all, tasks) = start_coordinators(3, hour).await;
    let nodes = start_nodes(NodeSettings::default()).await;
    let list = node_list(&nodes);
    // About eight chunks, so every coordinator keeps some and not others.
    let mut manifest = store_on(&list, &random_file(8_000_000, 28), LEASE)
        .await
        .unwrap();
    let client = NodeClient::new().unwrap();

    let kept = register(&client, &all, &manifest, now() + 3_600)
        .await
        .unwrap();

    assert_eq!(kept, manifest.chunks.len());
    for chunk in &manifest.chunks {
        let id = chunk_id(chunk.pieces.iter().map(|piece| &piece.id));
        let keepers = chunk_keepers(&id, &all);
        for coordinator in &all.coordinators {
            let is_keeper = keepers.contains(&coordinator);
            assert_eq!(keeps(&coordinator.url, &id).await, is_keeper);
        }
    }
    // With any one coordinator offline, registering and looking up still
    // work, since every chunk has another keeper.
    tasks[0].abort();
    let kept = register(&client, &all, &manifest, now() + 3_600)
        .await
        .unwrap();
    assert_eq!(kept, manifest.chunks.len());
    let moved = take_new_locations(&client, &all, &mut manifest)
        .await
        .unwrap();
    assert_eq!(moved, 0);
}

#[tokio::test]
async fn the_second_keeper_repairs_while_the_first_is_offline() {
    let (_directories, both, tasks) = start_coordinators(2, Duration::ZERO).await;
    let (nodes, list) = start_nodes_at_all(&both, 8).await;
    let file = random_file(200_000, 29);
    let mut manifest = store_on(&list, &file, LEASE).await.unwrap();
    let client = NodeClient::new().unwrap();
    register(&client, &both, &manifest, now() + 3_600)
        .await
        .unwrap();
    let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
    let keepers = chunk_keepers(&id, &both);
    let first = both
        .coordinators
        .iter()
        .position(|coordinator| coordinator == keepers[0])
        .unwrap();

    tasks[first].abort();
    let holders = holders(&nodes, &manifest, 2);
    for node in &holders {
        node.stop();
    }

    let moved = wait_for_repair(&both, &mut manifest, &holders).await;

    assert!(moved >= 2);
    let second = &keepers[1].url;
    let list = list_where(second, &both, |list| list.nodes.len() == 6).await;
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
}

#[tokio::test]
async fn the_second_keeper_repairs_a_chunk_the_first_does_not_keep() {
    let hour = Duration::from_secs(60 * 60);
    let (_directories, both, _tasks) = start_coordinators(2, hour).await;
    let (nodes, list) = start_nodes_at_all(&both, 8).await;
    let mut manifest = store_on(&list, &random_file(200_000, 31), LEASE)
        .await
        .unwrap();
    let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
    let second = chunk_keepers(&id, &both)[1].url.clone();
    // As when the first keeper was offline while the owner registered.
    let request = RegisterChunks {
        chunks: vec![registration_of(&manifest.chunks[0], now() + 3_600)],
    };
    reqwest::Client::new()
        .post(format!("{second}{CHUNKS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap();

    // No spare is left, so the chunk is due at once despite the hour.
    let holders = holders(&nodes, &manifest, 2);
    for node in &holders {
        node.stop();
    }

    assert!(wait_for_repair(&both, &mut manifest, &holders).await >= 2);
}

#[tokio::test]
async fn the_second_keeper_takes_in_what_the_first_repaired() {
    let (_directories, both, _tasks) = start_coordinators(2, Duration::ZERO).await;
    let (nodes, list) = start_nodes_at_all(&both, 8).await;
    let mut manifest = store_on(&list, &random_file(200_000, 30), LEASE)
        .await
        .unwrap();
    let client = NodeClient::new().unwrap();
    register(&client, &both, &manifest, now() + 3_600)
        .await
        .unwrap();
    let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
    let keepers = chunk_keepers(&id, &both);
    let holder = holders(&nodes, &manifest, 1);

    holder[0].stop();
    wait_for_repair(&both, &mut manifest, &holder).await;

    // The first repaired; the second, asking it before repairing, takes in
    // the same new location instead of rebuilding the piece elsewhere.
    let repaired = locations_at(&client, keepers[0], &id).await.unwrap();
    for _ in 0..100 {
        let second = locations_at(&client, keepers[1], &id).await.unwrap();
        if second.pieces == repaired.pieces {
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the second keeper did not take in the first's repair");
}

/// How an impostor dresses the answer it gives for a chunk.
type Forgery = fn(ChunkLocations) -> serde_json::Value;

/// The answer with nothing to prove who gave it.
fn unsigned(answer: ChunkLocations) -> serde_json::Value {
    serde_json::to_value(answer).unwrap()
}

/// The answer signed with a key no coordinator list has.
fn signed_by_a_stranger(answer: ChunkLocations) -> serde_json::Value {
    let stranger = SigningKey::from_bytes(&[9; 32]);
    serde_json::to_value(Signed::sign(&stranger, answer)).unwrap()
}

/// What an impostor says about the chunk `id`, written as hex: that its
/// pieces are `pieces`, or `None` that it doesn't keep the chunk, made to
/// look like a coordinator's answer by `forge`.
fn forged_answer(
    id: &str,
    pieces: &Option<Vec<RegisteredPiece>>,
    forge: Forgery,
) -> serde_json::Value {
    let mut chunk = [0u8; 32];
    hex::decode_to_slice(id, &mut chunk).unwrap();
    forge(ChunkLocations {
        chunk,
        signed_at: now(),
        pieces: pieces.clone(),
    })
}

/// Serves on `listener` as a coordinator that, for every chunk, says its
/// pieces are `pieces` or, with `None`, that it doesn't keep it, on both
/// lookup routes, with answers made by `forge`. Returns how many times it
/// has been asked about a single chunk, which is what a repairing coordinator
/// does, as opposed to a client asking about many.
fn impersonate_a_coordinator(
    listener: TcpListener,
    pieces: Option<Vec<RegisteredPiece>>,
    forge: Forgery,
) -> Arc<AtomicUsize> {
    let asked = Arc::new(AtomicUsize::new(0));
    let pieces_of_many = pieces.clone();
    let asked_one = asked.clone();
    let app = Router::new()
        .route(
            CHUNK_ROUTE,
            get(move |Path(id): Path<String>| async move {
                asked_one.fetch_add(1, Ordering::SeqCst);
                Json(forged_answer(&id, &pieces, forge))
            }),
        )
        .route(
            CHUNK_LOCATIONS_ROUTE,
            post(move |Json(request): Json<LocateChunks>| async move {
                let locations: Vec<serde_json::Value> = request
                    .chunks
                    .iter()
                    .map(|id| forged_answer(id, &pieces_of_many, forge))
                    .collect();
                Json(serde_json::json!({ "locations": locations }))
            }),
        );
    tokio::spawn(async move { axum::serve(listener, app).await });
    asked
}

/// A listener on the address of the stopped coordinator at `url`, once the
/// system lets go of it.
async fn listen_where_a_coordinator_was(url: &str) -> TcpListener {
    let address = url.trim_start_matches("http://");
    for _ in 0..100 {
        if let Ok(listener) = TcpListener::bind(address).await {
            return listener;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the address of the stopped coordinator stayed taken");
}

/// Stops the first keeper of a chunk, lets an impostor answer at its address
/// with `forge`, loses two pieces of the chunk, and checks that the second
/// keeper repairs it all the same.
async fn the_second_keeper_repairs_despite_an_impostor_at_the_first(forge: Forgery) {
    let (_directories, both, tasks) = start_coordinators(2, Duration::ZERO).await;
    let (nodes, list) = start_nodes_at_all(&both, 8).await;
    let file = random_file(200_000, 32);
    let mut manifest = store_on(&list, &file, LEASE).await.unwrap();
    let client = NodeClient::new().unwrap();
    register(&client, &both, &manifest, now() + 3_600)
        .await
        .unwrap();
    let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
    let keepers = chunk_keepers(&id, &both);
    let first = both
        .coordinators
        .iter()
        .position(|coordinator| coordinator == keepers[0])
        .unwrap();
    tasks[first].abort();
    // The impostor says the pieces are where the owner put them, so were it
    // believed, nothing would ever be repaired.
    let listener = listen_where_a_coordinator_was(&keepers[0].url).await;
    let pieces = registration_of(&manifest.chunks[0], now() + 3_600).pieces;
    impersonate_a_coordinator(listener, Some(pieces), forge);
    let holders = holders(&nodes, &manifest, 2);
    for node in &holders {
        node.stop();
    }

    let moved = wait_for_repair(&both, &mut manifest, &holders).await;

    assert!(moved >= 2);
    let list = list_where(&keepers[1].url, &both, |list| list.nodes.len() == 6).await;
    assert_eq!(
        download_bytes(&client, &list, &manifest).await.unwrap(),
        file
    );
}

/// Stops the first keeper of a chunk that has no spare piece left, lets an
/// impostor answer at its address that it doesn't keep the chunk, made to
/// look like an answer by `forge`, loses two pieces, and checks that the
/// second keeper, with an hour's repair delay, does not repair: only the
/// first keeper itself saying so would make it repair at once.
async fn the_second_keeper_waits_despite_an_impostor_saying_not_kept(forge: Forgery) {
    let hour = Duration::from_secs(60 * 60);
    let (_directories, both, tasks) = start_coordinators(2, hour).await;
    let (nodes, list) = start_nodes_at_all(&both, 8).await;
    let mut manifest = store_on(&list, &random_file(200_000, 33), LEASE)
        .await
        .unwrap();
    let client = NodeClient::new().unwrap();
    register(&client, &both, &manifest, now() + 3_600)
        .await
        .unwrap();
    let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
    let keepers = chunk_keepers(&id, &both);
    let first = both
        .coordinators
        .iter()
        .position(|coordinator| coordinator == keepers[0])
        .unwrap();
    tasks[first].abort();
    let listener = listen_where_a_coordinator_was(&keepers[0].url).await;
    let asked = impersonate_a_coordinator(listener, None, forge);
    let holders = holders(&nodes, &manifest, 2);
    for node in &holders {
        node.stop();
    }

    // The second keeper asks the impostor once the chunk is due, which is at
    // once since it has no spare piece, so a few questions in, it has had
    // every chance to believe it.
    for _ in 0..100 {
        if asked.load(Ordering::SeqCst) >= 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(asked.load(Ordering::SeqCst) >= 3);

    let moved = take_new_locations(&client, &both, &mut manifest)
        .await
        .unwrap();
    assert_eq!(moved, 0);
    // The two lost pieces are still on the nodes that went away.
    let on_gone = manifest.chunks[0]
        .pieces
        .iter()
        .filter(|piece| holders.iter().any(|node| node.id == piece.node))
        .count();
    assert_eq!(on_gone, 2);
}

#[tokio::test]
async fn the_second_keeper_repairs_when_the_first_keepers_url_answers_unsigned() {
    the_second_keeper_repairs_despite_an_impostor_at_the_first(unsigned).await;
}

#[tokio::test]
async fn the_second_keeper_repairs_when_the_first_keepers_url_answers_with_a_foreign_signature() {
    the_second_keeper_repairs_despite_an_impostor_at_the_first(signed_by_a_stranger).await;
}

#[tokio::test]
async fn the_second_keeper_does_not_repair_early_when_the_first_keepers_url_says_not_kept_unsigned()
{
    the_second_keeper_waits_despite_an_impostor_saying_not_kept(unsigned).await;
}

#[tokio::test]
async fn the_second_keeper_does_not_repair_early_when_the_first_keepers_url_says_not_kept_with_a_foreign_signature()
 {
    the_second_keeper_waits_despite_an_impostor_saying_not_kept(signed_by_a_stranger).await;
}

#[tokio::test]
async fn a_client_counts_a_signed_not_kept_as_an_answer_but_not_an_unsigned_one() {
    let hour = Duration::from_secs(60 * 60);
    // Nothing is registered, so the coordinator keeps no chunk.
    let (_data, _coordinator, listed) = start_coordinator(hour, &[]).await;
    let (_nodes, mut manifests) = store_small_files(1).await;
    let client = NodeClient::new().unwrap();
    let original = nodes_of(&manifests[0]);

    // The listed coordinator says it keeps nothing, signed: an answer that
    // moves nothing.
    let moved = take_new_locations(&client, &listed, &mut manifests[0])
        .await
        .unwrap();
    assert_eq!(moved, 0);

    // Whoever answers at its URL that it keeps nothing is not it, so the
    // client has had no answer from the keeper of its chunk.
    for forge in [unsigned as Forgery, signed_by_a_stranger] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut impostor = listed.clone();
        impostor.coordinators[0].url = format!("http://{}", listener.local_addr().unwrap());
        impersonate_a_coordinator(listener, None, forge);

        let refused = take_new_locations(&client, &impostor, &mut manifests[0]).await;

        assert!(refused.is_err());
    }
    assert_eq!(nodes_of(&manifests[0]), original);
}

#[tokio::test]
async fn a_client_takes_in_moved_locations_only_when_the_listed_coordinator_signed_them() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, listed) = start_coordinator(hour, &[]).await;
    let (_nodes, mut manifests) = store_small_files(1).await;
    let elsewhere = NodeId::of(&[9; 32]);
    let moved_pieces = registrations_with_first_piece_on(&manifests[0], elsewhere);
    let pieces = moved_pieces[0].pieces.clone();
    post_registrations(&coordinator, moved_pieces).await;
    let client = NodeClient::new().unwrap();
    let original = nodes_of(&manifests[0]);

    // The coordinator answers with its own key, which this list does not
    // have for it.
    let mut other_key = listed.clone();
    other_key.coordinators[0].key = CoordinatorKey([5; 32]);
    let refused = take_new_locations(&client, &other_key, &mut manifests[0]).await;
    assert!(matches!(
        refused,
        Err(RegisterError::NotTheCoordinators(
            LocationsError::NotTheKeeper
        ))
    ));
    assert_eq!(nodes_of(&manifests[0]), original);

    // Whoever answers at the URL of the listed coordinator, with the
    // pieces moved, is not it.
    for forge in [unsigned as Forgery, signed_by_a_stranger] {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut impostor = listed.clone();
        impostor.coordinators[0].url = format!("http://{}", listener.local_addr().unwrap());
        impersonate_a_coordinator(listener, Some(pieces.clone()), forge);

        let refused = take_new_locations(&client, &impostor, &mut manifests[0]).await;

        assert!(refused.is_err());
        assert_eq!(nodes_of(&manifests[0]), original);
    }

    // The coordinator the list names does move them.
    let moved = take_new_locations(&client, &listed, &mut manifests[0])
        .await
        .unwrap();
    assert_eq!(moved, 1);
    assert_eq!(manifests[0].chunks[0].pieces[0].node, elsewhere);
}

/// An index session of `account` on `list`, registering with
/// `coordinators` if given.
fn session<'a>(
    client: &'a NodeClient,
    list: &'a NodeList,
    account: &'a Account,
    coordinators: Option<&'a CoordinatorList>,
) -> Session<'a> {
    Session {
        client,
        list,
        account,
        device: "laptop".into(),
        lease: LEASE,
        coordinators,
    }
}

/// Uploads `file` under the session's account and adds it to `index` as
/// `name`.
async fn store_in_index(index: &mut Index, session: &Session<'_>, name: &str, file: &[u8]) {
    let manifest = upload(
        session.client,
        session.list,
        &session.account.dedup_key(),
        file,
        LEASE,
        &[],
    )
    .await
    .unwrap();
    index
        .add_file(session, name, &manifest, now() + LEASE.as_secs())
        .await
        .unwrap();
}

/// The manifest of the commit the account's pointer names.
async fn head_commit(client: &NodeClient, list: &NodeList, account: &Account) -> Manifest {
    let owner = account.pointer_key().verifying_key().to_bytes();
    let (head, _) = read_head(client, list, &owner, &account.message_key(), None)
        .await
        .unwrap();
    head.manifest
}

/// Whether `coordinator` says it keeps the chunk `id`: its answer is `200`
/// either way, and only the signed body says whether it keeps the chunk.
async fn keeps(coordinator: &str, id: &[u8; 32]) -> bool {
    let response = reqwest::get(format!("{coordinator}{}", chunk_path(id)))
        .await
        .unwrap();
    assert!(response.status().is_success());
    let answer: Signed<ChunkLocations> =
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    answer.body.pieces.is_some()
}

/// Whether `coordinator` keeps every chunk of `manifest`.
async fn all_registered(coordinator: &str, manifest: &Manifest) -> bool {
    for chunk in &manifest.chunks {
        let id = chunk_id(chunk.pieces.iter().map(|piece| &piece.id));
        if !keeps(coordinator, &id).await {
            return false;
        }
    }
    true
}

#[tokio::test]
async fn files_and_commits_stored_through_the_index_are_registered() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    let (_nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 6, NodeSettings::default()).await;
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let session = session(&client, &list, &account, Some(&coordinators));
    let mut index = Index::default();

    store_in_index(&mut index, &session, "notes.txt", &random_file(300_000, 25)).await;

    let file = index.file("notes.txt").unwrap().unwrap();
    assert!(all_registered(&coordinator, &file.manifest).await);
    let commit = head_commit(&client, &list, &account).await;
    assert!(all_registered(&coordinator, &commit).await);
}

#[tokio::test]
async fn renewing_the_index_registers_what_was_stored_without_a_coordinator() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    let (_nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 6, NodeSettings::default()).await;
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let mut index = Index::default();
    let without = session(&client, &list, &account, None);
    store_in_index(&mut index, &without, "notes.txt", &random_file(300_000, 26)).await;
    let file = index.file("notes.txt").unwrap().unwrap();
    assert!(!all_registered(&coordinator, &file.manifest).await);
    let first_commit = head_commit(&client, &list, &account).await;

    index
        .renew(&session(&client, &list, &account, Some(&coordinators)))
        .await
        .unwrap();

    assert!(all_registered(&coordinator, &file.manifest).await);
    assert!(all_registered(&coordinator, &first_commit).await);
    let renewal_commit = head_commit(&client, &list, &account).await;
    assert!(all_registered(&coordinator, &renewal_commit).await);
}

#[tokio::test]
async fn reading_the_index_takes_in_pieces_the_coordinator_moved() {
    let (_data, coordinator, coordinators) = start_coordinator(Duration::ZERO, &[]).await;
    let (nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 8, NodeSettings::default()).await;
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let mut laptop = Index::default();
    let laptop_session = session(&client, &list, &account, Some(&coordinators));
    store_in_index(
        &mut laptop,
        &laptop_session,
        "notes.txt",
        &random_file(200_000, 27),
    )
    .await;
    let mut stored = laptop.file("notes.txt").unwrap().unwrap().manifest;
    let holder = nodes
        .iter()
        .find(|node| stored.chunks[0].pieces[0].node == node.id)
        .unwrap();
    holder.stop();
    wait_for_repair(&coordinators, &mut stored, &[holder]).await;
    let list = list_where(&coordinator, &coordinators, |list| list.nodes.len() == 7).await;

    let mut phone = Index::default();
    phone
        .pull(&session(&client, &list, &account, Some(&coordinators)))
        .await
        .unwrap();

    let on_phone = phone.file("notes.txt").unwrap().unwrap().manifest;
    assert_eq!(nodes_of(&on_phone), nodes_of(&stored));
    // The phone saved the move, so a device without the coordinator sees it.
    let mut tablet = Index::default();
    tablet
        .pull(&session(&client, &list, &account, None))
        .await
        .unwrap();
    let on_tablet = tablet.file("notes.txt").unwrap().unwrap().manifest;
    assert_eq!(nodes_of(&on_tablet), nodes_of(&stored));
}

/// The node of every piece of `manifest`, chunk by chunk.
fn nodes_of(manifest: &Manifest) -> Vec<NodeId> {
    manifest
        .chunks
        .iter()
        .flat_map(|chunk| &chunk.pieces)
        .map(|piece| piece.node)
        .collect()
}

/// Settings of a coordinator that shares the chunks among `all` and
/// otherwise runs as by default, which looks over registered chunks only
/// every five minutes, so a test sees only the locations it registered.
fn quiet_settings(all: CoordinatorList) -> CoordinatorSettings {
    CoordinatorSettings {
        coordinators: Some(all),
        ..CoordinatorSettings::default()
    }
}

/// `list` with each coordinator's URL replaced by that of a proxy logging
/// its requests, and the logs in the list's order.
async fn through_counting_proxies(
    list: &CoordinatorList,
) -> (CoordinatorList, Vec<Arc<Mutex<Vec<String>>>>) {
    let mut proxied = list.clone();
    let mut logs = Vec::new();
    for coordinator in &mut proxied.coordinators {
        let log = Arc::new(Mutex::new(Vec::new()));
        coordinator.url = start_counting_proxy(coordinator.url.clone(), log.clone()).await;
        logs.push(log);
    }
    (proxied, logs)
}

/// The registrations of the chunks of `manifest`, with the first piece of
/// each said to be on `node`, as after repair moved it.
fn registrations_with_first_piece_on(manifest: &Manifest, node: NodeId) -> Vec<ChunkRegistration> {
    manifest
        .chunks
        .iter()
        .map(|chunk| {
            let mut registration = registration_of(chunk, now() + 3_600);
            registration.pieces[0].node = node;
            registration
        })
        .collect()
}

/// Registers `registrations` at the one coordinator at `coordinator`, which
/// must keep them all.
async fn post_registrations(coordinator: &str, registrations: Vec<ChunkRegistration>) {
    let request = RegisterChunks {
        chunks: registrations,
    };
    let response = reqwest::Client::new()
        .post(format!("{coordinator}{CHUNKS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap();
    let answer: RegisterChunksResponse =
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert!(answer.accepted.iter().all(|&accepted| accepted));
}

/// Nodes and `count` files stored on them, each small enough for one chunk.
async fn store_small_files(count: u64) -> (Vec<TestNode>, Vec<Manifest>) {
    let nodes = start_nodes(NodeSettings::default()).await;
    let list = node_list(&nodes);
    let mut manifests = Vec::new();
    for seed in 0..count {
        let file = random_file(200_000, 40 + seed);
        manifests.push(store_on(&list, &file, LEASE).await.unwrap());
    }
    (nodes, manifests)
}

/// Asks the coordinator at `coordinator` for the locations of `chunks`.
async fn ask_locations(coordinator: &str, chunks: Vec<String>) -> reqwest::Response {
    let request = LocateChunks { chunks };
    reqwest::Client::new()
        .post(format!("{coordinator}{CHUNK_LOCATIONS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap()
}

#[tokio::test]
async fn many_chunks_are_asked_in_one_request_per_keeper() {
    let (_directories, all, _tasks) = start_coordinators_with(2, quiet_settings).await;
    let (_nodes, mut manifests) = store_small_files(3).await;
    let elsewhere = NodeId::of(&[9; 32]);
    // Repair moved the first piece of the first and the last file's chunk.
    let mut registrations = registrations_with_first_piece_on(&manifests[0], elsewhere);
    registrations.push(registration_of(&manifests[1].chunks[0], now() + 3_600));
    registrations.extend(registrations_with_first_piece_on(&manifests[2], elsewhere));
    let client = NodeClient::new().unwrap();
    send_registrations(&client, &all, registrations)
        .await
        .unwrap();
    // A fourth file that shares the first one's chunk.
    let mut shared = manifests[0].clone();
    let (proxied, logs) = through_counting_proxies(&all).await;

    let mut asked: Vec<&mut Manifest> = manifests.iter_mut().chain([&mut shared]).collect();
    let moved = take_all_new_locations(&client, &proxied, &mut asked)
        .await
        .unwrap();

    assert_eq!(moved, [1, 0, 1, 1]);
    assert_eq!(manifests[0].chunks[0].pieces[0].node, elsewhere);
    assert_ne!(manifests[1].chunks[0].pieces[0].node, elsewhere);
    assert_eq!(manifests[2].chunks[0].pieces[0].node, elsewhere);
    // Both keepers keep every chunk, and each was asked once.
    for log in logs {
        assert_eq!(*log.lock().unwrap(), ["POST /chunk-locations"]);
    }
}

#[tokio::test]
async fn the_first_keepers_word_counts_for_every_chunk_of_a_batch() {
    let (_directories, all, _tasks) = start_coordinators_with(2, quiet_settings).await;
    // Six chunks, so that the keepers are in a different order for some.
    let (_nodes, mut manifests) = store_small_files(6).await;
    let first_says = NodeId::of(&[1; 32]);
    let second_says = NodeId::of(&[2; 32]);
    for manifest in &manifests {
        let id = chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id));
        let keepers = chunk_keepers(&id, &all);
        for (keeper, node) in keepers.into_iter().zip([first_says, second_says]) {
            let registrations = registrations_with_first_piece_on(manifest, node);
            post_registrations(&keeper.url, registrations).await;
        }
    }
    let client = NodeClient::new().unwrap();

    let mut asked: Vec<&mut Manifest> = manifests.iter_mut().collect();
    let moved = take_all_new_locations(&client, &all, &mut asked)
        .await
        .unwrap();

    assert_eq!(moved, [1; 6]);
    for manifest in &manifests {
        assert_eq!(manifest.chunks[0].pieces[0].node, first_says);
    }
}

#[tokio::test]
async fn looking_up_many_chunks_needs_only_one_keeper_to_answer() {
    let (_directories, all, tasks) = start_coordinators_with(2, quiet_settings).await;
    let (_nodes, mut manifests) = store_small_files(2).await;
    let registrations = manifests
        .iter()
        .map(|manifest| registration_of(&manifest.chunks[0], now() + 3_600))
        .collect();
    send_registrations(&NodeClient::new().unwrap(), &all, registrations)
        .await
        .unwrap();
    let mut asked: Vec<&mut Manifest> = manifests.iter_mut().collect();

    // A new client for each lookup, so no connection to a keeper that has
    // been stopped is kept alive.
    tasks[0].abort();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let moved = take_all_new_locations(&NodeClient::new().unwrap(), &all, &mut asked)
        .await
        .unwrap();
    assert_eq!(moved, [0, 0]);

    tasks[1].abort();
    tokio::time::sleep(Duration::from_millis(100)).await;
    let lookup = take_all_new_locations(&NodeClient::new().unwrap(), &all, &mut asked).await;
    assert!(lookup.is_err());
}

#[tokio::test]
async fn the_lookup_route_answers_in_order_and_refuses_bad_requests() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    // Registering checks no nodes, so made-up pieces do.
    let registration = ChunkRegistration {
        secret: [1; 32],
        layout: Layout::new(2, 1).unwrap(),
        regions: 1,
        sealed_len: 100,
        expires_at: now() + 3_600,
        pieces: (0..3u8)
            .map(|position| RegisteredPiece {
                id: PieceId::of(&[position]),
                node: NodeId::of(&[position; 32]),
            })
            .collect(),
    };
    post_registrations(&coordinator, vec![registration.clone()]).await;
    let kept = hex::encode(chunk_id(registration.pieces.iter().map(|piece| &piece.id)));
    let unknown = hex::encode([0u8; 32]);

    let response = ask_locations(&coordinator, vec![unknown.clone(), kept.clone()]).await;
    assert!(response.status().is_success());
    let answer: LocateChunksResponse =
        serde_json::from_slice(&response.bytes().await.unwrap()).unwrap();
    assert_eq!(answer.locations.len(), 2);
    // A chunk the coordinator doesn't keep gets a signed answer too, so
    // whoever asks can tell it from an impostor's.
    let keeper = &coordinators.coordinators[0].key;
    let [not_kept, found] = &answer.locations[..] else {
        panic!("one answer for each chunk asked");
    };
    assert_eq!(check_locations(not_kept, keeper, &[0; 32]), Ok(()));
    assert_eq!(not_kept.body.pieces, None);
    let kept_id = chunk_id(registration.pieces.iter().map(|piece| &piece.id));
    assert_eq!(check_locations(found, keeper, &kept_id), Ok(()));
    assert_eq!(found.body.pieces, Some(registration.pieces.clone()));
    // The answer for one chunk is not one for the other.
    assert_eq!(
        check_locations(not_kept, keeper, &kept_id),
        Err(LocationsError::WrongChunk)
    );

    let too_many = vec![kept; MAX_CHUNKS_PER_REQUEST + 1];
    let response = ask_locations(&coordinator, too_many).await;
    assert_eq!(response.status(), 400);
    let response = ask_locations(&coordinator, vec![unknown, "not hex".into()]).await;
    assert_eq!(response.status(), 400);
}

#[tokio::test]
async fn pulling_the_index_asks_each_coordinator_once_and_takes_in_the_moved_file() {
    let hour = Duration::from_secs(60 * 60);
    let (_data, coordinator, coordinators) = start_coordinator(hour, &[]).await;
    let (_nodes, list) =
        start_registered_nodes(&coordinator, &coordinators, 6, NodeSettings::default()).await;
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let mut laptop = Index::default();
    let laptop_session = session(&client, &list, &account, Some(&coordinators));
    for (seed, name) in ["a.txt", "b.txt", "c.txt"].into_iter().enumerate() {
        let file = random_file(200_000, 50 + seed as u64);
        store_in_index(&mut laptop, &laptop_session, name, &file).await;
    }
    // Repair moved the first piece of the middle file's chunk to the node of
    // its second piece. That node is up, so the running coordinator has
    // nothing to repair and keeps what was registered.
    let middle = laptop.file("b.txt").unwrap().unwrap().manifest;
    let elsewhere = middle.chunks[0].pieces[1].node;
    let registrations = registrations_with_first_piece_on(&middle, elsewhere);
    send_registrations(&client, &coordinators, registrations)
        .await
        .unwrap();
    let (proxied, logs) = through_counting_proxies(&coordinators).await;

    let mut phone = Index::default();
    phone
        .pull(&session(&client, &list, &account, Some(&proxied)))
        .await
        .unwrap();

    // One request for the three files' chunks. Saving the moved file then
    // registers the new commit, which is no lookup.
    let lookups: Vec<String> = logs[0]
        .lock()
        .unwrap()
        .iter()
        .filter(|request| !request.starts_with("POST /chunks"))
        .cloned()
        .collect();
    assert_eq!(lookups, ["POST /chunk-locations"]);
    for name in ["a.txt", "c.txt"] {
        let on_laptop = laptop.file(name).unwrap().unwrap().manifest;
        let on_phone = phone.file(name).unwrap().unwrap().manifest;
        assert_eq!(nodes_of(&on_phone), nodes_of(&on_laptop));
    }
    let on_phone = phone.file("b.txt").unwrap().unwrap().manifest;
    assert_eq!(on_phone.chunks[0].pieces[0].node, elsewhere);
    assert_eq!(nodes_of(&on_phone)[1..], nodes_of(&middle)[1..]);
}
