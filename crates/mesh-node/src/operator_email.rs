//! The email of the account the node's earnings go to, which signing in on
//! the dashboard sets.
//!
//! The node names this account whenever it registers
//! ([`registration`](crate::registration)). The first value is the
//! `--operator-email` flag; from then on the value is kept in
//! `<data>/operator_email`, so an account the operator signed in with on the
//! dashboard is still the one after a restart, and a flag that stays in the
//! node's command line does not undo it. Whoever wants the flag to win
//! deletes the file.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// The file the email is kept in.
const EMAIL_FILE: &str = "operator_email";

/// The operator's email, if the node has one, shared between the dashboard and
/// the node's registration.
#[derive(Debug)]
pub struct OperatorEmail {
    /// Where the value is kept, or `None` for a value kept in memory only.
    path: Option<PathBuf>,
    /// Held while writing the file and changing the value, so two changes at
    /// once cannot leave the file with one value and the node with the other.
    email: Mutex<Option<String>>,
}

impl OperatorEmail {
    /// Opens the email kept in `data_directory`. A node that has none yet
    /// starts from `initial_email`, which is kept from then on.
    pub fn open(data_directory: &Path, initial_email: Option<String>) -> io::Result<Self> {
        let path = data_directory.join(EMAIL_FILE);
        let stored_email = match std::fs::read_to_string(&path) {
            Ok(text) => Some(text.trim().to_string()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => None,
            Err(error) => return Err(error),
        };
        let operator_email = OperatorEmail {
            path: Some(path),
            email: Mutex::new(stored_email.clone().or(initial_email.clone())),
        };
        // The flag is kept as the first value, so it is what a restart finds
        // even if the flag is dropped from the command line.
        if let (None, Some(initial_email)) = (stored_email, initial_email) {
            operator_email.write(&initial_email)?;
        }
        Ok(operator_email)
    }

    /// An email that is `initial_email` and is not kept anywhere, for a node
    /// with no dashboard: only the dashboard changes the email, and a node
    /// without one should follow its flag.
    pub fn in_memory(initial_email: Option<String>) -> Self {
        OperatorEmail {
            path: None,
            email: Mutex::new(initial_email),
        }
    }

    /// The email of the operator's account, if the node has one.
    pub fn get(&self) -> Option<String> {
        self.lock().clone()
    }

    /// Names `email` as the operator's account from now on and keeps it
    /// across restarts.
    pub fn set(&self, email: &str) -> io::Result<()> {
        let mut held = self.lock();
        self.write(email)?;
        *held = Some(email.to_string());
        Ok(())
    }

    fn write(&self, email: &str) -> io::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        // Written whole under another name and renamed, so a stop halfway
        // leaves the old value rather than a damaged file.
        let partial_path = path.with_extension("partial");
        std::fs::write(&partial_path, email)?;
        std::fs::rename(&partial_path, path)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        // The lock guards a string that is replaced whole, so a lock
        // poisoned by a panic elsewhere holds a whole value anyway.
        self.email
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_flag_is_the_first_value_and_a_change_beats_it() {
        let directory = tempfile::tempdir().unwrap();

        let first = OperatorEmail::open(directory.path(), Some("flag@example.org".into())).unwrap();
        first.set("signed-in@example.org").unwrap();
        let after_restart =
            OperatorEmail::open(directory.path(), Some("flag@example.org".into())).unwrap();

        assert_eq!(
            after_restart.get().as_deref(),
            Some("signed-in@example.org")
        );
    }

    #[test]
    fn a_node_without_a_flag_or_a_file_has_no_email() {
        let directory = tempfile::tempdir().unwrap();

        assert_eq!(
            OperatorEmail::open(directory.path(), None).unwrap().get(),
            None
        );
    }

    #[test]
    fn an_email_kept_in_memory_leaves_no_file() {
        let directory = tempfile::tempdir().unwrap();
        let email = OperatorEmail::in_memory(Some("flag@example.org".into()));

        email.set("other@example.org").unwrap();

        assert_eq!(email.get().as_deref(), Some("other@example.org"));
        assert!(!directory.path().join(EMAIL_FILE).exists());
    }
}
