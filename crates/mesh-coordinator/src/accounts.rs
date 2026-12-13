//! Accounts for signing in, in `<data>/accounts.sqlite3`.
//!
//! Per account the coordinator keeps the salt and cost to stretch the
//! password with, and the BLAKE3 hash of the auth key. It learns that an
//! email has an account and nothing about what the account stores or where;
//! the account's secret is kept in the mesh, not here.
//!
//! A stolen database still lets an attacker guess passwords offline, one
//! Argon2id run per guess. Deriving the password key through an OPRF with a
//! secret only the coordinator holds would close that; it is a follow-up.

use std::path::Path;

use mesh_core::sign_in::{KdfParams, SALT_BYTES, SignUpRequest, normalize_email};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::Mutex;

/// Accounts and what checking a sign-in needs.
pub struct Accounts {
    connection: Mutex<Connection>,
    /// Makes up salts for emails without an account, so they look like any
    /// other. Derived from the coordinator's key, so they stay the same
    /// across restarts.
    fake_salt_key: [u8; 32],
}

/// What became of a sign-up.
#[derive(Debug, PartialEq, Eq)]
pub enum SignedUp {
    Created,
    /// The email has an account already.
    Taken,
}

impl Accounts {
    /// Opens the accounts in `directory`, creating the table if needed.
    pub fn open(directory: &Path, fake_salt_key: [u8; 32]) -> rusqlite::Result<Self> {
        let connection = Connection::open(directory.join("accounts.sqlite3"))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS account (
                 email      TEXT PRIMARY KEY,
                 salt       BLOB NOT NULL,
                 memory_kib INTEGER NOT NULL,
                 iterations INTEGER NOT NULL,
                 auth_hash  BLOB NOT NULL
             );",
        )?;
        Ok(Accounts {
            connection: Mutex::new(connection),
            fake_salt_key,
        })
    }

    /// Creates the account `request` describes, unless its email has one.
    pub async fn sign_up(&self, request: &SignUpRequest) -> rusqlite::Result<SignedUp> {
        let connection = self.connection.lock().await;
        // Only the hash is kept: whoever reads the database learns nothing
        // they could sign in with.
        let auth_hash = blake3::hash(&request.auth_key);
        let inserted = connection.execute(
            "INSERT OR IGNORE INTO account
                 (email, salt, memory_kib, iterations, auth_hash)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            params![
                normalize_email(&request.email),
                request.salt,
                request.kdf.memory_kib,
                request.kdf.iterations,
                auth_hash.as_bytes()
            ],
        )?;
        Ok(if inserted == 1 {
            SignedUp::Created
        } else {
            SignedUp::Taken
        })
    }

    /// The salt and cost of `email`, made up when it has no account.
    pub async fn salt(&self, email: &str) -> rusqlite::Result<([u8; SALT_BYTES], KdfParams)> {
        let email = normalize_email(email);
        let connection = self.connection.lock().await;
        let held = connection
            .query_row(
                "SELECT salt, memory_kib, iterations FROM account WHERE email = ?1",
                params![email],
                |row| {
                    let kdf = KdfParams {
                        memory_kib: row.get(1)?,
                        iterations: row.get(2)?,
                    };
                    Ok((row.get(0)?, kdf))
                },
            )
            .optional()?;
        Ok(held.unwrap_or_else(|| (self.fake_salt(&email), KdfParams::DEFAULT)))
    }

    /// Whether `auth_key` is the auth key of the account of `email`.
    pub async fn check_auth_key(&self, email: &str, auth_key: &[u8; 32]) -> rusqlite::Result<bool> {
        let connection = self.connection.lock().await;
        let held: Option<[u8; 32]> = connection
            .query_row(
                "SELECT auth_hash FROM account WHERE email = ?1",
                params![normalize_email(email)],
                |row| row.get(0),
            )
            .optional()?;
        let Some(auth_hash) = held else {
            return Ok(false);
        };
        // `blake3::Hash` compares in constant time, so the time an answer
        // takes says nothing about how much of a guessed key was right.
        Ok(blake3::hash(auth_key) == blake3::Hash::from(auth_hash))
    }

    fn fake_salt(&self, email: &str) -> [u8; SALT_BYTES] {
        let hash = blake3::keyed_hash(&self.fake_salt_key, email.as_bytes());
        let mut salt = [0u8; SALT_BYTES];
        salt.copy_from_slice(&hash.as_bytes()[..SALT_BYTES]);
        salt
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn accounts() -> (tempfile::TempDir, Accounts) {
        let directory = tempfile::tempdir().unwrap();
        let accounts = Accounts::open(directory.path(), [9; 32]).unwrap();
        (directory, accounts)
    }

    fn request(email: &str) -> SignUpRequest {
        SignUpRequest {
            email: email.into(),
            salt: [1; SALT_BYTES],
            kdf: KdfParams {
                memory_kib: 8,
                iterations: 1,
            },
            auth_key: [2; 32],
        }
    }

    #[tokio::test]
    async fn an_email_has_one_account_whatever_its_case() {
        let (_directory, accounts) = accounts();

        assert_eq!(
            accounts.sign_up(&request("ana@example.org")).await.unwrap(),
            SignedUp::Created
        );
        assert_eq!(
            accounts
                .sign_up(&request(" Ana@Example.org"))
                .await
                .unwrap(),
            SignedUp::Taken
        );
    }

    #[tokio::test]
    async fn only_the_accounts_own_auth_key_checks_out() {
        let (_directory, accounts) = accounts();
        accounts.sign_up(&request("ana@example.org")).await.unwrap();

        assert!(
            accounts
                .check_auth_key("ana@example.org", &[2; 32])
                .await
                .unwrap()
        );
        assert!(
            !accounts
                .check_auth_key("ana@example.org", &[4; 32])
                .await
                .unwrap()
        );
        assert!(
            !accounts
                .check_auth_key("bob@example.org", &[2; 32])
                .await
                .unwrap()
        );
    }

    #[tokio::test]
    async fn a_sign_up_stores_no_secret() {
        let (directory, accounts) = accounts();
        accounts.sign_up(&request("ana@example.org")).await.unwrap();

        // Whatever the table holds besides the email is what a stolen
        // database would hand over, so list its columns.
        let connection = Connection::open(directory.path().join("accounts.sqlite3")).unwrap();
        let mut statement = connection
            .prepare("SELECT name FROM pragma_table_info('account') ORDER BY cid")
            .unwrap();
        let columns: Vec<String> = statement
            .query_map([], |row| row.get(0))
            .unwrap()
            .collect::<Result<_, _>>()
            .unwrap();
        assert_eq!(
            columns,
            ["email", "salt", "memory_kib", "iterations", "auth_hash"]
        );
        // The hash is the only thing that comes from the auth key, and it is
        // not the key itself.
        let auth_hash: Vec<u8> = connection
            .query_row("SELECT auth_hash FROM account", [], |row| row.get(0))
            .unwrap();
        assert_eq!(auth_hash, blake3::hash(&[2; 32]).as_bytes());
    }

    #[tokio::test]
    async fn an_unknown_email_gets_a_steady_made_up_salt() {
        let (_directory, accounts) = accounts();
        accounts.sign_up(&request("ana@example.org")).await.unwrap();

        let (known, _) = accounts.salt("ana@example.org").await.unwrap();
        let (unknown, kdf) = accounts.salt("bob@example.org").await.unwrap();
        let (again, _) = accounts.salt("bob@example.org").await.unwrap();

        assert_eq!(known, [1; SALT_BYTES]);
        assert_eq!(unknown, again);
        assert_eq!(kdf, KdfParams::DEFAULT);
    }
}
