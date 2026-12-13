//! The spends this coordinator recorded for tokens that other coordinators
//! issued, in `<data>/spend_records.sqlite3`.
//!
//! A paid token's spend is recorded at its issuer and at two other
//! coordinators ([`mesh_core::tokens::spend_recorders`]), so it can be spent
//! while the issuer is offline. The issuer keeps the spends it took in its own
//! spent list ([`crate::token_issuer`]); this is what the other two keep. Each
//! record is the node's whole signed request, with the time it arrived, so the
//! issuer can check every spend again when it comes back instead of taking a
//! recorder's word for it ([`SpendRecords::recorded_for`] is what it reads
//! them with, through [`crate::token_routes`]).

use std::path::Path;

use mesh_core::node_list::CoordinatorKey;
use mesh_core::signed::Signed;
use mesh_core::tokens::{RecordedSpends, SpendRequest, month_of};
use rusqlite::types::Type;
use rusqlite::{Connection, params};
use tokio::sync::Mutex;

/// Spends recorded for other coordinators' tokens.
pub struct SpendRecords {
    connection: Mutex<Connection>,
}

/// What recording a spend came to.
#[derive(Debug, PartialEq, Eq)]
pub enum Recorded {
    /// The token had no spend recorded here, and now has this one.
    Now,
    /// The same node recorded it before, so nothing changed. The node is
    /// told it was spent now again: its first answer may have been lost, and
    /// without this a token only some recorders took would be lost for good.
    Again,
    /// Another node recorded it first.
    Before,
}

impl SpendRecords {
    /// Opens the table in `directory`, creating it if needed.
    pub fn open(directory: &Path) -> rusqlite::Result<Self> {
        let connection = Connection::open(directory.join("spend_records.sqlite3"))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS recorded_spends (
                 issuer      BLOB NOT NULL,
                 month       INTEGER NOT NULL,
                 message     BLOB NOT NULL,
                 node_id     TEXT NOT NULL,
                 request     TEXT NOT NULL,
                 recorded_at INTEGER NOT NULL,
                 PRIMARY KEY (issuer, month, message)
             );",
        )?;
        Ok(SpendRecords {
            connection: Mutex::new(connection),
        })
    }

    /// Records `request` as arrived at `now` (Unix seconds), once per token.
    /// The caller has checked the node's signature and the token's.
    pub async fn record(
        &self,
        request: &Signed<SpendRequest>,
        now: u64,
    ) -> rusqlite::Result<Recorded> {
        let SpendRequest { node_id, token } = &request.body;
        // A request is hex and integers, which always serialize.
        let json = serde_json::to_string(request).expect("a signed spend request serializes");
        let connection = self.connection.lock().await;
        let inserted = connection.execute(
            "INSERT OR IGNORE INTO recorded_spends
                 (issuer, month, message, node_id, request, recorded_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![
                token.issuer.0,
                token.month,
                token.message,
                node_id.to_string(),
                json,
                now
            ],
        )?;
        // Tokens of older months can no longer be spent, so neither can
        // their records say anything.
        let oldest_valid = month_of(now).saturating_sub(1);
        connection.execute(
            "DELETE FROM recorded_spends WHERE month < ?1",
            params![oldest_valid],
        )?;
        if inserted == 1 {
            return Ok(Recorded::Now);
        }
        let recorded_for: String = connection.query_row(
            "SELECT node_id FROM recorded_spends
             WHERE issuer = ?1 AND month = ?2 AND message = ?3",
            params![token.issuer.0, token.month, token.message],
            |row| row.get(0),
        )?;
        if recorded_for == node_id.to_string() {
            return Ok(Recorded::Again);
        }
        Ok(Recorded::Before)
    }

    /// The spends recorded for tokens of `issuer` at `since` (Unix seconds)
    /// or later, at most `limit` of them, in the order they were recorded and
    /// after the record numbered `after`.
    ///
    /// The answer's `next` is the `after` that asks for the following page,
    /// and is set only when this page is full. Numbering by record rather
    /// than by time keeps paging from stalling on many spends in one second.
    pub async fn recorded_for(
        &self,
        issuer: &CoordinatorKey,
        since: u64,
        after: u64,
        limit: usize,
    ) -> rusqlite::Result<RecordedSpends> {
        let connection = self.connection.lock().await;
        let mut statement = connection.prepare(
            "SELECT rowid, request FROM recorded_spends
             WHERE issuer = ?1 AND recorded_at >= ?2 AND rowid > ?3
             ORDER BY rowid LIMIT ?4",
        )?;
        let rows = statement.query_map(params![issuer.0, since, after, limit], |row| {
            Ok((row.get::<_, u64>(0)?, row.get::<_, String>(1)?))
        })?;
        let mut spends = Vec::new();
        let mut last_row = after;
        for row in rows {
            let (row_number, json) = row?;
            let spend = serde_json::from_str(&json).map_err(|error| {
                rusqlite::Error::FromSqlConversionFailure(1, Type::Text, Box::new(error))
            })?;
            spends.push(spend);
            last_row = row_number;
        }
        let next = (spends.len() == limit).then_some(last_row);
        Ok(RecordedSpends { spends, next })
    }
}

#[cfg(test)]
mod tests {
    use mesh_core::NodeId;
    use mesh_core::node_list::CoordinatorKey;
    use mesh_core::signed::SigningKey;
    use mesh_core::tokens::{MONTH_SECONDS, Token, TokenKind};

    use super::*;

    const NOW: u64 = 7 * MONTH_SECONDS + 100;

    fn records() -> (tempfile::TempDir, SpendRecords) {
        let directory = tempfile::tempdir().unwrap();
        let records = SpendRecords::open(directory.path()).unwrap();
        (directory, records)
    }

    fn token(issuer: u8, message: u8, month: u64) -> Token {
        Token {
            issuer: CoordinatorKey([issuer; 32]),
            month,
            kind: TokenKind::Paid,
            message: [message; 32],
            randomizer: [0; 32],
            signature: vec![1, 2, 3],
        }
    }

    fn request(node: u8, token: Token) -> Signed<SpendRequest> {
        let key = SigningKey::from_bytes(&[node; 32]);
        let body = SpendRequest {
            node_id: NodeId::of(&key.verifying_key().to_bytes()),
            token,
        };
        Signed::sign(&key, body)
    }

    #[tokio::test]
    async fn the_first_node_to_record_a_token_wins_and_may_ask_again() {
        let (_directory, records) = records();
        let token = token(1, 1, 7);

        let first = records.record(&request(1, token.clone()), NOW).await;
        let again = records.record(&request(1, token.clone()), NOW + 1).await;
        let other = records.record(&request(2, token), NOW + 2).await;

        assert_eq!(first.unwrap(), Recorded::Now);
        assert_eq!(again.unwrap(), Recorded::Again);
        assert_eq!(other.unwrap(), Recorded::Before);
    }

    #[tokio::test]
    async fn tokens_of_different_issuers_are_recorded_separately() {
        let (_directory, records) = records();

        records
            .record(&request(1, token(1, 5, 7)), NOW)
            .await
            .unwrap();
        let same_message = records.record(&request(2, token(2, 5, 7)), NOW).await;

        assert_eq!(same_message.unwrap(), Recorded::Now);
    }

    #[tokio::test]
    async fn the_whole_signed_request_is_kept_with_the_time() {
        let (directory, records) = records();
        let signed = request(1, token(1, 1, 7));
        records.record(&signed, NOW).await.unwrap();

        let connection = Connection::open(directory.path().join("spend_records.sqlite3")).unwrap();
        let (json, recorded_at): (String, u64) = connection
            .query_row(
                "SELECT request, recorded_at FROM recorded_spends",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();

        let kept: Signed<SpendRequest> = serde_json::from_str(&json).unwrap();
        assert_eq!(kept, signed);
        assert_eq!(recorded_at, NOW);
    }

    #[tokio::test]
    async fn an_issuer_reads_only_its_own_spends_from_the_time_it_asks_for() {
        let (_directory, records) = records();
        let early = request(1, token(1, 1, 7));
        let late = request(2, token(1, 2, 7));
        records.record(&early, NOW).await.unwrap();
        records.record(&late, NOW + 50).await.unwrap();
        records
            .record(&request(3, token(2, 3, 7)), NOW + 60)
            .await
            .unwrap();

        let all = records
            .recorded_for(&CoordinatorKey([1; 32]), NOW, 0, 10)
            .await
            .unwrap();
        let since_late = records
            .recorded_for(&CoordinatorKey([1; 32]), NOW + 50, 0, 10)
            .await
            .unwrap();

        assert_eq!(all.spends, vec![early, late.clone()]);
        assert_eq!(all.next, None);
        assert_eq!(since_late.spends, vec![late]);
    }

    #[tokio::test]
    async fn pages_follow_each_other_even_when_spends_share_a_second() {
        let (_directory, records) = records();
        for message in 0..5 {
            records
                .record(&request(1, token(1, message, 7)), NOW)
                .await
                .unwrap();
        }
        let issuer = CoordinatorKey([1; 32]);

        let first = records.recorded_for(&issuer, NOW, 0, 2).await.unwrap();
        let second = records
            .recorded_for(&issuer, NOW, first.next.unwrap(), 2)
            .await
            .unwrap();
        let third = records
            .recorded_for(&issuer, NOW, second.next.unwrap(), 2)
            .await
            .unwrap();

        let messages: Vec<u8> = [first.spends, second.spends, third.spends]
            .concat()
            .iter()
            .map(|spend| spend.body.token.message[0])
            .collect();
        assert_eq!(messages, vec![0, 1, 2, 3, 4]);
        // The last page is not full, so it says it is the last.
        assert_eq!(third.next, None);
    }

    #[tokio::test]
    async fn records_of_months_whose_tokens_cannot_be_spent_are_dropped() {
        let (_directory, records) = records();
        records
            .record(&request(1, token(1, 1, 5)), NOW)
            .await
            .unwrap();

        // Month 5's tokens ended when month 7 began; recording something
        // else clears them, and the same token no longer finds a record.
        records
            .record(&request(1, token(1, 2, 7)), NOW)
            .await
            .unwrap();
        let again = records.record(&request(2, token(1, 1, 5)), NOW).await;

        assert_eq!(again.unwrap(), Recorded::Now);
    }
}
