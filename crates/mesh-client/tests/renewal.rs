//! Renewing everything an account keeps through its index, one request per
//! node.

mod test_nodes;

use std::time::{Duration, Instant};

use mesh_client::account::Account;
use mesh_client::index::{Index, IndexRenewal, Session, unix_now};
use mesh_client::{NodeClient, NodeList, upload};
use mesh_node::NodeSettings;
use test_nodes::{TestNode, download_bytes, node_list, random_file, start_nodes};

async fn start(count: usize) -> Vec<TestNode> {
    let mut nodes = Vec::new();
    for _ in 0..count {
        nodes.push(TestNode::start(NodeSettings::default()).await);
    }
    nodes
}

fn session<'a>(
    client: &'a NodeClient,
    list: &'a NodeList,
    account: &'a Account,
    lease: Duration,
) -> Session<'a> {
    Session {
        client,
        list,
        account,
        device: "laptop".to_string(),
        lease,
        coordinators: None,
    }
}

async fn store(index: &mut Index, session: &Session<'_>, name: &str, file: &[u8]) {
    let manifest = upload(
        session.client,
        session.list,
        &session.account.dedup_key(),
        file,
        session.lease,
        &[],
    )
    .await
    .unwrap();
    let renew_by = unix_now() + session.lease.as_secs();
    index
        .add_file(session, name, &manifest, renew_by)
        .await
        .unwrap();
}

/// How long the first lease of the renewal test lasts on its first attempt,
/// which is about three times what storing and renewing took in a debug
/// build on a machine under heavy load.
const FIRST_LEASE: Duration = Duration::from_secs(10);

/// Lease ends are whole seconds, so a lease lasts up to a second less than
/// it was given for.
const LEASE_ROUNDING: Duration = Duration::from_secs(1);

/// How many times the renewal test tries to store and renew within the first
/// lease before it gives up on the machine being too slow. Each attempt
/// doubles the lease of the one before.
const ATTEMPTS: u32 = 4;

/// What one attempt of the renewal test leaves to check.
struct Attempt {
    account: Account,
    photo: Vec<u8>,
    renewal: IndexRenewal,
    first_lease: Duration,
}

/// Stores two files and the index of `account` for `first_lease`, then
/// renews them for a day. Returns `None` when that took so long that a
/// piece's first lease may have ended before the renewal reached it: such an
/// attempt says nothing about renewing, so it is not counted as a failure.
async fn store_and_renew(
    client: &NodeClient,
    list: &NodeList,
    first_lease: Duration,
) -> Option<Attempt> {
    let account = Account::generate();
    let started = Instant::now();
    let short = session(client, list, &account, first_lease);
    let mut index = Index::default();
    let photo = random_file(50_000, 4);
    store(&mut index, &short, "photo.jpg", &photo).await;
    store(&mut index, &short, "notes.txt", b"milk").await;

    let long = session(client, list, &account, Duration::from_secs(24 * 60 * 60));
    let renewal = index.renew(&long).await.unwrap();

    // Every piece was stored after `started`, so its lease lasts at least
    // until `started` plus the lease less the rounding. Renewing before then
    // reached every piece while it was still held.
    if started.elapsed() + LEASE_ROUNDING >= first_lease {
        return None;
    }
    Some(Attempt {
        account,
        photo,
        renewal,
        first_lease,
    })
}

#[tokio::test]
async fn renewed_files_and_the_index_outlive_their_first_lease() {
    let nodes = start(12).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    // Storing and renewing takes seconds in a debug build, and much more
    // while other builds run, so a first lease of a fixed length is
    // sometimes over before the renewal. Such an attempt is run again with
    // twice the lease.
    let mut attempt = None;
    let mut first_lease = FIRST_LEASE;
    for _ in 0..ATTEMPTS {
        attempt = store_and_renew(&client, &list, first_lease).await;
        if attempt.is_some() {
            break;
        }
        first_lease *= 2;
    }
    let Some(Attempt {
        account,
        photo,
        renewal,
        first_lease,
    }) = attempt
    else {
        panic!("storing and renewing never fit in the first lease in {ATTEMPTS} attempts");
    };
    let long = session(&client, &list, &account, Duration::from_secs(24 * 60 * 60));
    // Past the first lease: without the renewal every piece would be gone.
    tokio::time::sleep(first_lease + Duration::from_secs(1)).await;

    assert_eq!(renewal.pieces_not_renewed, 0);
    assert!(renewal.at_risk.is_empty());
    let mut other_device = Index::default();
    other_device.pull(&long).await.unwrap();
    let found = other_device.file("photo.jpg").unwrap().unwrap();
    assert!(found.renew_by > unix_now() + 60 * 60);
    assert_eq!(
        download_bytes(&client, &list, &found.manifest)
            .await
            .unwrap(),
        photo
    );
}

#[tokio::test]
async fn files_that_lost_too_many_pieces_are_reported_at_risk() {
    // With six nodes, every chunk has one piece on each.
    let nodes = start_nodes(NodeSettings::default()).await;
    let list = node_list(&nodes);
    let client = NodeClient::new().unwrap();
    let account = Account::generate();
    let lease = Duration::from_secs(24 * 60 * 60);
    let session = session(&client, &list, &account, lease);
    let mut index = Index::default();
    store(&mut index, &session, "photo.jpg", &random_file(20_000, 5)).await;

    for node in &nodes[..3] {
        node.lose_all_pieces();
    }
    let renewal = index.renew(&session).await.unwrap();

    let at_risk: Vec<&str> = renewal
        .at_risk
        .iter()
        .map(|file| file.name.as_str())
        .collect();
    assert_eq!(at_risk, ["photo.jpg"]);
    assert!(renewal.pieces_not_renewed > 0);
}
