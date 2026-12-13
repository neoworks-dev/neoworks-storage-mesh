//! What the node has done, counted in the data directory for the dashboard.
//!
//! The piece store counts pieces stored, repairs received, leases renewed and
//! storage challenges answered as they happen, in `<data>/activity.sqlite3`: a total
//! per kind, kept for as long as the node runs, and a count per kind for each
//! hour of the last day, which is what the dashboard draws. The counts live in
//! the data directory so that restarting the node, which updating its
//! container does, does not reset them.
//!
//! A count that cannot be written is logged and dropped. It must not fail the
//! request that caused it: the operator's chart is worth less than the piece.

use std::path::Path;

use rusqlite::{Connection, params};
use tokio::sync::Mutex;

use crate::dashboard_api::{ActivityCounts, ActivityHour, NodeActivity};

/// How many hours of counts the node keeps and the dashboard draws, the
/// current one included.
pub(crate) const HISTORY_HOURS: u64 = 24;

const HOUR_SECONDS: u64 = 60 * 60;

/// What the node counts.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ActivityKind {
    /// A piece the node did not hold was written.
    PieceStored,
    /// A piece the node did not hold was written by a coordinator's repair.
    RepairReceived,
    /// A lease of a held piece was extended by a renewal.
    Renewal,
    /// A storage challenge for a piece was received.
    AuditAsked,
    /// A storage challenge was answered with proofs.
    AuditPassed,
}

impl ActivityKind {
    /// The name the kind is kept under in the tables.
    fn name(self) -> &'static str {
        match self {
            ActivityKind::PieceStored => "pieces_stored",
            ActivityKind::RepairReceived => "repairs_received",
            ActivityKind::Renewal => "renewals",
            ActivityKind::AuditAsked => "audits_asked",
            ActivityKind::AuditPassed => "audits_passed",
        }
    }
}

/// The counts kept in the data directory.
pub(crate) struct ActivityLog {
    /// SQLite connections are not shared between threads.
    connection: Mutex<Connection>,
}

impl ActivityLog {
    /// Opens the log in `directory`, creating its tables if needed. A new log
    /// starts counting at `now`.
    pub(crate) fn open(directory: &Path, now: u64) -> rusqlite::Result<Self> {
        let connection = Connection::open(directory.join("activity.sqlite3"))?;
        // A batch renewal counts thousands of pieces in a row. In WAL mode
        // with `synchronous = NORMAL` a count is not synced to disk when it
        // is written, so that costs no more than the lease writes beside it.
        // A power failure can lose the newest counts but never damages the
        // file, which a node that cannot open it would not start with.
        connection.pragma_update(None, "journal_mode", "WAL")?;
        connection.pragma_update(None, "synchronous", "NORMAL")?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS activity_total (
                 kind  TEXT PRIMARY KEY,
                 count INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS activity_hour (
                 hour_start INTEGER NOT NULL,
                 kind       TEXT NOT NULL,
                 count      INTEGER NOT NULL,
                 PRIMARY KEY (hour_start, kind)
             );
             CREATE TABLE IF NOT EXISTS activity_started (at INTEGER NOT NULL);",
        )?;
        connection.execute(
            "INSERT INTO activity_started (at)
             SELECT ?1 WHERE NOT EXISTS (SELECT 1 FROM activity_started)",
            params![now],
        )?;
        Ok(ActivityLog {
            connection: Mutex::new(connection),
        })
    }

    /// Counts one more of `kind` at `now`.
    pub(crate) async fn record(&self, kind: ActivityKind, now: u64) {
        if let Err(error) = self.try_record(kind, now).await {
            eprintln!("counting {}: {error}", kind.name());
        }
    }

    async fn try_record(&self, kind: ActivityKind, now: u64) -> rusqlite::Result<()> {
        let mut connection = self.connection.lock().await;
        let transaction = connection.transaction()?;
        transaction.execute(
            "INSERT INTO activity_total (kind, count) VALUES (?1, 1)
             ON CONFLICT (kind) DO UPDATE SET count = count + 1",
            params![kind.name()],
        )?;
        transaction.execute(
            "INSERT INTO activity_hour (hour_start, kind, count) VALUES (?1, ?2, 1)
             ON CONFLICT (hour_start, kind) DO UPDATE SET count = count + 1",
            params![hour_start(now), kind.name()],
        )?;
        // Hours before the window are never shown again.
        transaction.execute(
            "DELETE FROM activity_hour WHERE hour_start < ?1",
            params![window_start(now)],
        )?;
        transaction.commit()
    }

    /// The totals and the last [`HISTORY_HOURS`] hours as of `now`, oldest
    /// hour first. Hours with nothing counted are there with zeros, so a
    /// chart needs no gaps filled.
    pub(crate) async fn report(&self, now: u64) -> rusqlite::Result<NodeActivity> {
        let connection = self.connection.lock().await;
        let counting_since =
            connection.query_row("SELECT at FROM activity_started", [], |row| {
                row.get::<_, u64>(0)
            })?;
        let mut totals = ActivityCounts::default();
        let mut statement = connection.prepare("SELECT kind, count FROM activity_total")?;
        let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?;
        for row in rows {
            let (kind, count) = row?;
            if let Some(total) = field_of(&mut totals, &kind) {
                *total = count;
            }
        }
        let first_hour = window_start(now);
        let mut hours: Vec<ActivityHour> = (0..HISTORY_HOURS)
            .map(|offset| ActivityHour {
                hour_start: first_hour + offset * HOUR_SECONDS,
                counts: ActivityCounts::default(),
            })
            .collect();
        let mut statement = connection
            .prepare("SELECT hour_start, kind, count FROM activity_hour WHERE hour_start >= ?1")?;
        let rows = statement.query_map(params![first_hour], |row| {
            Ok((
                row.get::<_, u64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, u64>(2)?,
            ))
        })?;
        for row in rows {
            let (hour, kind, count) = row?;
            // Rows after the current hour come from a clock that moved back.
            let Some(entry) = hours.get_mut(((hour - first_hour) / HOUR_SECONDS) as usize) else {
                continue;
            };
            if let Some(slot) = field_of(&mut entry.counts, &kind) {
                *slot = count;
            }
        }
        Ok(NodeActivity {
            counting_since,
            totals,
            hours,
        })
    }
}

/// The start of the hour `now` falls in.
fn hour_start(now: u64) -> u64 {
    now - now % HOUR_SECONDS
}

/// The start of the oldest hour the window holds at `now`.
fn window_start(now: u64) -> u64 {
    hour_start(now).saturating_sub((HISTORY_HOURS - 1) * HOUR_SECONDS)
}

/// The number of `counts` that the table name `kind` stands for.
fn field_of<'a>(counts: &'a mut ActivityCounts, kind: &str) -> Option<&'a mut u64> {
    match kind {
        "pieces_stored" => Some(&mut counts.pieces_stored),
        "repairs_received" => Some(&mut counts.repairs_received),
        "renewals" => Some(&mut counts.renewals),
        "audits_asked" => Some(&mut counts.audits_asked),
        "audits_passed" => Some(&mut counts.audits_passed),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const START: u64 = 1_000_000 * HOUR_SECONDS;

    #[tokio::test]
    async fn counts_are_totalled_and_split_by_hour() {
        let directory = tempfile::tempdir().unwrap();
        let log = ActivityLog::open(directory.path(), START).unwrap();

        log.record(ActivityKind::PieceStored, START + 5).await;
        log.record(ActivityKind::PieceStored, START + 10).await;
        log.record(ActivityKind::Renewal, START + HOUR_SECONDS)
            .await;

        let now = START + HOUR_SECONDS + 30;
        let activity = log.report(now).await.unwrap();
        assert_eq!(activity.counting_since, START);
        assert_eq!(activity.totals.pieces_stored, 2);
        assert_eq!(activity.totals.renewals, 1);
        assert_eq!(activity.hours.len(), HISTORY_HOURS as usize);
        let last = activity.hours.last().unwrap();
        assert_eq!(last.hour_start, START + HOUR_SECONDS);
        assert_eq!(last.counts.renewals, 1);
        let previous = &activity.hours[activity.hours.len() - 2];
        assert_eq!(previous.hour_start, START);
        assert_eq!(previous.counts.pieces_stored, 2);
        assert_eq!(previous.counts.renewals, 0);
    }

    #[tokio::test]
    async fn hours_without_activity_are_there_with_zeros() {
        let directory = tempfile::tempdir().unwrap();
        let log = ActivityLog::open(directory.path(), START).unwrap();

        let activity = log.report(START + 7).await.unwrap();

        assert_eq!(activity.hours.len(), HISTORY_HOURS as usize);
        assert_eq!(activity.hours.last().unwrap().hour_start, START);
        assert!(
            activity
                .hours
                .iter()
                .all(|hour| hour.counts == ActivityCounts::default())
        );
        assert_eq!(activity.totals, ActivityCounts::default());
    }

    #[tokio::test]
    async fn hours_older_than_a_day_leave_the_series_but_stay_in_the_totals() {
        let directory = tempfile::tempdir().unwrap();
        let log = ActivityLog::open(directory.path(), START).unwrap();
        log.record(ActivityKind::AuditAsked, START).await;
        let a_day_later = START + HISTORY_HOURS * HOUR_SECONDS;
        log.record(ActivityKind::AuditPassed, a_day_later).await;

        let activity = log.report(a_day_later).await.unwrap();

        assert_eq!(activity.totals.audits_asked, 1);
        assert_eq!(activity.totals.audits_passed, 1);
        let in_series: u64 = activity
            .hours
            .iter()
            .map(|hour| hour.counts.audits_asked)
            .sum();
        assert_eq!(in_series, 0);
        assert_eq!(activity.hours.last().unwrap().counts.audits_passed, 1);
    }

    #[tokio::test]
    async fn counts_and_the_start_survive_reopening() {
        let directory = tempfile::tempdir().unwrap();
        let log = ActivityLog::open(directory.path(), START).unwrap();
        log.record(ActivityKind::PieceStored, START).await;
        drop(log);

        let reopened = ActivityLog::open(directory.path(), START + 99).unwrap();
        let activity = reopened.report(START).await.unwrap();

        assert_eq!(activity.counting_since, START);
        assert_eq!(activity.totals.pieces_stored, 1);
    }
}
