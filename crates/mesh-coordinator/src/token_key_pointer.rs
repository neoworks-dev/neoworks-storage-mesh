//! Filing the coordinator's token keys in the mesh.
//!
//! Tokens are only worth something while a node can check them against the
//! month key of their issuer. Every publish interval the coordinator writes
//! its keys as a signed pointer under its own key
//! (`mesh_core::tokens::TokenKeySet`), on the nodes of its snapshot, where
//! anyone with the coordinator's key and a node list reads them
//! (`mesh_client::token_keys`), whether or not the coordinator is online.
//!
//! The pointer's version is the time in milliseconds, so every write is newer
//! than the last, and its lease is a month, the longest nodes grant by
//! default, so it outlives a coordinator that is away for weeks.

use std::sync::Arc;
use std::time::Duration;

use mesh_client::pointers::{WritePointerError, write_pointer};
use mesh_client::{NodeClient, NodeList};
use mesh_core::pointer::{Pointer, PointerError};
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::tokens::{MONTH_SECONDS, TokenKey, TokenKeySet, TokenKind, month_of};

use crate::token_issuer::{IssueError, TokenIssuer};

/// The kinds of token, each of which has a key every month.
const KINDS: [TokenKind; 2] = [TokenKind::Paid, TokenKind::Allowance];

/// What it takes to file the token keys.
pub struct TokenKeyPublisher {
    pub client: NodeClient,
    pub tokens: Arc<TokenIssuer>,
    /// The coordinator's key, which signs the keys and owns the pointer.
    pub key: SigningKey,
}

/// Token keys that could not be filed.
#[derive(Debug, thiserror::Error)]
pub enum PublishKeysError {
    #[error("reading the token keys: {0}")]
    Read(#[from] rusqlite::Error),
    #[error("making this month's token key: {0}")]
    Make(#[from] IssueError),
    #[error("signing the pointer: {0}")]
    Sign(#[from] PointerError),
    #[error("writing the pointer: {0}")]
    Write(#[from] WritePointerError),
}

impl TokenKeyPublisher {
    /// Writes the token keys as of `now` (Unix seconds) and `now_millis` onto
    /// the nodes of `list`, and returns on how many they are.
    pub async fn publish(
        &self,
        list: &NodeList,
        now: u64,
        now_millis: u64,
    ) -> Result<usize, PublishKeysError> {
        let key_set = self.key_set(now).await?;
        // A key set is hex and integers, which always serialize.
        let target = serde_json::to_vec(&key_set).expect("a token key set serializes");
        let pointer = Pointer::sign(&self.key, now_millis, target)?;
        let lease = Duration::from_secs(MONTH_SECONDS);
        Ok(write_pointer(&self.client, list, &pointer, lease).await?)
    }

    /// The keys of both kinds for the month of `now`, and for the month
    /// before it where they exist, signed.
    async fn key_set(&self, now: u64) -> Result<TokenKeySet, PublishKeysError> {
        let month = month_of(now);
        let mut keys = Vec::new();
        for kind in KINDS {
            // This month's key is made now if it does not exist yet, so
            // that tokens of the new month can be checked from its first
            // minute.
            let public_key = self.tokens.public_key(month, kind).await?;
            keys.push(self.signed(month, kind, public_key));
        }
        // The month before has a key only if tokens were issued then. One is
        // never made for a month that is over, since it would sign tokens
        // nobody could spend.
        if let Some(previous) = month.checked_sub(1) {
            for kind in KINDS {
                if let Some(public_key) = self.tokens.existing_public_key(previous, kind).await? {
                    keys.push(self.signed(previous, kind, public_key));
                }
            }
        }
        Ok(TokenKeySet { keys })
    }

    fn signed(&self, month: u64, kind: TokenKind, public_key: Vec<u8>) -> Signed<TokenKey> {
        let body = TokenKey {
            month,
            kind,
            public_key,
        };
        Signed::sign(&self.key, body)
    }
}

#[cfg(test)]
mod tests {
    use mesh_core::node_list::CoordinatorKey;

    use super::*;

    const NOW: u64 = 7 * MONTH_SECONDS + 100;

    fn publisher() -> (tempfile::TempDir, TokenKeyPublisher) {
        let directory = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[3; 32]);
        let issuer = CoordinatorKey(key.verifying_key().to_bytes());
        let publisher = TokenKeyPublisher {
            client: NodeClient::new().unwrap(),
            tokens: Arc::new(TokenIssuer::open(directory.path(), issuer).unwrap()),
            key,
        };
        (directory, publisher)
    }

    fn months_of(key_set: &TokenKeySet) -> Vec<(u64, TokenKind)> {
        key_set
            .keys
            .iter()
            .map(|key| (key.body.month, key.body.kind))
            .collect()
    }

    #[tokio::test]
    async fn only_this_months_keys_are_made_when_last_month_had_none() {
        let (_directory, publisher) = publisher();

        let key_set = publisher.key_set(NOW).await.unwrap();

        assert_eq!(
            months_of(&key_set),
            vec![(7, TokenKind::Paid), (7, TokenKind::Allowance)]
        );
        // Publishing did not make keys for last month.
        let last_month = publisher.tokens.existing_public_key(6, TokenKind::Paid);
        assert_eq!(last_month.await.unwrap(), None);
    }

    #[tokio::test]
    async fn last_months_keys_are_included_once_they_exist() {
        let (_directory, publisher) = publisher();
        publisher
            .tokens
            .public_key(6, TokenKind::Paid)
            .await
            .unwrap();

        let key_set = publisher.key_set(NOW).await.unwrap();

        assert_eq!(
            months_of(&key_set),
            vec![
                (7, TokenKind::Paid),
                (7, TokenKind::Allowance),
                (6, TokenKind::Paid)
            ]
        );
    }

    #[tokio::test]
    async fn every_key_is_signed_by_the_coordinator() {
        let (_directory, publisher) = publisher();
        let issuer = CoordinatorKey(publisher.key.verifying_key().to_bytes());

        let key_set = publisher.key_set(NOW).await.unwrap();

        assert_eq!(key_set.keys_signed_by(&issuer).len(), key_set.keys.len());
    }
}
