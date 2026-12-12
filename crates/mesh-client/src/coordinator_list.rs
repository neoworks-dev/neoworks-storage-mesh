//! Keeping the list of coordinators up to date.
//!
//! A client starts with a [`CoordinatorList`] and checks every snapshot, token
//! key and mailbox key against it. Coordinators come and go, so a client asks
//! for the changes after the version it holds ([`update`]), checks each one
//! against the list before it ([`CoordinatorList::follow`]) and keeps the
//! changes it took in a file next to its other state. The kept changes are
//! replayed over the list the client started with each time
//! ([`read_newest`]), so a file that was edited or came from another network
//! gets the client nowhere: only changes that the starting list's
//! coordinators signed, one after another, count.

use std::path::Path;

use mesh_core::node_list::{
    COORDINATOR_LIST_ROUTE, CoordinatorList, CoordinatorListChanges, TrustError,
};
use mesh_core::signed::MultiSigned;

use crate::node_client::NodeClient;

/// A coordinator list that could not be brought up to date.
#[derive(Debug, thiserror::Error)]
pub enum CoordinatorListError {
    #[error("reading the kept coordinator list changes: {0}")]
    Read(std::io::Error),
    #[error("parsing the kept coordinator list changes: {0}")]
    Parse(#[from] serde_json::Error),
    #[error("keeping the coordinator list changes: {0}")]
    Keep(std::io::Error),
    #[error("asking for coordinator list changes: {0}")]
    Fetch(#[from] reqwest::Error),
    #[error("the coordinator answered {0}")]
    Refused(reqwest::StatusCode),
    #[error("a coordinator list change is not to be trusted: {0}")]
    Untrusted(#[from] TrustError),
}

/// The newest coordinator list this client knows, and why asking for newer
/// ones failed, if it did.
#[derive(Debug)]
pub struct UpdatedCoordinatorList {
    pub list: CoordinatorList,
    /// Why no coordinator could be asked, or why the changes one served were
    /// not all taken. The list is still the newest one that checked out, and
    /// the next run asks again.
    pub problem: Option<CoordinatorListError>,
}

/// The newest list `starting` leads to through the changes kept in
/// `kept_path`, with no request made.
pub fn read_newest(
    starting: &CoordinatorList,
    kept_path: &Path,
) -> Result<CoordinatorList, CoordinatorListError> {
    let kept = read_kept(kept_path)?;
    Ok(starting.follow(&kept).list)
}

/// Asks the coordinator at `coordinator` for the changes after the newest
/// list known, which is `starting` with the changes kept in `kept_path`, takes
/// those that check out and keeps them. When that coordinator does not
/// answer, the others on the list are asked in turn, so that no one of them
/// is needed.
pub async fn update(
    client: &NodeClient,
    coordinator: &str,
    starting: &CoordinatorList,
    kept_path: &Path,
) -> Result<UpdatedCoordinatorList, CoordinatorListError> {
    let replayed = starting.follow(&read_kept(kept_path)?);
    let mut kept = replayed.taken;
    let known = replayed.list;
    let changes = match fetch_from_any(client, coordinator, &known).await {
        Ok(changes) => changes,
        Err(error) => {
            return Ok(UpdatedCoordinatorList {
                list: known,
                problem: Some(error),
            });
        }
    };
    let followed = known.follow(&changes.changes);
    if !followed.taken.is_empty() {
        kept.extend(followed.taken);
        write_kept(kept_path, &kept)?;
    }
    Ok(UpdatedCoordinatorList {
        list: followed.list,
        problem: followed.refused.map(CoordinatorListError::Untrusted),
    })
}

/// The changes after `known` from `coordinator`, or else from the first other
/// coordinator on `known` that answers; the first error when none does.
async fn fetch_from_any(
    client: &NodeClient,
    coordinator: &str,
    known: &CoordinatorList,
) -> Result<CoordinatorListChanges, CoordinatorListError> {
    let first_error = match fetch_changes(client, coordinator, known.version).await {
        Ok(changes) => return Ok(changes),
        Err(error) => error,
    };
    let own_url = coordinator.trim_end_matches('/');
    for listed in &known.coordinators {
        if listed.url.trim_end_matches('/') == own_url {
            continue;
        }
        if let Ok(changes) = fetch_changes(client, &listed.url, known.version).await {
            return Ok(changes);
        }
    }
    Err(first_error)
}

/// The changes the coordinator at `coordinator` holds after version `since`,
/// not yet checked.
async fn fetch_changes(
    client: &NodeClient,
    coordinator: &str,
    since: u64,
) -> Result<CoordinatorListChanges, CoordinatorListError> {
    let url = format!(
        "{}{COORDINATOR_LIST_ROUTE}?since={since}",
        coordinator.trim_end_matches('/')
    );
    let response = client.http().get(url).send().await?;
    if !response.status().is_success() {
        return Err(CoordinatorListError::Refused(response.status()));
    }
    Ok(serde_json::from_slice(&response.bytes().await?)?)
}

/// The changes kept in `path`, none when nothing is kept yet.
fn read_kept(path: &Path) -> Result<Vec<MultiSigned<CoordinatorList>>, CoordinatorListError> {
    let json = match std::fs::read(path) {
        Ok(json) => json,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(CoordinatorListError::Read(error)),
    };
    Ok(serde_json::from_slice(&json)?)
}

/// Keeps `changes` in `path`, through a temporary file so that a client
/// stopped mid-write still has the changes it kept before.
fn write_kept(
    path: &Path,
    changes: &[MultiSigned<CoordinatorList>],
) -> Result<(), CoordinatorListError> {
    let json = serde_json::to_vec(changes)?;
    let temporary_path = path.with_extension("partial");
    std::fs::write(&temporary_path, json).map_err(CoordinatorListError::Keep)?;
    std::fs::rename(&temporary_path, path).map_err(CoordinatorListError::Keep)
}
