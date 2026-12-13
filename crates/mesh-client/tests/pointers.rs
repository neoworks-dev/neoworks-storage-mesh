//! Writing and reading signed pointers on real nodes over HTTP.

mod test_nodes;

use std::collections::HashSet;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::Router;
use axum::http::header::CONTENT_TYPE;
use axum::routing::post;
use mesh_client::pointers::{
    POINTER_COPIES, PointerQuery, ReadPointerError, WritePointerError, copy_pointer, pointer_nodes,
    read_pointer, read_pointers, write_pointer,
};
use mesh_client::{NodeClient, NodeList, NodeRequestError};
use mesh_core::pointer::{Pointer, SigningKey};
use mesh_core::protocol::{BATCH_POINTER_ROUTE, BatchPointerResponse, MAX_BATCH_POINTERS};
use mesh_node::NodeSettings;
use test_nodes::{TestNode, node_list, start_counting_proxy};
use tokio::net::TcpListener;

const LEASE: Duration = Duration::from_secs(24 * 60 * 60);

async fn start(count: usize) -> Vec<TestNode> {
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    nodes
}

fn owner_key() -> SigningKey {
    SigningKey::from_bytes(&[5; 32])
}

fn pointer(version: u64) -> Pointer {
    Pointer::sign(
        &owner_key(),
        version,
        format!("index v{version}").into_bytes(),
    )
    .unwrap()
}

#[tokio::test]
async fn a_written_pointer_reads_back_from_its_nodes() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();

    let stored = write_pointer(&client, &list, &pointer(1), LEASE)
        .await
        .unwrap();
    let read = read_pointer(&client, &list, &pointer(1).owner, None)
        .await
        .unwrap();

    assert_eq!(stored, POINTER_COPIES);
    assert_eq!(read.pointer, pointer(1));
    assert!(read.lagging.is_empty());
}

#[tokio::test]
async fn the_newest_version_wins_and_older_ones_are_refused() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    write_pointer(&client, &list, &pointer(1), LEASE)
        .await
        .unwrap();
    write_pointer(&client, &list, &pointer(2), LEASE)
        .await
        .unwrap();

    let stale_write = write_pointer(&client, &list, &pointer(1), LEASE).await;
    let read = read_pointer(&client, &list, &pointer(1).owner, None)
        .await
        .unwrap();

    assert_eq!(
        stale_write,
        Err(WritePointerError::NotNewest {
            held_version: 2,
            offered: 1
        })
    );
    assert_eq!(read.pointer.version, 2);
}

#[tokio::test]
async fn a_version_older_than_one_seen_before_is_refused() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    write_pointer(&client, &list, &pointer(3), LEASE)
        .await
        .unwrap();

    let result = read_pointer(&client, &list, &pointer(3).owner, Some(5)).await;

    assert_eq!(
        result.unwrap_err(),
        ReadPointerError::Rollback {
            found: 3,
            last_seen: 5
        }
    );
}

#[tokio::test]
async fn nodes_that_joined_the_list_are_caught_up_on_reading() {
    let mut nodes = start(10).await;
    let client = NodeClient::new().unwrap();
    write_pointer(&client, &node_list(&nodes), &pointer(1), LEASE)
        .await
        .unwrap();
    nodes.extend(start(20).await);
    let list = node_list(&nodes);
    let owner = pointer(1).owner;
    // With three times as many nodes, some of the new ones rank in the top ten.
    let newcomers_picked = pointer_nodes(&owner, &list)
        .iter()
        .filter(|node| nodes[10..].iter().any(|new| new.url == node.url))
        .count();
    assert!(newcomers_picked > 0);

    let read = read_pointer(&client, &list, &owner, None).await.unwrap();
    assert_eq!(read.lagging.len(), newcomers_picked);
    let copied = copy_pointer(&client, &read.lagging, &read.pointer, LEASE).await;
    let again = read_pointer(&client, &list, &owner, None).await.unwrap();

    assert_eq!(copied, newcomers_picked);
    assert!(again.lagging.is_empty());
}

/// A node list like `nodes` in which each node is reached through a proxy
/// that records its requests in `log`.
async fn list_through_proxies(nodes: &[TestNode], log: &Arc<Mutex<Vec<String>>>) -> NodeList {
    let mut list = node_list(nodes);
    for node in &mut list.nodes {
        node.url = start_counting_proxy(node.url.clone(), log.clone()).await;
    }
    list
}

/// A pointer of the owner with key seed `seed`.
fn pointer_of(seed: u8, version: u64) -> Pointer {
    let key = SigningKey::from_bytes(&[seed; 32]);
    Pointer::sign(&key, version, b"index".to_vec()).unwrap()
}

#[tokio::test]
async fn many_pointers_are_read_with_one_request_per_node() {
    let nodes = start(12).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let list = list_through_proxies(&nodes, &log).await;
    let client = NodeClient::new().unwrap();
    let pointers: Vec<Pointer> = (1..=5).map(|seed| pointer_of(seed, 1)).collect();
    for pointer in &pointers {
        write_pointer(&client, &list, pointer, LEASE).await.unwrap();
    }
    let holders: HashSet<&str> = pointers
        .iter()
        .flat_map(|pointer| pointer_nodes(&pointer.owner, &list))
        .map(|node| node.url.as_str())
        .collect();
    let queries: Vec<PointerQuery> = pointers
        .iter()
        .map(|pointer| PointerQuery {
            owner: pointer.owner,
            last_seen: None,
        })
        .collect();
    log.lock().unwrap().clear();

    let reads = read_pointers(&client, &list, &queries).await;

    for (read, pointer) in reads.into_iter().zip(&pointers) {
        let read = read.unwrap();
        assert_eq!(&read.pointer, pointer);
        assert!(read.lagging.is_empty());
    }
    // Every node that holds one of them is asked, and only once.
    let requests = log.lock().unwrap().clone();
    assert!(requests.iter().all(|request| request == "POST /pointers"));
    assert_eq!(requests.len(), holders.len());
}

#[tokio::test]
async fn each_pointer_in_a_batch_is_judged_alone() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    write_pointer(&client, &list, &pointer_of(1, 3), LEASE)
        .await
        .unwrap();
    let owner = pointer_of(1, 3).owner;
    let never_written = pointer_of(2, 1).owner;
    let queries = [
        PointerQuery {
            owner,
            last_seen: Some(5),
        },
        PointerQuery {
            owner: never_written,
            last_seen: None,
        },
        PointerQuery {
            owner,
            last_seen: None,
        },
    ];

    let reads = read_pointers(&client, &list, &queries).await;

    assert_eq!(
        reads[0].as_ref().unwrap_err(),
        &ReadPointerError::Rollback {
            found: 3,
            last_seen: 5
        }
    );
    assert_eq!(reads[1].as_ref().unwrap_err(), &ReadPointerError::NotFound);
    assert_eq!(reads[2].as_ref().unwrap().pointer.version, 3);
}

#[tokio::test]
async fn a_batch_larger_than_one_request_allows_is_split() {
    let nodes = start(1).await;
    let log = Arc::new(Mutex::new(Vec::new()));
    let node = start_counting_proxy(nodes[0].url.clone(), log.clone()).await;
    let client = NodeClient::new().unwrap();
    let owners: Vec<[u8; 32]> = (0..=MAX_BATCH_POINTERS as u32)
        .map(|index| {
            let mut owner = [0u8; 32];
            owner[..4].copy_from_slice(&index.to_be_bytes());
            owner
        })
        .collect();

    let pointers = client.get_pointers(&node, &owners).await.unwrap();

    assert_eq!(pointers.len(), owners.len());
    assert!(pointers.iter().all(Option::is_none));
    assert_eq!(log.lock().unwrap().len(), 2);
}

/// The URL of a node that answers every batch read with `answer`.
async fn start_node_answering(answer: BatchPointerResponse) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let body = serde_json::to_vec(&answer).unwrap();
    let respond = move || {
        let body = body.clone();
        async move { ([(CONTENT_TYPE, "application/json")], body) }
    };
    let app = Router::new().route(BATCH_POINTER_ROUTE, post(respond));
    tokio::spawn(async move { axum::serve(listener, app).await });
    url
}

#[tokio::test]
async fn a_pointer_of_another_owner_in_a_batch_is_forged() {
    let asked = pointer_of(1, 1).owner;
    let other = pointer_of(2, 1);
    let node = start_node_answering(BatchPointerResponse {
        pointers: vec![Some(other)],
    })
    .await;
    let client = NodeClient::new().unwrap();

    let result = client.get_pointers(&node, &[asked]).await;

    assert!(matches!(
        result,
        Err(NodeRequestError::ForgedPointer { .. })
    ));
}

#[tokio::test]
async fn an_answer_for_other_owners_than_asked_is_not_understood() {
    let asked = pointer_of(1, 1).owner;
    let node = start_node_answering(BatchPointerResponse {
        pointers: vec![None, None],
    })
    .await;
    let client = NodeClient::new().unwrap();

    let result = client.get_pointers(&node, &[asked]).await;

    assert!(matches!(
        result,
        Err(NodeRequestError::UnexpectedAnswer { .. })
    ));
}

#[tokio::test]
async fn a_pointer_survives_most_of_its_nodes_going_down() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    write_pointer(&client, &list, &pointer(1), LEASE)
        .await
        .unwrap();
    let holders: Vec<String> = pointer_nodes(&pointer(1).owner, &list)
        .iter()
        .map(|node| node.url.clone())
        .collect();
    for node in nodes.iter().filter(|node| holders[1..].contains(&node.url)) {
        node.stop();
    }

    let read = read_pointer(&client, &list, &pointer(1).owner, None)
        .await
        .unwrap();

    assert_eq!(read.pointer, pointer(1));
}
