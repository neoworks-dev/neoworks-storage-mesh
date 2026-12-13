//! What proves someone is the node's operator: a one-time setup code at
//! first, then a password.
//!
//! On first start the node writes a setup code to `<data>/dashboard_setup_code`
//! and prints it in its log, so whoever can read the node's log or files can
//! claim the dashboard, and nobody else can. The first visit exchanges the
//! code for a password, which is kept as an Argon2id hash with its salt in
//! `<data>/dashboard_password.json`. The code is deleted then and never
//! works again. Both files are readable by the node's user only.

use std::io::{self, Write};
use std::path::{Path, PathBuf};

use argon2::{Algorithm, Argon2, Params, Version};
use mesh_core::sign_in::{KdfParams, SALT_BYTES};
use serde::{Deserialize, Serialize};

/// The file the setup code waits in until it is used.
const SETUP_CODE_FILE: &str = "dashboard_setup_code";

/// The file the password's hash is kept in.
const PASSWORD_FILE: &str = "dashboard_password.json";

/// The letters and digits a setup code is written in: no `l` and no `o`,
/// which look like `1` and `0`, and exactly 32 of them so a random byte
/// maps to one without favouring any.
const SETUP_CODE_ALPHABET: &[u8; 32] = b"abcdefghijkmnpqrstuvwxyz23456789";

/// How many characters a setup code has: 80 bits, far more than the
/// throttle on guesses leaves anyone time to try.
const SETUP_CODE_CHARS: usize = 16;

/// How many characters a group of the setup code has, so it can be read off
/// a log and typed in.
const SETUP_CODE_GROUP_CHARS: usize = 4;

/// Why the credentials could not be read, written or checked.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CredentialsError {
    #[error("dashboard credentials file: {0}")]
    Io(#[from] io::Error),
    #[error("the dashboard password file is not what the node wrote")]
    Malformed,
    #[error("the dashboard's Argon2 settings cannot be used")]
    BadKdf,
}

/// The password, as Argon2id stretched it.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct PasswordRecord {
    #[serde(with = "hex")]
    salt: [u8; SALT_BYTES],
    /// Kept with the hash, so the cost can rise for new passwords without
    /// locking out old ones.
    kdf: KdfParams,
    #[serde(with = "hex")]
    hash: [u8; 32],
}

impl PasswordRecord {
    /// Stretches `password` under a new salt. Takes as long as `kdf` says,
    /// so it does not belong on an async task.
    pub(crate) fn new(password: &str, kdf: KdfParams) -> Result<Self, CredentialsError> {
        let mut salt = [0u8; SALT_BYTES];
        // A node that cannot draw randomness cannot make a safe salt either.
        getrandom::fill(&mut salt).expect("the operating system's random source works");
        let hash = stretch(password, &salt, kdf)?;
        Ok(PasswordRecord { salt, kdf, hash })
    }

    /// Whether `password` is the one this record was made from. Takes as
    /// long as the record's `kdf` says, so it does not belong on an async
    /// task.
    pub(crate) fn matches(&self, password: &str) -> Result<bool, CredentialsError> {
        let hash = stretch(password, &self.salt, self.kdf)?;
        // `blake3::Hash` compares in constant time, so the answer does not
        // tell how many leading bytes of a guess were right.
        Ok(blake3::Hash::from(hash) == self.hash)
    }
}

/// `password` stretched under `salt` to 32 bytes.
fn stretch(password: &str, salt: &[u8], kdf: KdfParams) -> Result<[u8; 32], CredentialsError> {
    // One lane, as for sign-in on the coordinator: nodes often run on a
    // single small core.
    let params = Params::new(kdf.memory_kib, kdf.iterations, 1, Some(32))
        .map_err(|_| CredentialsError::BadKdf)?;
    let mut hash = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut hash)
        .map_err(|_| CredentialsError::BadKdf)?;
    Ok(hash)
}

/// Whether the node waits for its setup code or has a password.
enum Stage {
    AwaitingSetup { setup_code: String },
    Done(PasswordRecord),
}

/// The dashboard's credentials in a data directory.
pub(crate) struct Credentials {
    directory: PathBuf,
    stage: Stage,
}

impl Credentials {
    /// Opens the credentials in `directory`. A node with no password yet
    /// gets a setup code, new on first start and the same on every start
    /// after, until it is used.
    pub(crate) fn open(directory: &Path) -> Result<Self, CredentialsError> {
        let password_path = directory.join(PASSWORD_FILE);
        let setup_code_path = directory.join(SETUP_CODE_FILE);
        match std::fs::read_to_string(&password_path) {
            Ok(text) => {
                let record =
                    serde_json::from_str(&text).map_err(|_| CredentialsError::Malformed)?;
                // A node that stopped between saving the password and
                // deleting the code finishes the job here.
                remove_if_present(&setup_code_path)?;
                return Ok(Self::done(directory, record));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
        let setup_code = match std::fs::read_to_string(&setup_code_path) {
            Ok(text) => text.trim().to_string(),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let setup_code = new_setup_code();
                write_private(&setup_code_path, setup_code.as_bytes())?;
                setup_code
            }
            Err(error) => return Err(error.into()),
        };
        Ok(Credentials {
            directory: directory.to_path_buf(),
            stage: Stage::AwaitingSetup { setup_code },
        })
    }

    fn done(directory: &Path, record: PasswordRecord) -> Self {
        Credentials {
            directory: directory.to_path_buf(),
            stage: Stage::Done(record),
        }
    }

    /// The setup code, while the node waits for it.
    pub(crate) fn setup_code(&self) -> Option<&str> {
        match &self.stage {
            Stage::AwaitingSetup { setup_code } => Some(setup_code),
            Stage::Done(_) => None,
        }
    }

    /// The password's record, once there is one.
    pub(crate) fn password(&self) -> Option<&PasswordRecord> {
        match &self.stage {
            Stage::AwaitingSetup { .. } => None,
            Stage::Done(record) => Some(record),
        }
    }

    /// Whether `given` is the setup code the node waits for. Dashes, spaces
    /// and capitals do not matter, so a code retyped from a log works.
    pub(crate) fn setup_code_matches(&self, given: &str) -> bool {
        let Some(setup_code) = self.setup_code() else {
            return false;
        };
        // Hashed first, so comparing takes the same time whatever the
        // guess; `blake3::Hash` compares in constant time.
        blake3::hash(normalized(given).as_bytes())
            == blake3::hash(normalized(setup_code).as_bytes())
    }

    /// Keeps `record` as the password and retires the setup code.
    pub(crate) fn finish_setup(&mut self, record: PasswordRecord) -> Result<(), CredentialsError> {
        let json = serde_json::to_vec(&record).map_err(|_| CredentialsError::Malformed)?;
        // Written whole under another name and renamed, so a stop halfway
        // leaves the setup code usable rather than a damaged password file.
        let temporary_path = self.directory.join(format!("{PASSWORD_FILE}.partial"));
        write_private(&temporary_path, &json)?;
        std::fs::rename(&temporary_path, self.directory.join(PASSWORD_FILE))?;
        remove_if_present(&self.directory.join(SETUP_CODE_FILE))?;
        self.stage = Stage::Done(record);
        Ok(())
    }
}

/// A setup code in groups of letters and digits, such as `k3dv-9pqa-xm4t-2hrw`.
fn new_setup_code() -> String {
    let mut bytes = [0u8; SETUP_CODE_CHARS];
    // A node that cannot draw randomness cannot make a safe code either.
    getrandom::fill(&mut bytes).expect("the operating system's random source works");
    let mut code = String::new();
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && index % SETUP_CODE_GROUP_CHARS == 0 {
            code.push('-');
        }
        // The alphabet has 32 letters, so the low five bits pick one
        // without favouring any.
        code.push(char::from(SETUP_CODE_ALPHABET[usize::from(byte & 31)]));
    }
    code
}

/// `code` in the one form codes are compared in.
fn normalized(code: &str) -> String {
    code.chars()
        .filter(|character| character.is_ascii_alphanumeric())
        .map(|character| character.to_ascii_lowercase())
        .collect()
}

/// Writes `contents` to `path`, readable by the node's user only.
fn write_private(path: &Path, contents: &[u8]) -> io::Result<()> {
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    options.open(path)?.write_all(contents)
}

fn remove_if_present(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Cheap enough for tests; real passwords use [`KdfParams::DEFAULT`].
    const TEST_KDF: KdfParams = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };

    #[test]
    fn a_new_node_gets_a_setup_code_that_stays_until_it_is_used() {
        let directory = tempfile::tempdir().unwrap();

        let first = Credentials::open(directory.path()).unwrap();
        let again = Credentials::open(directory.path()).unwrap();

        let setup_code = first.setup_code().unwrap();
        assert_eq!(setup_code.len(), SETUP_CODE_CHARS + 3);
        assert_eq!(again.setup_code(), Some(setup_code));
    }

    #[test]
    fn the_setup_code_matches_however_it_is_typed() {
        let directory = tempfile::tempdir().unwrap();
        let credentials = Credentials::open(directory.path()).unwrap();
        let setup_code = credentials.setup_code().unwrap();

        assert!(credentials.setup_code_matches(setup_code));
        assert!(credentials.setup_code_matches(&setup_code.replace('-', " ").to_uppercase()));
        assert!(!credentials.setup_code_matches("aaaa-aaaa-aaaa-aaaa"));
        assert!(!credentials.setup_code_matches(""));
    }

    #[test]
    fn setting_the_password_retires_the_code_for_good() {
        let directory = tempfile::tempdir().unwrap();
        let mut credentials = Credentials::open(directory.path()).unwrap();
        let setup_code = credentials.setup_code().unwrap().to_string();

        let record = PasswordRecord::new("a long enough password", TEST_KDF).unwrap();
        credentials.finish_setup(record).unwrap();

        assert!(credentials.setup_code().is_none());
        assert!(!credentials.setup_code_matches(&setup_code));
        assert!(!directory.path().join(SETUP_CODE_FILE).exists());
        let restarted = Credentials::open(directory.path()).unwrap();
        assert!(restarted.setup_code().is_none());
        let record = restarted.password().unwrap();
        assert!(record.matches("a long enough password").unwrap());
    }

    #[test]
    fn a_code_left_behind_by_an_interrupted_setup_is_deleted() {
        let directory = tempfile::tempdir().unwrap();
        let mut credentials = Credentials::open(directory.path()).unwrap();
        let record = PasswordRecord::new("a long enough password", TEST_KDF).unwrap();
        credentials.finish_setup(record).unwrap();
        std::fs::write(directory.path().join(SETUP_CODE_FILE), "left-over").unwrap();

        let restarted = Credentials::open(directory.path()).unwrap();

        assert!(restarted.setup_code().is_none());
        assert!(!directory.path().join(SETUP_CODE_FILE).exists());
    }

    #[test]
    fn only_the_right_password_matches() {
        let record = PasswordRecord::new("correct horse battery", TEST_KDF).unwrap();

        assert!(record.matches("correct horse battery").unwrap());
        assert!(!record.matches("correct horse batterz").unwrap());
        assert!(!record.matches("").unwrap());
    }

    #[test]
    fn the_same_password_is_hashed_differently_each_time() {
        let one = PasswordRecord::new("correct horse battery", TEST_KDF).unwrap();
        let other = PasswordRecord::new("correct horse battery", TEST_KDF).unwrap();

        assert_ne!(one.hash, other.hash);
    }

    #[test]
    fn a_damaged_password_file_is_an_error_not_a_new_setup() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join(PASSWORD_FILE), "not json").unwrap();

        let result = Credentials::open(directory.path());

        assert!(matches!(result, Err(CredentialsError::Malformed)));
    }

    #[cfg(unix)]
    #[test]
    fn the_files_are_readable_by_the_node_only() {
        use std::os::unix::fs::PermissionsExt;
        let directory = tempfile::tempdir().unwrap();
        let mut credentials = Credentials::open(directory.path()).unwrap();
        let mode_of = |name: &str| {
            std::fs::metadata(directory.path().join(name))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode_of(SETUP_CODE_FILE), 0o600);

        let record = PasswordRecord::new("a long enough password", TEST_KDF).unwrap();
        credentials.finish_setup(record).unwrap();

        assert_eq!(mode_of(PASSWORD_FILE), 0o600);
    }
}
