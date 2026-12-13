//! Mailbox key records kept in the mesh: a key published at one coordinator
//! is found through another while the first is stopped, a record signed by a
//! key that is not on the list or past its end is refused, the device keeps a
//! record alive by storing it again, and has a coordinator on the list sign
//! it anew once its own coordinator has left.

mod test_nodes;

use std::time::Duration;

use mesh_client::account::Account;
use mesh_client::email_records::{
    Kept, RecordToKeep, find_record, keep_record, listed_keys, open_record,
};
use mesh_client::index::{Index, Session};
use mesh_client::mailboxes::{MailboxKeyError, look_up_key, mailbox_public_key, publish_key};
use mesh_client::pointers::write_pointer;
use mesh_client::sign_in::{auth_key, sign_up};
use mesh_client::{NodeClient, NodeList};
use mesh_coordinator::{CoordinatorData, CoordinatorSettings};
use mesh_core::email_record::{RECORD_LIFETIME_SECONDS, RecordError};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::pointer::Pointer;
use mesh_core::sign_in::KdfParams;
use mesh_node::{NodeSettings, Registration};
use tempfile::TempDir;
use test_nodes::TestNode;
use tokio::net::TcpListener;
use tokio::task::JoinHandle;

const EMAIL: &str = "ana@example.org";
const PASSWORD: &str = "correct horse";
const LEASE: Duration = Duration::from_secs(24 * 60 * 60);
const CHEAP: KdfParams = KdfParams {
    memory_kib: 8,
    iterations: 1,
};

fn now() -> u64 {
    mesh_client::index::unix_now()
}

/// A coordinator that is running, and what stops it.
struct Running {
    _directory: TempDir,
    key: CoordinatorKey,
    url: String,
    task: JoinHandle<()>,
}

impl Running {
    /// Stops the coordinator: its port refuses new connections.
    async fn stop(&mut self) {
        self.task.abort();
        // Awaiting an aborted task returns once it has been dropped, with
        // the listener in it.
        let _ = (&mut self.task).await;
    }

    fn listed(&self) -> ListedCoordinator {
        ListedCoordinator {
            key: self.key,
            url: self.url.clone(),
        }
    }
}

/// Coordinators that publish their node list every 100 ms. The first
/// `former` of them are not on the list the others share, and the others
/// know them as having left it.
async fn start_coordinators(count: usize, former: usize) -> (Vec<Running>, CoordinatorList) {
    let mut started = Vec::new();
    for _ in 0..count {
        let directory = tempfile::tempdir().unwrap();
        let data = CoordinatorData::open(directory.path()).unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        started.push((directory, data, listener, url));
    }
    let listed: Vec<ListedCoordinator> = started
        .iter()
        .skip(former)
        .map(|(_, data, _, url)| ListedCoordinator {
            key: data.public_key(),
            url: url.clone(),
        })
        .collect();
    let list = CoordinatorList {
        version: 1,
        coordinators: listed,
    };
    let former_keys: Vec<CoordinatorKey> = started
        .iter()
        .take(former)
        .map(|(_, data, _, _)| data.public_key())
        .collect();
    let mut running = Vec::new();
    for (index, (directory, data, listener, url)) in started.into_iter().enumerate() {
        let key = data.public_key();
        let settings = CoordinatorSettings {
            publish_interval: Duration::from_millis(100),
            probe_interval: Duration::from_millis(100),
            speed_test_interval: Duration::from_millis(100),
            // A coordinator that already left is on its own, as one that was
            // taken off the list is.
            coordinators: (index >= former).then(|| list.clone()),
            former_coordinators: if index >= former {
                former_keys.clone()
            } else {
                Vec::new()
            },
            ..CoordinatorSettings::default()
        };
        let task = tokio::spawn(async move {
            let _ = mesh_coordinator::serve(listener, data, settings).await;
        });
        running.push(Running {
            _directory: directory,
            key,
            url,
            task,
        });
    }
    (running, list)
}

/// Ten nodes, as many as hold a pointer, registered at every one of
/// `coordinators`, once each coordinator publishes them all, and the node
/// list the first publishes.
async fn start_nodes_at_all(coordinators: &[Running]) -> (Vec<TestNode>, NodeList) {
    let mut nodes = Vec::new();
    for _ in 0..10 {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    let mut lists = Vec::new();
    for coordinator in coordinators {
        register_nodes(&nodes, &coordinator.url).await;
        lists.push(published_nodes(coordinator, nodes.len()).await);
    }
    (nodes, lists.swap_remove(0))
}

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

/// The node list `coordinator` publishes once it holds `count` nodes, within
/// ten seconds.
async fn published_nodes(coordinator: &Running, count: usize) -> NodeList {
    let client = NodeClient::new().unwrap();
    let only = CoordinatorList {
        version: 1,
        coordinators: vec![coordinator.listed()],
    };
    for _ in 0..100 {
        if let Ok((list, _)) = NodeList::fetch(&client, &coordinator.url, &only).await {
            if list.nodes.len() == count {
                return list;
            }
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    panic!("no node list with {count} nodes was published");
}

/// Signs `EMAIL` up at `coordinator` and has it sign a record of `key`.
async fn publish(client: &NodeClient, coordinator: &Running, key: [u8; 32]) -> Pointer {
    sign_up(
        client,
        &coordinator.url,
        EMAIL,
        PASSWORD,
        &Account::generate(),
        CHEAP,
    )
    .await
    .unwrap();
    let auth = auth_key(client, &coordinator.url, EMAIL, PASSWORD)
        .await
        .unwrap();
    publish_key(client, &coordinator.url, EMAIL, auth, key)
        .await
        .unwrap()
}

fn mailbox_key() -> [u8; 32] {
    mailbox_public_key(&Account::generate().mailbox_secret())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_key_published_at_one_coordinator_is_found_through_another_while_it_is_stopped() {
    let (mut coordinators, list) = start_coordinators(3, 0).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    let key = mailbox_key();
    let pointer = publish(&client, &coordinators[0], key).await;
    write_pointer(&client, &nodes, &pointer, LEASE)
        .await
        .unwrap();

    coordinators[0].stop().await;

    let trusted = listed_keys(&list);
    let at_first = look_up_key(&client, &coordinators[0].url, &trusted, EMAIL, now()).await;
    assert!(matches!(at_first, Err(MailboxKeyError::Unreachable(_))));
    for other in &coordinators[1..] {
        let found = look_up_key(&client, &other.url, &trusted, "Ana@Example.org ", now()).await;
        assert_eq!(found.unwrap(), key);
    }
    // And with no coordinator at all, from the nodes alone.
    let from_nodes = find_record(&client, &nodes, &trusted, EMAIL, now()).await;
    assert_eq!(from_nodes.unwrap().record.public_key, key);
    // An email nobody filed still gets an answer that opens, with another key.
    let made_up = look_up_key(
        &client,
        &coordinators[1].url,
        &trusted,
        "bob@example.org",
        now(),
    )
    .await
    .unwrap();
    assert_ne!(made_up, key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_signed_by_a_key_not_on_the_list_is_refused() {
    let (coordinators, _) = start_coordinators(3, 0).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    // The third coordinator is not on the list this device trusts.
    let trusted = [coordinators[0].key, coordinators[1].key];
    let stranger = &coordinators[2];
    let key = mailbox_key();
    let pointer = publish(&client, stranger, key).await;
    write_pointer(&client, &nodes, &pointer, LEASE)
        .await
        .unwrap();

    let opened = open_record(&pointer, &trusted, EMAIL, now());
    let looked_up = look_up_key(&client, &stranger.url, &trusted, EMAIL, now()).await;
    let in_mesh = find_record(&client, &nodes, &trusted, EMAIL, now()).await;

    assert_eq!(opened.unwrap_err(), RecordError::UnknownSigner);
    assert!(matches!(
        looked_up,
        Err(MailboxKeyError::Untrusted(RecordError::UnknownSigner))
    ));
    assert!(in_mesh.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_expired_record_is_refused() {
    let (coordinators, list) = start_coordinators(2, 0).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    let trusted = listed_keys(&list);
    let key = mailbox_key();
    let pointer = publish(&client, &coordinators[0], key).await;
    write_pointer(&client, &nodes, &pointer, LEASE)
        .await
        .unwrap();
    let after_the_end = now() + RECORD_LIFETIME_SECONDS + 1;

    let before = find_record(&client, &nodes, &trusted, EMAIL, now()).await;
    let after = find_record(&client, &nodes, &trusted, EMAIL, after_the_end).await;
    // A coordinator hands on a record without making it last longer.
    let looked_up = look_up_key(
        &client,
        &coordinators[1].url,
        &trusted,
        EMAIL,
        after_the_end,
    )
    .await;

    assert_eq!(before.unwrap().record.public_key, key);
    assert!(after.is_none());
    assert!(matches!(
        looked_up,
        Err(MailboxKeyError::Untrusted(RecordError::Expired { .. }))
    ));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_device_keeps_a_record_alive_by_storing_it_again() {
    let (coordinators, list) = start_coordinators(2, 0).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    let trusted = listed_keys(&list);
    let key = mailbox_key();
    let first_lease = Duration::from_secs(4);
    // Two records with the same short lease; only the first is kept.
    let kept = publish(&client, &coordinators[0], key).await;
    write_pointer(&client, &nodes, &kept, first_lease)
        .await
        .unwrap();
    let other_email = "bob@example.org";
    sign_up(
        &client,
        &coordinators[0].url,
        other_email,
        PASSWORD,
        &Account::generate(),
        CHEAP,
    )
    .await
    .unwrap();
    let auth = auth_key(&client, &coordinators[0].url, other_email, PASSWORD)
        .await
        .unwrap();
    let forgotten = publish_key(
        &client,
        &coordinators[0].url,
        other_email,
        auth,
        mailbox_key(),
    )
    .await
    .unwrap();
    write_pointer(&client, &nodes, &forgotten, first_lease)
        .await
        .unwrap();

    let wanted = RecordToKeep {
        email: EMAIL,
        mailbox_key: key,
        password: None,
    };
    let done = keep_record(&client, &nodes, &list, &wanted, LEASE, now()).await;
    tokio::time::sleep(first_lease + Duration::from_secs(1)).await;

    assert_eq!(done.unwrap(), Kept::LeaseExtended);
    let alive = find_record(&client, &nodes, &trusted, EMAIL, now()).await;
    let gone = find_record(&client, &nodes, &trusted, other_email, now()).await;
    assert_eq!(alive.unwrap().record.public_key, key);
    assert!(gone.is_none());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_of_a_coordinator_that_left_is_signed_anew_by_another() {
    // The first coordinator has left the list the other two share.
    let (mut coordinators, list) = start_coordinators(3, 1).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    let key = mailbox_key();
    let departed = coordinators[0].key;
    let pointer = publish(&client, &coordinators[0], key).await;
    write_pointer(&client, &nodes, &pointer, LEASE)
        .await
        .unwrap();
    coordinators[0].stop().await;
    let mut believing_departed = listed_keys(&list);
    believing_departed.push(departed);

    // It stays valid until it expires: to a device that still counts the
    // coordinator that signed it, and through the coordinators that read it.
    let kept_by_device = find_record(&client, &nodes, &believing_departed, EMAIL, now()).await;
    let through_listed = look_up_key(
        &client,
        &coordinators[1].url,
        &listed_keys(&list),
        EMAIL,
        now(),
    )
    .await;
    assert_eq!(kept_by_device.unwrap().record.public_key, key);
    assert_eq!(through_listed.unwrap(), key);

    // A device whose list is without it sees no valid record, and has one of
    // the listed coordinators sign it again, once it has an account there.
    sign_up(
        &client,
        &coordinators[1].url,
        EMAIL,
        PASSWORD,
        &Account::generate(),
        CHEAP,
    )
    .await
    .unwrap();
    let wanted = RecordToKeep {
        email: EMAIL,
        mailbox_key: key,
        password: Some(PASSWORD),
    };
    let done = keep_record(&client, &nodes, &list, &wanted, LEASE, now()).await;
    assert_eq!(
        done.unwrap(),
        Kept::SignedAnew {
            by: coordinators[1].key
        }
    );
    let anew = find_record(&client, &nodes, &listed_keys(&list), EMAIL, now()).await;
    let anew = anew.unwrap();
    assert_eq!(anew.signer, coordinators[1].key);
    assert_eq!(anew.record.public_key, key);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn renewing_the_index_from_another_device_stores_the_record_again() {
    let (coordinators, list) = start_coordinators(1, 0).await;
    let (_nodes, nodes) = start_nodes_at_all(&coordinators).await;
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let session = Session {
        client: &client,
        list: &nodes,
        account: &account,
        device: "laptop".to_string(),
        lease: LEASE,
        coordinators: None,
    };
    let key = mailbox_key();
    let pointer = publish(&client, &coordinators[0], key).await;
    // The record would end in four seconds, if no device stored it again.
    let short_lease = Duration::from_secs(4);
    write_pointer(&client, &nodes, &pointer, short_lease)
        .await
        .unwrap();
    let mut index = Index::default();
    index
        .keep_email_record(&session, "Ana@Example.org ", &pointer)
        .await
        .unwrap();

    // Another device knows only the account's secret.
    let mut other = Index::default();
    let renewal = other.renew(&session).await.unwrap();
    tokio::time::sleep(short_lease + Duration::from_secs(1)).await;

    assert_eq!(renewal.email_records_renewed, 1);
    let found = find_record(&client, &nodes, &listed_keys(&list), EMAIL, now()).await;
    assert_eq!(found.unwrap().record.public_key, key);
}
