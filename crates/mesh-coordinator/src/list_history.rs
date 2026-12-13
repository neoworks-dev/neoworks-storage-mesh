//! The changes to the coordinator list this coordinator hands to clients, in
//! SQLite.
//!
//! `<data>/list_changes.sqlite3` keeps every change by the version it
//! makes the list, each signed by most of the coordinators on the list before
//! it ([`mesh_core::node_list::CoordinatorList::successor`]). Clients ask for
//! the changes after the version they hold and check each one themselves, so
//! this book is only a place to find them: a coordinator that holds none, or
//! is behind, leaves clients on the list they have until they ask another.
//! Operators put changes in with [`ListHistory::add`], once the
//! coordinators have signed them with [`add_signature`].

use std::path::Path;

use mesh_core::node_list::{CoordinatorList, TrustError};
use mesh_core::signed::{Cosignature, MultiSigned, SigningKey};
use rusqlite::{Connection, params};
use tokio::sync::Mutex;

/// Changes to the coordinator list, by version.
pub struct ListHistory {
    /// SQLite connections are not shared between threads.
    connection: Mutex<Connection>,
}

/// A change that could not be kept.
#[derive(Debug, thiserror::Error)]
pub enum AddChangeError {
    #[error("database: {0}")]
    Database(#[from] rusqlite::Error),
    #[error("no change is kept yet, so the list clients start with is needed to check this one")]
    NoStartingList,
    #[error("the change does not follow the newest list: {0}")]
    Refused(#[from] TrustError),
}

impl ListHistory {
    /// Opens the history in `directory`, creating its table if needed.
    pub fn open(directory: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(directory.join("list_changes.sqlite3"))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS list_change (
                 version INTEGER PRIMARY KEY,
                 change  TEXT NOT NULL
             );",
        )?;
        Ok(ListHistory {
            connection: Mutex::new(connection),
        })
    }

    /// Every change to a version above `since`, oldest first.
    pub async fn changes_since(
        &self,
        since: u64,
    ) -> rusqlite::Result<Vec<MultiSigned<CoordinatorList>>> {
        let connection = self.connection.lock().await;
        let mut statement = connection
            .prepare("SELECT change FROM list_change WHERE version > ?1 ORDER BY version")?;
        let rows = statement.query_map(params![since], |row| row.get::<_, String>(0))?;
        let mut changes = Vec::new();
        for json in rows {
            // Only `add` writes this table, with changes it serialized
            // itself; one that does not parse is skipped, and clients stop
            // at the gap and ask another coordinator.
            if let Ok(change) = serde_json::from_str(&json?) {
                changes.push(change);
            }
        }
        Ok(changes)
    }

    /// Keeps `change`, once it follows the newest list held: the body of the
    /// newest change kept, or `starting`, the list clients start with, while
    /// none is kept.
    ///
    /// A coordinator that served a change the clients then refuse would only
    /// waste their requests, so the same check clients make is made here.
    pub async fn add(
        &self,
        change: &MultiSigned<CoordinatorList>,
        starting: Option<&CoordinatorList>,
    ) -> Result<(), AddChangeError> {
        let newest = self.changes_since(0).await?.pop();
        let newest_list = match (&newest, starting) {
            (Some(newest), _) => &newest.body,
            (None, Some(starting)) => starting,
            (None, None) => return Err(AddChangeError::NoStartingList),
        };
        newest_list.successor(change)?;
        // A change is lists, keys and signatures, which always serialize.
        let json = serde_json::to_string(change).expect("a coordinator list change serializes");
        let connection = self.connection.lock().await;
        connection.execute(
            "INSERT INTO list_change (version, change) VALUES (?1, ?2)",
            params![change.body.version, json],
        )?;
        Ok(())
    }
}

/// Why a coordinator list could not be signed.
#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum SignListError {
    #[error("the signatures already collected are for another list")]
    DifferentList,
}

/// `list`, signed with `key` as well as by the signatures `earlier` already
/// holds, so that each coordinator's operator adds their signature in turn
/// until most of the old list's coordinators have signed.
pub fn add_signature(
    key: &SigningKey,
    list: CoordinatorList,
    earlier: Option<MultiSigned<CoordinatorList>>,
) -> Result<MultiSigned<CoordinatorList>, SignListError> {
    let mut signatures: Vec<Cosignature> = Vec::new();
    if let Some(earlier) = earlier {
        if earlier.body != list {
            return Err(SignListError::DifferentList);
        }
        signatures = earlier.signatures;
    }
    let own = MultiSigned::sign(&[key], list.clone());
    signatures.extend(own.signatures);
    Ok(MultiSigned {
        body: list,
        signatures,
    })
}

#[cfg(test)]
mod tests {
    use mesh_core::node_list::{CoordinatorKey, ListedCoordinator};

    use super::*;

    fn key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn list_of(version: u64, keys: &[&SigningKey]) -> CoordinatorList {
        CoordinatorList {
            version,
            coordinators: keys
                .iter()
                .map(|key| ListedCoordinator {
                    key: CoordinatorKey(key.verifying_key().to_bytes()),
                    url: "https://coordinator.example.org".into(),
                    leaving_at: None,
                })
                .collect(),
        }
    }

    #[tokio::test]
    async fn changes_are_served_oldest_first_after_the_version_asked_for() {
        let directory = tempfile::tempdir().unwrap();
        let history = ListHistory::open(directory.path()).unwrap();
        let (first, second) = (key(10), key(11));
        let start = list_of(1, &[&first]);
        let to_two = MultiSigned::sign(&[&first], list_of(2, &[&first, &second]));
        let to_three = MultiSigned::sign(&[&first, &second], list_of(3, &[&second]));
        history.add(&to_two, Some(&start)).await.unwrap();
        // The starting list is only needed while nothing is kept.
        history.add(&to_three, None).await.unwrap();

        assert_eq!(
            history.changes_since(0).await.unwrap(),
            [to_two.clone(), to_three.clone()]
        );
        assert_eq!(history.changes_since(2).await.unwrap(), [to_three]);
        assert!(history.changes_since(3).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_change_the_list_before_it_did_not_sign_is_not_kept() {
        let directory = tempfile::tempdir().unwrap();
        let history = ListHistory::open(directory.path()).unwrap();
        let (first, stranger) = (key(10), key(12));
        let start = list_of(1, &[&first]);
        let takeover = MultiSigned::sign(&[&stranger], list_of(2, &[&stranger]));

        let result = history.add(&takeover, Some(&start)).await;

        assert!(matches!(
            result,
            Err(AddChangeError::Refused(TrustError::TooFewSignatures { .. }))
        ));
        assert!(history.changes_since(0).await.unwrap().is_empty());
    }

    #[tokio::test]
    async fn the_first_change_needs_the_starting_list() {
        let directory = tempfile::tempdir().unwrap();
        let history = ListHistory::open(directory.path()).unwrap();
        let first = key(10);
        let change = MultiSigned::sign(&[&first], list_of(2, &[&first]));

        let result = history.add(&change, None).await;

        assert!(matches!(result, Err(AddChangeError::NoStartingList)));
    }

    #[test]
    fn each_coordinator_adds_a_signature_to_the_same_list() {
        let (first, second) = (key(10), key(11));
        let next = list_of(2, &[&first, &second]);

        let by_first = add_signature(&first, next.clone(), None).unwrap();
        let by_both = add_signature(&second, next.clone(), Some(by_first)).unwrap();

        assert_eq!(by_both.body, next);
        assert_eq!(by_both.valid_signers().len(), 2);
    }

    #[test]
    fn signatures_for_another_list_are_not_extended() {
        let first = key(10);
        let by_first = add_signature(&first, list_of(2, &[&first]), None).unwrap();

        let result = add_signature(&first, list_of(3, &[&first]), Some(by_first));

        assert_eq!(result, Err(SignListError::DifferentList));
    }
}
