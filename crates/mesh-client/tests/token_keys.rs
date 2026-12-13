//! A coordinator's token keys, read from the mesh while its server is down.

mod test_nodes;

use std::time::Duration;

use mesh_client::collection::unix_now;
use mesh_client::token_keys::{TokenKeysError, read_token_keys};
use mesh_client::tokens::token_key;
use mesh_client::{NodeClient, NodeList};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::tokens::{TokenKey, TokenKind, month_of};
use mesh_node::{NodeSettings, Registration, register};
use tempfile::TempDir;
use test_nodes::{TestNode, start_nodes};
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

/// A coordinator with registered nodes.
struct Mesh {
    _data: TempDir,
    url: String,
    coordinators: CoordinatorList,
    server: JoinHandle<std::io::Result<()>>,
    nodes: Vec<TestNode>,
}

impl Mesh {
    fn issuer(&self) -> CoordinatorKey {
        self.coordinators.coordinators[0].key
    }

    /// The node list once the coordinator lists every node, within five
    /// seconds.
    async fn full_node_list(&self, client: &NodeClient) -> NodeList {
        for _ in 0..50 {
            if let Ok((list, _)) = NodeList::fetch(client, &self.url, &self.coordinators).await {
                if list.nodes.len() == self.nodes.len() {
                    return list;
                }
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        panic!("the coordinator never listed all nodes");
    }
}

/// A coordinator that publishes every 100 ms, with the nodes registered.
async fn start_mesh() -> Mesh {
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
        ..CoordinatorSettings::default()
    };
    let server = tokio::spawn(mesh_coordinator::serve(listener, data, settings));
    let nodes = start_nodes(NodeSettings::default()).await;
    let http = reqwest::Client::new();
    for (index, node) in nodes.iter().enumerate() {
        let registration = Registration {
            coordinator: url.clone(),
            url: node.url.clone(),
            operator: format!("operator-{index}"),
            network: format!("network-{index}"),
            region: "de".into(),
            capacity_bytes: 1 << 40,
            operator_email: None,
        };
        register(&http, &node.key, &registration).await.unwrap();
    }
    Mesh {
        _data: directory,
        url,
        coordinators,
        server,
        nodes,
    }
}

/// The first read of `issuer`'s keys that succeeds, within five seconds.
async fn keys_when_filed(
    client: &NodeClient,
    list: &NodeList,
    issuer: &CoordinatorKey,
) -> Vec<TokenKey> {
    for _ in 0..50 {
        if let Ok(keys) = read_token_keys(client, list, issuer).await {
            return keys;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("the coordinator filed no token keys");
}

#[tokio::test]
async fn token_keys_are_read_from_the_mesh_while_the_coordinator_is_down() {
    let mesh = start_mesh().await;
    let client = NodeClient::new().unwrap();
    let list = mesh.full_node_list(&client).await;
    let paid_key = token_key(&client, &mesh.url, &mesh.coordinators, TokenKind::Paid)
        .await
        .unwrap();

    keys_when_filed(&client, &list, &mesh.issuer()).await;

    // From here on the coordinator's server is not asked for anything: it is
    // stopped, and the reader has only its key and the node list.
    mesh.server.abort();
    let keys = read_token_keys(&client, &list, &mesh.issuer())
        .await
        .unwrap();

    assert!(keys.contains(&paid_key));
    let this_month = month_of(unix_now());
    assert!(
        keys.iter()
            .any(|key| key.month == this_month && key.kind == TokenKind::Allowance)
    );
    let fetched = NodeList::fetch(&client, &mesh.url, &mesh.coordinators).await;
    assert!(fetched.is_err());
}

#[tokio::test]
async fn another_coordinators_key_finds_none_of_them() {
    let mesh = start_mesh().await;
    let client = NodeClient::new().unwrap();
    let list = mesh.full_node_list(&client).await;
    keys_when_filed(&client, &list, &mesh.issuer()).await;

    let result = read_token_keys(&client, &list, &CoordinatorKey([9; 32])).await;

    assert!(matches!(result, Err(TokenKeysError::Pointer(_))));
}
