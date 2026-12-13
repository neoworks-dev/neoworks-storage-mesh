//! The operator's account key, kept in the node's data directory.
//!
//! Signing in on the dashboard opens the operator's account from the mesh.
//! The node keeps its secret in `<data>/operator_account.key` as 64 hex
//! digits, readable by the node's user only, so the dashboard can show the
//! account's own state later without asking for the password again. Whoever
//! reads the file is that account: it opens everything the account stores.
//! The node never logs it and no route returns it.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use mesh_client::account::Account;

/// The file the account's secret is kept in.
const KEY_FILE: &str = "operator_account.key";

/// Where the account key of the node whose data is in `data_directory` is
/// kept.
pub(crate) fn key_path(data_directory: &Path) -> PathBuf {
    data_directory.join(KEY_FILE)
}

/// Whether the node holds an operator account key.
pub(crate) fn exists(data_directory: &Path) -> bool {
    key_path(data_directory).exists()
}

/// Why the key could not be read.
#[derive(Debug, thiserror::Error)]
pub(crate) enum ReadError {
    #[error("the account key could not be read: {0}")]
    Io(#[from] io::Error),
    #[error("the account key file does not hold 64 hex digits")]
    Damaged,
}

/// The operator's account, or `None` when the node holds no key.
pub(crate) fn read(data_directory: &Path) -> Result<Option<Account>, ReadError> {
    let text = match std::fs::read_to_string(key_path(data_directory)) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let account = Account::from_hex(&text).map_err(|_| ReadError::Damaged)?;
    Ok(Some(account))
}

/// Keeps `account`'s secret as the node's operator account key, replacing
/// the key kept before.
pub(crate) fn write(data_directory: &Path, account: &Account) -> io::Result<()> {
    let path = key_path(data_directory);
    // Written under another name and renamed, so a stop halfway leaves the
    // old key rather than a damaged file. The partial file is created with
    // its final mode: it is never readable by anyone else, not even for the
    // moment before a permission change would run.
    let partial_path = path.with_extension("key.partial");
    // A partial file left by a stop earlier is not the secret of anything
    // that matters, so it can go.
    match std::fs::remove_file(&partial_path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => {}
        Err(error) => return Err(error),
    }
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&partial_path)?;
    writeln!(file, "{}", account.to_hex())?;
    file.sync_all()?;
    std::fs::rename(&partial_path, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_key_is_kept_readable_by_its_owner_only() {
        let directory = tempfile::tempdir().unwrap();
        let account = Account::generate();

        write(directory.path(), &account).unwrap();

        let kept = std::fs::read_to_string(key_path(directory.path())).unwrap();
        assert_eq!(Account::from_hex(&kept).unwrap().to_hex(), account.to_hex());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(key_path(directory.path()))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
    }

    #[test]
    fn a_node_without_a_key_has_no_account_and_a_damaged_key_is_an_error() {
        let directory = tempfile::tempdir().unwrap();
        assert!(read(directory.path()).unwrap().is_none());

        std::fs::write(key_path(directory.path()), "not hex").unwrap();

        assert!(matches!(read(directory.path()), Err(ReadError::Damaged)));
    }

    #[test]
    fn a_kept_key_reads_back_as_the_same_account() {
        let directory = tempfile::tempdir().unwrap();
        let account = Account::generate();
        write(directory.path(), &account).unwrap();

        let read_back = read(directory.path()).unwrap().unwrap();

        assert_eq!(read_back.to_hex(), account.to_hex());
    }

    #[test]
    fn a_new_key_replaces_the_old_one() {
        let directory = tempfile::tempdir().unwrap();
        write(directory.path(), &Account::generate()).unwrap();
        let newer = Account::generate();

        write(directory.path(), &newer).unwrap();

        let kept = std::fs::read_to_string(key_path(directory.path())).unwrap();
        assert_eq!(Account::from_hex(&kept).unwrap().to_hex(), newer.to_hex());
        assert!(exists(directory.path()));
    }
}
