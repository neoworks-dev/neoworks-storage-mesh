//! The sync status of the operator's own account, read from the mesh in the
//! background.
//!
//! Once the operator signed in during onboarding, the node holds the
//! account's key ([`operator_account_key`]). With it the node reads the
//! account's index the way a device does, and keeps what it found: how many
//! files the account stores, how big they are, when they need renewing and
//! when the index last changed. The dashboard serves that kept answer, so
//! opening the page asks the mesh for nothing; the node reads again every
//! [`DEFAULT_READ_INTERVAL`], and at once after the operator links an account.
//!
//! The node only reads. It follows the account's pointer
//! ([`Index::follow`]), which never merges, saves, renews or registers
//! anything, and nothing here touches the account's wallet, so the node
//! cannot change the index or spend the account's tokens. [`Index::pull`],
//! which devices use, is not used: it merges and saves when the account's
//! other devices moved the pointer.

use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use mesh_client::NodeClient;
use mesh_client::index::{Index, IndexError};
use tokio::sync::Notify;

use crate::clock::unix_now;
use crate::dashboard_api::{AccountFiles, AccountSync, RENEWAL_WARNING_SECONDS};
use crate::operator_account_key;
use crate::operator_email::OperatorEmail;
use crate::operator_sign_in::node_list_of;

/// How often the node reads the account's index.
pub(crate) const DEFAULT_READ_INTERVAL: Duration = Duration::from_secs(15 * 60);

/// The longest a read may take. A node that never answers must not keep the
/// next read from starting.
const READ_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// What the newest successful read found about the files.
struct FileFacts {
    file_count: u64,
    total_bytes: u64,
    /// When each file needs renewing, earliest first. Kept whole rather than
    /// as a count, so the files at risk are counted at the time of the
    /// request: a read that is a quarter of an hour old would otherwise miss
    /// the files that fell due since.
    renew_by_dates: Vec<u64>,
    index_changed_at: Option<u64>,
}

/// What the dashboard knows so far.
#[derive(Default)]
struct Kept {
    files: Option<FileFacts>,
    read_at: Option<u64>,
    error: Option<String>,
}

/// The node's view of its operator's account.
pub(crate) struct OperatorAccountSync {
    data_directory: PathBuf,
    /// Where the nodes to ask come from. Without one the node cannot find
    /// the mesh.
    coordinator: Option<String>,
    operator_email: Arc<OperatorEmail>,
    http: reqwest::Client,
    read_interval: Duration,
    kept: Mutex<Kept>,
    /// Wakes the background task before its interval ends.
    read_soon: Notify,
}

impl OperatorAccountSync {
    /// The view of the account whose key is in `data_directory`, found
    /// through the nodes `coordinator` lists, read every `read_interval`.
    pub(crate) fn new(
        data_directory: PathBuf,
        coordinator: Option<String>,
        operator_email: Arc<OperatorEmail>,
        http: reqwest::Client,
        read_interval: Duration,
    ) -> Self {
        OperatorAccountSync {
            data_directory,
            coordinator,
            operator_email,
            http,
            read_interval,
            kept: Mutex::new(Kept::default()),
            read_soon: Notify::new(),
        }
    }

    /// What the dashboard shows at `now`.
    pub(crate) fn status(&self, now: u64) -> AccountSync {
        let linked = operator_account_key::exists(&self.data_directory);
        if !linked {
            return AccountSync {
                linked: false,
                email: None,
                files: None,
                read_at: None,
                error: None,
            };
        }
        let kept = self.kept();
        AccountSync {
            linked: true,
            email: self.operator_email.get(),
            files: kept.files.as_ref().map(|facts| account_files(facts, now)),
            read_at: kept.read_at,
            error: kept.error.clone(),
        }
    }

    /// The kept answer. The lock is never held across an await and nothing
    /// under it panics, so it is not poisoned; if it were, the answer is
    /// only a cache that the next read replaces.
    fn kept(&self) -> MutexGuard<'_, Kept> {
        self.kept
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Reads the account's index again as soon as the task is free, for when
    /// the operator just linked an account.
    pub(crate) fn read_soon(&self) {
        self.read_soon.notify_one();
    }

    /// Reads the account's index now and every read interval after, forever.
    pub(crate) async fn read_forever(&self) {
        // Kept between reads, so a read fetches only the commits since the
        // last one. It belongs to the account whose pointer owner it holds.
        let mut index: Option<([u8; 32], Index)> = None;
        loop {
            self.read_and_keep(&mut index).await;
            tokio::select! {
                () = tokio::time::sleep(self.read_interval) => {}
                () = self.read_soon.notified() => {}
            }
        }
    }

    /// Reads once and keeps the answer, or why it failed.
    async fn read_and_keep(&self, index: &mut Option<([u8; 32], Index)>) {
        let outcome = tokio::time::timeout(READ_TIMEOUT, self.read(index)).await;
        let outcome = outcome.unwrap_or_else(|_| Err("reading the account took too long".into()));
        let mut kept = self.kept();
        match outcome {
            Ok(Some(facts)) => {
                *kept = Kept {
                    files: Some(facts),
                    read_at: Some(unix_now()),
                    error: None,
                };
            }
            // No account linked: nothing of an earlier one stays.
            Ok(None) => *kept = Kept::default(),
            Err(message) => {
                eprintln!("dashboard account sync: {message}");
                kept.error = Some(message);
            }
        }
    }

    /// What the account's index lists, or `None` when no account is linked,
    /// or why it could not be read, in words for the operator.
    async fn read(
        &self,
        index: &mut Option<([u8; 32], Index)>,
    ) -> Result<Option<FileFacts>, String> {
        let account = match operator_account_key::read(&self.data_directory) {
            Ok(Some(account)) => account,
            Ok(None) => return Ok(None),
            Err(error) => return Err(error.to_string()),
        };
        let Some(coordinator) = &self.coordinator else {
            return Err("the node has no coordinator to find the mesh's nodes through".into());
        };
        let list = node_list_of(&self.http, coordinator)
            .await
            .map_err(|error| error.to_string())?;
        let client = NodeClient::new().map_err(|error| error.to_string())?;
        let owner = account.pointer_owner();
        let mut held = match index.take() {
            Some((kept_owner, held)) if kept_owner == owner => held,
            _ => Index::default(),
        };
        let followed = held.follow(&client, &list, &account).await;
        let facts = match followed {
            Ok(()) => facts_of(&held),
            Err(error) => Err(unreadable(error)),
        };
        // Kept even when the read failed: the commits fetched before it
        // stay fetched.
        *index = Some((owner, held));
        facts.map(Some)
    }
}

/// What `index` lists, in the shape the dashboard keeps.
fn facts_of(index: &Index) -> Result<FileFacts, String> {
    let files = index.files().map_err(unreadable)?;
    let mut renew_by_dates: Vec<u64> = files.iter().map(|file| file.renew_by).collect();
    renew_by_dates.sort_unstable();
    Ok(FileFacts {
        file_count: files.len() as u64,
        total_bytes: files.iter().map(|file| file.manifest.size).sum(),
        renew_by_dates,
        index_changed_at: index.changed_at(),
    })
}

fn unreadable(error: IndexError) -> String {
    format!("the account's index could not be read: {error}")
}

/// What the dashboard shows of `facts` at `now`.
fn account_files(facts: &FileFacts, now: u64) -> AccountFiles {
    let at_risk_from = now.saturating_add(RENEWAL_WARNING_SECONDS);
    // The dates are sorted, so the files at risk are the ones up to the first
    // date beyond the window.
    let files_at_risk = facts
        .renew_by_dates
        .partition_point(|renew_by| *renew_by <= at_risk_from);
    AccountFiles {
        file_count: facts.file_count,
        total_bytes: facts.total_bytes,
        earliest_renew_by: facts.renew_by_dates.first().copied(),
        files_at_risk: files_at_risk as u64,
        risk_window_seconds: RENEWAL_WARNING_SECONDS,
        index_changed_at: facts.index_changed_at,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: u64 = 1_000_000_000;

    fn facts(renew_by_dates: Vec<u64>) -> FileFacts {
        FileFacts {
            file_count: renew_by_dates.len() as u64,
            total_bytes: 10 * renew_by_dates.len() as u64,
            renew_by_dates,
            index_changed_at: Some(NOW - 5),
        }
    }

    #[test]
    fn files_due_within_a_week_or_past_due_are_at_risk() {
        let day = 24 * 60 * 60;
        let facts = facts(vec![
            NOW - day,
            NOW + 6 * day,
            NOW + 7 * day,
            NOW + 8 * day,
            NOW + 90 * day,
        ]);

        let files = account_files(&facts, NOW);

        assert_eq!(files.file_count, 5);
        assert_eq!(files.total_bytes, 50);
        assert_eq!(files.earliest_renew_by, Some(NOW - day));
        assert_eq!(files.files_at_risk, 3);
        assert_eq!(files.risk_window_seconds, 7 * day);
        assert_eq!(files.index_changed_at, Some(NOW - 5));
    }

    #[test]
    fn files_fall_due_as_time_passes_without_another_read() {
        let day = 24 * 60 * 60;
        let facts = facts(vec![NOW + 10 * day]);

        assert_eq!(account_files(&facts, NOW).files_at_risk, 0);
        assert_eq!(account_files(&facts, NOW + 4 * day).files_at_risk, 1);
    }

    #[test]
    fn an_account_without_files_has_nothing_due() {
        let files = account_files(&facts(Vec::new()), NOW);

        assert_eq!(files.file_count, 0);
        assert_eq!(files.earliest_renew_by, None);
        assert_eq!(files.files_at_risk, 0);
    }
}
