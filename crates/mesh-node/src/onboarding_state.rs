//! Which onboarding steps the operator has done, kept in the data
//! directory so a restart resumes where it left off.
//!
//! `<data>/onboarding.json` holds what the dashboard cannot work out again:
//! the newest speed test and whether the operator chose the space to offer.
//! That the account is linked is not kept here but read from the account key
//! ([`operator_account_key`](crate::operator_account_key)), which is the
//! thing that has to exist for it to be true.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

/// The file the state is kept in.
const STATE_FILE: &str = "onboarding.json";

/// Why the state could not be read or kept.
#[derive(Debug, thiserror::Error)]
pub enum OnboardingStateError {
    #[error("onboarding state file: {0}")]
    Io(#[from] io::Error),
    #[error("the onboarding state file is not what the node wrote")]
    Malformed,
}

/// What the newest speed test measured. Whether it is enough is worked out
/// from the minimum when asked, not kept: a node started with another
/// minimum judges the same measurement again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct MeasuredSpeed {
    /// How fast the coordinator timed the node's upload, in bits per second,
    /// or `None` when it could not time one.
    pub upload_bits_per_second: Option<u64>,
    /// How fast the node's download from the coordinator was, if it was
    /// timed.
    pub download_bits_per_second: Option<u64>,
    /// When the test ran, in Unix seconds.
    pub measured_at: u64,
}

/// What the file holds.
#[derive(Clone, Default, Serialize, Deserialize)]
struct StoredState {
    speed_test: Option<MeasuredSpeed>,
    space_chosen: bool,
}

/// The onboarding steps done so far.
pub(crate) struct OnboardingState {
    path: PathBuf,
    /// Held while writing the file too, so two changes at once cannot leave
    /// the file with one and the node with the other.
    stored: Mutex<StoredState>,
}

impl OnboardingState {
    /// Opens the state kept in `data_directory`; a node that has none starts
    /// with no step done.
    pub(crate) fn open(data_directory: &Path) -> Result<Self, OnboardingStateError> {
        let path = data_directory.join(STATE_FILE);
        let stored = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).map_err(|_| OnboardingStateError::Malformed)?,
            Err(error) if error.kind() == io::ErrorKind::NotFound => StoredState::default(),
            Err(error) => return Err(error.into()),
        };
        Ok(OnboardingState {
            path,
            stored: Mutex::new(stored),
        })
    }

    /// The newest speed test, if there was one.
    pub(crate) fn speed_test(&self) -> Option<MeasuredSpeed> {
        self.lock().speed_test
    }

    /// Whether the operator chose the space to offer.
    pub(crate) fn space_chosen(&self) -> bool {
        self.lock().space_chosen
    }

    /// Keeps `speed` as the newest speed test.
    pub(crate) fn record_speed_test(
        &self,
        speed: MeasuredSpeed,
    ) -> Result<(), OnboardingStateError> {
        let mut stored = self.lock();
        let mut changed = stored.clone();
        changed.speed_test = Some(speed);
        self.write(&changed)?;
        *stored = changed;
        Ok(())
    }

    /// Keeps that the operator chose the space to offer.
    pub(crate) fn record_space_chosen(&self) -> Result<(), OnboardingStateError> {
        let mut stored = self.lock();
        let mut changed = stored.clone();
        changed.space_chosen = true;
        self.write(&changed)?;
        *stored = changed;
        Ok(())
    }

    fn write(&self, stored: &StoredState) -> Result<(), OnboardingStateError> {
        // A struct of options and numbers always serializes.
        let json = serde_json::to_vec(stored).expect("the onboarding state serializes");
        // Written whole under another name and renamed, so a stop halfway
        // leaves the old state rather than a damaged file.
        let partial_path = self.path.with_extension("json.partial");
        std::fs::write(&partial_path, json)?;
        std::fs::rename(&partial_path, &self.path)?;
        Ok(())
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, StoredState> {
        // The lock guards a value that is replaced whole, so a lock poisoned
        // by a panic elsewhere holds a whole value anyway.
        self.stored
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SPEED: MeasuredSpeed = MeasuredSpeed {
        upload_bits_per_second: Some(40_000_000),
        download_bits_per_second: Some(90_000_000),
        measured_at: 1_000,
    };

    #[test]
    fn a_new_node_has_done_nothing() {
        let directory = tempfile::tempdir().unwrap();

        let state = OnboardingState::open(directory.path()).unwrap();

        assert_eq!(state.speed_test(), None);
        assert!(!state.space_chosen());
    }

    #[test]
    fn what_was_done_survives_a_restart() {
        let directory = tempfile::tempdir().unwrap();
        let state = OnboardingState::open(directory.path()).unwrap();
        state.record_speed_test(SPEED).unwrap();
        state.record_space_chosen().unwrap();

        let after_restart = OnboardingState::open(directory.path()).unwrap();

        assert_eq!(after_restart.speed_test(), Some(SPEED));
        assert!(after_restart.space_chosen());
    }

    #[test]
    fn a_damaged_file_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(STATE_FILE), "not json").unwrap();

        let result = OnboardingState::open(directory.path());

        assert!(matches!(result, Err(OnboardingStateError::Malformed)));
    }
}
