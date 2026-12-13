//! Chunk registrations and a coordinator that announced it leaves: new
//! registrations go to the two coordinators that stay, chunks registered at
//! the leaving one before the announcement are still found there while it is
//! listed, and it still repairs them if the first keeper is out.

mod test_nodes;

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use mesh_client::chunk_registration::{
    locations_at, registration_of, send_registrations, take_new_locations,
};
use mesh_client::{Manifest, NodeClient, NodeList};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::chunk_registry::{
    CHUNKS_ROUTE, ChunkRegistration, RegisterChunks, RegisteredPiece, chunk_id, chunk_keepers,
    chunk_path,
};
use mesh_core::layout::Layout;
use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::{NodeId, PieceId};
use mesh_node::{NodeSettings, Registration};
use tempfile::TempDir;
use test_nodes::{TestNode, node_list, random_file, start_nodes, store_on};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

/// When the announced coordinator leaves, far from now.
const LEAVES_AT: u64 = 4_000_000_000;

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs()
}

/// Three coordinators that know the list in which one of them announced it
/// leaves, as after the list changed and they restarted with it.
struct Coordinators {
    _directories: Vec<TempDir>,
    /// The list with the announcement.
    announced: CoordinatorList,
    /// The same list before the announcement.
    before: CoordinatorList,
    /// The position on the list of the coordinator that leaves.
    leaving: usize,
    tasks: Vec<JoinHandle<()>>,
}

/// Starts three coordinators, of which the one that is first keeper of the
/// chunk `id` before the announcement is the one that leaves.
async fn start_announcing(id: &[u8; 32], repair_delay: Duration) -> Coordinators {
    let mut directories = Vec::new();
    let mut started = Vec::new();
    let mut listed = Vec::new();
    for _ in 0..3 {
        let directory = tempfile::tempdir().unwrap();
        let data = CoordinatorData::open(directory.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listed.push(ListedCoordinator {
            key: data.public_key(),
            url: format!("http://{}", listener.local_addr().unwrap()),
            leaving_at: None,
        });
        directories.push(directory);
        started.push((data, listener));
    }
    let before = CoordinatorList {
        version: 1,
        coordinators: listed,
    };
    let first_keeper = chunk_keepers(id, &before)[0].key;
    let leaving = before
        .coordinators
        .iter()
        .position(|coordinator| coordinator.key == first_keeper)
        .unwrap();
    let mut announced = before.clone();
    announced.coordinators[leaving].leaving_at = Some(LEAVES_AT);
    let mut tasks = Vec::new();
    for (data, listener) in started {
        let settings = CoordinatorSettings {
            publish_interval: Duration::from_millis(100),
            probe_interval: Duration::from_millis(100),
            speed_test_interval: Duration::from_millis(100),
            repair_interval: Duration::from_millis(100),
            repair_delay,
            coordinators: Some(announced.clone()),
            ..CoordinatorSettings::default()
        };
        tasks.push(tokio::spawn(async move {
            let _ = mesh_coordinator::serve(listener, data, settings).await;
        }));
    }
    Coordinators {
        _directories: directories,
        announced,
        before,
        leaving,
        tasks,
    }
}

/// Whether the coordinator at `url` answers for the chunk `id`.
async fn knows_chunk(url: &str, id: &[u8; 32]) -> bool {
    let response = reqwest::get(format!("{url}{}", chunk_path(id)))
        .await
        .unwrap();
    response.status().is_success()
}

/// Registers `registrations` at the coordinator at `url` alone, as a device
/// did before it saw the announcement.
async fn register_at(url: &str, registrations: Vec<ChunkRegistration>) {
    let request = RegisterChunks {
        chunks: registrations,
    };
    let response = reqwest::Client::new()
        .post(format!("{url}{CHUNKS_ROUTE}"))
        .header("content-type", "application/json")
        .body(serde_json::to_vec(&request).unwrap())
        .send()
        .await
        .unwrap();
    assert!(response.status().is_success());
}

/// The id of the first chunk of `manifest`.
fn first_chunk_id(manifest: &Manifest) -> [u8; 32] {
    chunk_id(manifest.chunks[0].pieces.iter().map(|piece| &piece.id))
}

#[tokio::test]
async fn new_registrations_skip_a_leaving_coordinator() {
    let network = start_announcing(&[1; 32], Duration::from_secs(3600)).await;
    // Made-up chunks, since registering checks no nodes. Sixty, so that the
    // leaving coordinator would have been a keeper of many.
    let registrations: Vec<ChunkRegistration> = (0..60u8)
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
    let ids: Vec<[u8; 32]> = registrations
        .iter()
        .map(|registration| chunk_id(registration.pieces.iter().map(|piece| &piece.id)))
        .collect();
    // Without the announcement the leaving coordinator would keep some.
    let leaving = &network.before.coordinators[network.leaving];
    assert!(
        ids.iter()
            .any(|id| chunk_keepers(id, &network.before).contains(&leaving))
    );
    let client = NodeClient::new().unwrap();

    let kept = send_registrations(&client, &network.announced, registrations)
        .await
        .unwrap();

    assert_eq!(kept, 60);
    for id in &ids {
        for (position, coordinator) in network.announced.coordinators.iter().enumerate() {
            // The other two stay, so each of them keeps every chunk.
            assert_eq!(
                knows_chunk(&coordinator.url, id).await,
                position != network.leaving
            );
        }
    }
}

#[tokio::test]
async fn chunks_registered_before_the_announcement_are_found_while_it_is_listed() {
    let nodes = start_nodes(NodeSettings::default()).await;
    let mut manifest = store_on(&node_list(&nodes), &random_file(8_000_000, 41), LEASE)
        .await
        .unwrap();
    let network = start_announcing(&first_chunk_id(&manifest), Duration::from_secs(3600)).await;
    let leaving = &network.announced.coordinators[network.leaving];
    // The chunks the leaving coordinator kept before the announcement.
    manifest.chunks.retain(|chunk| {
        let id = chunk_id(chunk.pieces.iter().map(|piece| &piece.id));
        chunk_keepers(&id, &network.before)
            .iter()
            .any(|keeper| keeper.key == leaving.key)
    });
    assert!(!manifest.chunks.is_empty());
    // Registered there, each with its first piece on another node, which is
    // what the device should learn from asking.
    let elsewhere = NodeId::of(&[99; 32]);
    let registrations = manifest
        .chunks
        .iter()
        .map(|chunk| {
            let mut registration = registration_of(chunk, now() + 3_600);
            registration.pieces[0].node = elsewhere;
            registration
        })
        .collect();
    register_at(&leaving.url, registrations).await;
    // Only the leaving coordinator can answer, so finding the chunks shows
    // that it is asked.
    for (position, task) in network.tasks.iter().enumerate() {
        if position != network.leaving {
            task.abort();
        }
    }
    let client = NodeClient::new().unwrap();

    let moved = take_new_locations(&client, &network.announced, &mut manifest)
        .await
        .unwrap();

    assert_eq!(moved, manifest.chunks.len());
    for chunk in &manifest.chunks {
        assert_eq!(chunk.pieces[0].node, elsewhere);
    }
}

#[tokio::test]
async fn a_leaving_coordinator_still_repairs_what_was_registered_there() {
    // Two more than a chunk has pieces, so that the pieces of the nodes that
    // go can be rebuilt on the others.
    let mut nodes = Vec::new();
    for _ in 0..8 {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    // Smaller than the smallest chunk, so the file is one chunk.
    let file = random_file(200_000, 42);
    let mut manifest = store_on(&node_list(&nodes), &file, LEASE).await.unwrap();
    assert_eq!(manifest.chunks.len(), 1);
    let network = start_announcing(&first_chunk_id(&manifest), Duration::ZERO).await;
    let leaving = &network.announced.coordinators[network.leaving];
    register_nodes(&nodes, &leaving.url).await;
    wait_for_node_list(&leaving.url, &network.announced, nodes.len()).await;
    register_at(
        &leaving.url,
        vec![registration_of(&manifest.chunks[0], now() + 3_600)],
    )
    .await;
    // Both coordinators that stay are out, so the first keeper does not
    // answer and the leaving coordinator, last of the holders, takes over.
    for (position, task) in network.tasks.iter().enumerate() {
        if position != network.leaving {
            task.abort();
        }
    }
    // Two nodes that hold pieces of the chunk go: no spare is left.
    let gone: Vec<&TestNode> = nodes
        .iter()
        .filter(|node| {
            manifest.chunks[0]
                .pieces
                .iter()
                .any(|piece| piece.node == node.id)
        })
        .take(2)
        .collect();
    for node in &gone {
        node.stop();
    }
    let client = NodeClient::new().unwrap();

    for _ in 0..100 {
        take_new_locations(&client, &network.announced, &mut manifest)
            .await
            .unwrap();
        let on_gone = manifest.chunks[0]
            .pieces
            .iter()
            .any(|piece| gone.iter().any(|node| node.id == piece.node));
        if !on_gone {
            let id = first_chunk_id(&manifest);
            let locations = locations_at(&client, &leaving.url, &id).await.unwrap();
            assert!(locations.is_some());
            return;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the leaving coordinator did not repair the chunk");
}

/// Waits up to ten seconds until the node list of the coordinator at `url`
/// holds `count` nodes. Repair places pieces on listed nodes only, so nodes
/// that stop before they are listed leave it nowhere to rebuild.
async fn wait_for_node_list(url: &str, coordinators: &CoordinatorList, count: usize) {
    let client = NodeClient::new().unwrap();
    for _ in 0..100 {
        if let Ok((list, _)) = NodeList::fetch(&client, url, coordinators).await {
            if list.nodes.len() == count {
                return;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator did not list {count} nodes");
}

/// Registers each of `nodes` at the coordinator at `coordinator`.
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
