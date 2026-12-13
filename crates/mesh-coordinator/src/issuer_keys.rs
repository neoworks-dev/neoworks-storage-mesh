//! The token keys of other coordinators, which this one needs to check the
//! tokens it records spends of.
//!
//! A coordinator that is one of a token's recorders is not its issuer, and
//! the issuer may be offline, so it reads the issuer's month keys from the
//! mesh, where the issuer files them ([`crate::token_key_pointer`]), instead
//! of asking its server. Keys never change once made, so they are kept per
//! issuer, month and kind. A key that is not there is looked for again at
//! most every `retry` (`CoordinatorSettings::issuer_key_retry`), so that a
//! token naming a month the issuer has no key for cannot make this
//! coordinator read the mesh once per request.

use std::collections::HashMap;
use std::future::Future;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use mesh_client::NodeClient;
use mesh_client::token_keys::read_token_keys;
use mesh_core::node_list::CoordinatorKey;
use mesh_core::tokens::{TokenKey, TokenKind};
use tokio::sync::Mutex as AsyncMutex;
use tokio::time::Instant;

use crate::publish::{LatestSnapshot, own_node_list};

/// Other coordinators' token keys, read from the mesh.
pub struct IssuerKeys {
    client: NodeClient,
    /// This coordinator's own node list, which the issuers' pointers are read
    /// from.
    latest: Arc<LatestSnapshot>,
    own_key: CoordinatorKey,
    cache: KeyCache,
}

impl IssuerKeys {
    /// Reads keys through `client` from the nodes of `latest`, the snapshot
    /// signed by `own_key`, and looks for a missing key again after `retry`
    /// at the earliest.
    pub fn new(
        client: NodeClient,
        latest: Arc<LatestSnapshot>,
        own_key: CoordinatorKey,
        retry: Duration,
    ) -> Self {
        IssuerKeys {
            client,
            latest,
            own_key,
            cache: KeyCache::new(retry),
        }
    }

    /// The public key in DER that `issuer` has for `month` and `kind`, or
    /// `None` while it cannot be found. The caller has checked that `issuer`
    /// is on the coordinator list; the keys of other names are never read.
    pub async fn public_key(
        &self,
        issuer: &CoordinatorKey,
        month: u64,
        kind: TokenKind,
    ) -> Option<Vec<u8>> {
        let read = || self.read_from_mesh(issuer);
        self.cache.public_key(issuer, month, kind, read).await
    }

    /// Every key `issuer` has filed, none when the pointer cannot be read,
    /// and `None` when no read was made because this coordinator has no node
    /// list yet.
    async fn read_from_mesh(&self, issuer: &CoordinatorKey) -> Option<Vec<TokenKey>> {
        let list = {
            let latest = self.latest.read().await;
            latest
                .as_ref()
                .and_then(|snapshot| own_node_list(snapshot, self.own_key))
        };
        let list = list?;
        match read_token_keys(&self.client, &list, issuer).await {
            Ok(keys) => Some(keys),
            Err(error) => {
                eprintln!("token keys: reading those of a coordinator: {error}");
                Some(Vec::new())
            }
        }
    }
}

/// The keys read so far, by issuer.
struct KeyCache {
    /// How long after a look a missing key is looked for again.
    retry: Duration,
    issuers: Mutex<HashMap<CoordinatorKey, Arc<AsyncMutex<IssuerEntry>>>>,
}

/// What is known of one issuer's keys.
#[derive(Default)]
struct IssuerEntry {
    keys: HashMap<(u64, TokenKind), Vec<u8>>,
    last_read: Option<Instant>,
}

impl KeyCache {
    fn new(retry: Duration) -> Self {
        KeyCache {
            retry,
            issuers: Mutex::default(),
        }
    }

    /// The key of `issuer` for `month` and `kind`, from the cache or, when
    /// it is missing and was not looked for within the retry time, from
    /// `read`, which returns all of the issuer's keys, or `None` when
    /// it could not look at all.
    async fn public_key<Read, Keys>(
        &self,
        issuer: &CoordinatorKey,
        month: u64,
        kind: TokenKind,
        read: Read,
    ) -> Option<Vec<u8>>
    where
        Read: FnOnce() -> Keys,
        Keys: Future<Output = Option<Vec<TokenKey>>>,
    {
        let entry = self.entry_of(issuer);
        // The lock is held across the read. Lookups for the same issuer that
        // arrive meanwhile wait for it and then find the key in the cache,
        // so a burst of tokens makes one read of the mesh, not one each.
        let mut entry = entry.lock().await;
        if let Some(public_key) = entry.keys.get(&(month, kind)) {
            return Some(public_key.clone());
        }
        let looked_recently = entry
            .last_read
            .is_some_and(|last_read| last_read.elapsed() < self.retry);
        if looked_recently {
            return None;
        }
        // A read that found nothing counts as a look; one that could not be
        // made does not, so a coordinator that has just started and has no
        // node list yet does not turn the first tokens away for the retry time.
        let keys = read().await?;
        entry.last_read = Some(Instant::now());
        for key in keys {
            entry.keys.insert((key.month, key.kind), key.public_key);
        }
        // Keys of months whose tokens can no longer be spent are not kept.
        let newest = entry.keys.keys().map(|(month, _)| *month).max();
        if let Some(newest) = newest {
            entry.keys.retain(|(month, _), _| month + 1 >= newest);
        }
        entry.keys.get(&(month, kind)).cloned()
    }

    /// The entry of `issuer`, made if there is none.
    fn entry_of(&self, issuer: &CoordinatorKey) -> Arc<AsyncMutex<IssuerEntry>> {
        // Nothing awaits while this lock is held, and a panic in the short
        // code under it leaves the map as it was.
        let mut issuers = self.issuers.lock().unwrap_or_else(PoisonError::into_inner);
        issuers.entry(*issuer).or_default().clone()
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};

    use super::*;

    const ISSUER: CoordinatorKey = CoordinatorKey([1; 32]);
    const RETRY: Duration = Duration::from_secs(30);

    fn cache() -> KeyCache {
        KeyCache::new(RETRY)
    }

    fn key(month: u64, kind: TokenKind) -> TokenKey {
        TokenKey {
            month,
            kind,
            public_key: vec![month as u8, 1],
        }
    }

    /// A reader that counts how often it is called and returns `keys`.
    fn reader<'counter>(
        reads: &'counter AtomicUsize,
        keys: Vec<TokenKey>,
    ) -> impl FnOnce() -> std::future::Ready<Option<Vec<TokenKey>>> + 'counter {
        move || {
            reads.fetch_add(1, Ordering::SeqCst);
            std::future::ready(Some(keys))
        }
    }

    #[tokio::test]
    async fn a_key_that_was_read_is_not_read_again() {
        let cache = cache();
        let reads = AtomicUsize::new(0);
        let keys = vec![key(7, TokenKind::Paid), key(7, TokenKind::Allowance)];

        let first = cache
            .public_key(&ISSUER, 7, TokenKind::Paid, reader(&reads, keys))
            .await;
        // Another kind of the same read is cached too.
        let second = cache
            .public_key(&ISSUER, 7, TokenKind::Allowance, reader(&reads, vec![]))
            .await;

        assert_eq!(first, Some(vec![7, 1]));
        assert_eq!(second, Some(vec![7, 1]));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test(start_paused = true)]
    async fn a_missing_key_is_looked_for_at_most_every_thirty_seconds() {
        let cache = cache();
        let reads = AtomicUsize::new(0);

        let missing = cache
            .public_key(&ISSUER, 7, TokenKind::Paid, reader(&reads, vec![]))
            .await;
        tokio::time::advance(Duration::from_secs(29)).await;
        let too_soon = cache
            .public_key(&ISSUER, 7, TokenKind::Paid, reader(&reads, vec![]))
            .await;
        assert_eq!((missing, too_soon), (None, None));
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        tokio::time::advance(Duration::from_secs(2)).await;
        let found = cache
            .public_key(
                &ISSUER,
                7,
                TokenKind::Paid,
                reader(&reads, vec![key(7, TokenKind::Paid)]),
            )
            .await;

        assert_eq!(found, Some(vec![7, 1]));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn a_read_that_could_not_be_made_does_not_count_as_a_look() {
        let cache = cache();
        let reads = AtomicUsize::new(0);
        let no_node_list = || std::future::ready(None);

        let first = cache
            .public_key(&ISSUER, 7, TokenKind::Paid, no_node_list)
            .await;
        // Right after, with a node list now, the keys are looked for at once.
        let second = cache
            .public_key(
                &ISSUER,
                7,
                TokenKind::Paid,
                reader(&reads, vec![key(7, TokenKind::Paid)]),
            )
            .await;

        assert_eq!(first, None);
        assert_eq!(second, Some(vec![7, 1]));
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn lookups_at_the_same_time_make_one_read() {
        let cache = cache();
        let reads = AtomicUsize::new(0);
        let slow_read = || async {
            reads.fetch_add(1, Ordering::SeqCst);
            tokio::task::yield_now().await;
            Some(vec![key(7, TokenKind::Paid)])
        };

        let found = tokio::join!(
            cache.public_key(&ISSUER, 7, TokenKind::Paid, slow_read),
            cache.public_key(&ISSUER, 7, TokenKind::Paid, slow_read),
            cache.public_key(&ISSUER, 7, TokenKind::Paid, slow_read),
        );

        assert_eq!(found.0, Some(vec![7, 1]));
        assert_eq!(found.1, found.0);
        assert_eq!(found.2, found.0);
        assert_eq!(reads.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn issuers_do_not_share_keys_or_retry_times() {
        let cache = cache();
        let reads = AtomicUsize::new(0);
        let other = CoordinatorKey([2; 32]);
        cache
            .public_key(
                &ISSUER,
                7,
                TokenKind::Paid,
                reader(&reads, vec![key(7, TokenKind::Paid)]),
            )
            .await;

        let found = cache
            .public_key(&other, 7, TokenKind::Paid, reader(&reads, vec![]))
            .await;

        assert_eq!(found, None);
        assert_eq!(reads.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn keys_of_months_that_are_over_are_dropped() {
        let cache = cache();
        let reads = AtomicUsize::new(0);
        let keys = vec![
            key(5, TokenKind::Paid),
            key(6, TokenKind::Paid),
            key(7, TokenKind::Paid),
        ];
        let newest = cache
            .public_key(&ISSUER, 7, TokenKind::Paid, reader(&reads, keys))
            .await;
        assert!(newest.is_some());

        // Past the retry time, a lookup that reads nothing new shows what
        // the cache kept.
        tokio::time::advance(RETRY * 2).await;
        let oldest = cache
            .public_key(&ISSUER, 5, TokenKind::Paid, reader(&reads, vec![]))
            .await;
        let last_month = cache
            .public_key(&ISSUER, 6, TokenKind::Paid, reader(&reads, vec![]))
            .await;

        assert_eq!(oldest, None);
        assert!(last_month.is_some());
    }
}
