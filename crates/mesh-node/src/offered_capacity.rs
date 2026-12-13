//! The space the operator offers to store, which the dashboard can change.
//!
//! The node tells its coordinator how much it offers when it registers, and
//! the dashboard shows it next to what pieces use. The first value is the
//! `--capacity-gb` flag; from then on the value is kept in
//! `<data>/offered_capacity.json`, so a change made in the dashboard is still
//! there after a restart, and a flag that stays in the node's command line
//! does not undo it. Whoever wants the flag to win deletes the file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tokio::sync::watch;

/// The file the offered space is kept in.
const CAPACITY_FILE: &str = "offered_capacity.json";

/// Why the offered space could not be read or kept.
#[derive(Debug, thiserror::Error)]
pub enum CapacityError {
    #[error("offered capacity file: {0}")]
    Io(#[from] io::Error),
    #[error("the offered capacity file is not what the node wrote")]
    Malformed,
}

/// What the file holds.
#[derive(Serialize, Deserialize)]
struct StoredCapacity {
    capacity_bytes: u64,
}

/// The bytes the operator offers to store, if the node was told, kept in a
/// data directory and shared between the dashboard and the node's
/// registration.
#[derive(Debug)]
pub struct OfferedCapacity {
    /// Where the value is kept, or `None` for a value kept in memory only.
    path: Option<PathBuf>,
    bytes: watch::Sender<Option<u64>>,
    /// Held while writing the file and announcing the value, so two changes
    /// at once cannot leave the file with one value and the node with the
    /// other.
    writing: Mutex<()>,
}

impl OfferedCapacity {
    /// Opens the offered space kept in `data_directory`. A node that has
    /// none yet starts from `initial_bytes`, which is kept from then on.
    pub fn open(data_directory: &Path, initial_bytes: Option<u64>) -> Result<Self, CapacityError> {
        let path = data_directory.join(CAPACITY_FILE);
        let stored_bytes = read_stored(&path)?;
        let capacity = OfferedCapacity {
            path: Some(path),
            bytes: watch::Sender::new(stored_bytes.or(initial_bytes)),
            writing: Mutex::new(()),
        };
        // The flag is kept as the first value, so it is what a restart finds
        // even if the flag is dropped from the command line.
        if let (None, Some(initial_bytes)) = (stored_bytes, initial_bytes) {
            capacity.write(initial_bytes)?;
        }
        Ok(capacity)
    }

    /// Offered space that is `initial_bytes` and is not kept anywhere, for a
    /// node with no dashboard: only the dashboard changes the space, and a
    /// node without one should follow its flag.
    pub fn in_memory(initial_bytes: Option<u64>) -> Self {
        OfferedCapacity {
            path: None,
            bytes: watch::Sender::new(initial_bytes),
            writing: Mutex::new(()),
        }
    }

    /// The bytes offered, if the node was told.
    pub fn bytes(&self) -> Option<u64> {
        *self.bytes.borrow()
    }

    /// Offers `bytes` from now on, keeps it across restarts and tells
    /// everyone who watches for changes.
    pub fn set(&self, bytes: u64) -> Result<(), CapacityError> {
        // The lock guards no data, only the order of writes, so a lock
        // poisoned by a panic elsewhere is as good as any.
        let _writing = self
            .writing
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        self.write(bytes)?;
        self.bytes.send_replace(Some(bytes));
        Ok(())
    }

    /// A receiver that wakes when the offered space changes.
    pub fn subscribe(&self) -> watch::Receiver<Option<u64>> {
        self.bytes.subscribe()
    }

    fn write(&self, bytes: u64) -> Result<(), CapacityError> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let stored = StoredCapacity {
            capacity_bytes: bytes,
        };
        // A struct of one integer always serializes.
        let json = serde_json::to_vec(&stored).expect("a number serializes");
        // Written whole under another name and renamed, so a stop halfway
        // leaves the old value rather than a damaged file.
        let partial_path = path.with_extension("json.partial");
        std::fs::write(&partial_path, json)?;
        std::fs::rename(&partial_path, path)?;
        Ok(())
    }
}

/// The value in the file at `path`, if there is a file.
fn read_stored(path: &Path) -> Result<Option<u64>, CapacityError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let stored: StoredCapacity =
        serde_json::from_str(&text).map_err(|_| CapacityError::Malformed)?;
    Ok(Some(stored.capacity_bytes))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_the_first_value_and_is_kept() {
        let directory = tempfile::tempdir().unwrap();

        let capacity = OfferedCapacity::open(directory.path(), Some(500)).unwrap();

        assert_eq!(capacity.bytes(), Some(500));
        let again = OfferedCapacity::open(directory.path(), None).unwrap();
        assert_eq!(again.bytes(), Some(500));
    }

    #[test]
    fn a_change_wins_over_the_flag_after_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let capacity = OfferedCapacity::open(directory.path(), Some(500)).unwrap();

        capacity.set(900).unwrap();
        let restarted = OfferedCapacity::open(directory.path(), Some(500)).unwrap();

        assert_eq!(capacity.bytes(), Some(900));
        assert_eq!(restarted.bytes(), Some(900));
    }

    #[test]
    fn a_value_kept_in_memory_changes_but_leaves_no_file() {
        let capacity = OfferedCapacity::in_memory(Some(500));

        capacity.set(900).unwrap();

        assert_eq!(capacity.bytes(), Some(900));
    }

    #[test]
    fn a_node_never_told_offers_nothing_until_set() {
        let directory = tempfile::tempdir().unwrap();

        let capacity = OfferedCapacity::open(directory.path(), None).unwrap();
        assert_eq!(capacity.bytes(), None);
        assert!(!directory.path().join(CAPACITY_FILE).exists());

        capacity.set(7).unwrap();
        let restarted = OfferedCapacity::open(directory.path(), None).unwrap();
        assert_eq!(restarted.bytes(), Some(7));
    }

    #[tokio::test]
    async fn watchers_wake_when_the_value_changes() {
        let directory = tempfile::tempdir().unwrap();
        let capacity = OfferedCapacity::open(directory.path(), Some(500)).unwrap();
        let mut changes = capacity.subscribe();

        capacity.set(900).unwrap();

        changes.changed().await.unwrap();
        assert_eq!(*changes.borrow(), Some(900));
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_new_start() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(CAPACITY_FILE), "not json").unwrap();

        let result = OfferedCapacity::open(directory.path(), Some(500));

        assert!(matches!(result, Err(CapacityError::Malformed)));
    }
}
