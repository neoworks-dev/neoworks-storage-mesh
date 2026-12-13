//! Issuing storage tokens with blind signatures, the accounts' balances, and
//! the spent list, in `<data>/tokens.sqlite3`.
//!
//! The coordinator makes one RSA key per token month and kind, the first
//! time it is asked for. Paid tokens come out of an account's balance, which
//! buying and hosting fill; allowance tokens are free up to the monthly
//! allowance. Per account, month and kind the coordinator counts how many
//! tokens it signed, which is all it learns: the messages it signs are
//! blinded, so it cannot tell later which token it issued to whom. Spending
//! records the token's message and the node that spent it, so no token is
//! spent twice but a node that asks again is told the same as the first time;
//! a month's spent list is deleted once its tokens can no longer be spent.
//!
//! The spent list also takes in spends that other coordinators recorded
//! without this one ([`TokenIssuer::take_in`]). Each spent token is marked as
//! credited once the node's earnings for it were held, so a spend is credited
//! exactly once, whichever of the node's own request and the catch-up gets to
//! it first. A spend the node made here waits for credit too when the token
//! has other recorders: only a recorder holding the node's request shows that
//! the node got its majority ([`TokenIssuer::spend`]). A small table remembers
//! when the coordinator was last running, which is where catching up starts
//! from.

use std::path::Path;
use std::sync::Arc;

use blind_rsa_signatures::{
    BlindMessage, DefaultRng, KeyPairSha384PSSRandomized, PublicKeySha384PSSRandomized,
    SecretKeySha384PSSRandomized,
};
use mesh_core::NodeId;
use mesh_core::node_list::CoordinatorKey;
use mesh_core::sign_in::normalize_email;
use mesh_core::tokens::{HexBytes, Token, TokenKind};
use rusqlite::{Connection, OptionalExtension, params};
use tokio::sync::Mutex;

/// The size of each month's RSA key. RFC 9474 asks for at least 2048 bits.
const KEY_BITS: usize = 2048;

/// Token keys, balances, issued counts and spent tokens.
pub struct TokenIssuer {
    connection: Arc<Mutex<Connection>>,
    /// This coordinator's key, which the tokens it signs name as their
    /// issuer.
    issuer: CoordinatorKey,
}

/// Why tokens could not be issued.
#[derive(Debug, thiserror::Error)]
pub enum IssueError {
    #[error("the account has {left} allowance tokens left this month")]
    OverAllowance { left: u64 },
    #[error("the account's balance holds {balance} tokens")]
    OverBalance { balance: u64 },
    #[error("a blinded message is not one this key can sign")]
    BadBlindMessage,
    #[error("token keys: {0}")]
    Key(String),
    #[error("token table: {0}")]
    Database(#[from] rusqlite::Error),
}

/// What became of a token handed in to be spent.
#[derive(Debug, PartialEq, Eq)]
pub enum Spent {
    /// It was valid and is spent now, and the node's earnings for it are due:
    /// either the token needs no other recorder, or it was taken in from
    /// another recorder without earnings and the node has now asked for
    /// itself, which with that recorder is the node's majority.
    Now,
    /// It was valid and is spent now, but the node's earnings wait until a
    /// recorder shows that the node got its majority. The node is told it was
    /// spent now all the same.
    NowAwaitingRecorder,
    /// The same node spent it before. The node is told it was spent now
    /// again, since the other recorders may not have heard its first try, but
    /// it earns nothing for it here: it was credited then, or is still
    /// waiting for a recorder.
    Again,
    /// Another node spent it before.
    Before,
    /// Another coordinator issued it, its month is over, or its signature
    /// does not hold.
    Invalid,
}

/// What became of a spend another recorder handed over.
#[derive(Debug, PartialEq, Eq)]
pub enum TakenIn {
    /// The token is spent by this node in the spent list, and its earnings
    /// were not credited yet. `recorded_here` says whether the node asked this
    /// coordinator itself, so that it has already said "spent now".
    Uncredited { recorded_here: bool },
    /// The token is spent in the list already with its earnings credited, or
    /// by another node, which wins since it was recorded here first.
    Settled,
    /// Not a spend of a valid paid token of this coordinator's: another
    /// issuer's, an allowance token, a month that is over, a month with no
    /// key here, or a signature that does not hold.
    Invalid,
}

impl TokenIssuer {
    /// Opens the token tables in `directory`, creating them if needed, for
    /// the coordinator with the key `issuer`.
    pub fn open(directory: &Path, issuer: CoordinatorKey) -> rusqlite::Result<Self> {
        let connection = Connection::open(directory.join("tokens.sqlite3"))?;
        connection.execute_batch(
            "CREATE TABLE IF NOT EXISTS token_key (
                 month      INTEGER NOT NULL,
                 kind       TEXT NOT NULL,
                 secret_key BLOB NOT NULL,
                 public_key BLOB NOT NULL,
                 PRIMARY KEY (month, kind)
             );
             CREATE TABLE IF NOT EXISTS issued_tokens (
                 email TEXT NOT NULL,
                 month INTEGER NOT NULL,
                 kind  TEXT NOT NULL,
                 count INTEGER NOT NULL,
                 PRIMARY KEY (email, month, kind)
             );
             CREATE TABLE IF NOT EXISTS balance (
                 email  TEXT PRIMARY KEY,
                 tokens INTEGER NOT NULL
             );
             CREATE TABLE IF NOT EXISTS spent (
                 month    INTEGER NOT NULL,
                 message  BLOB NOT NULL,
                 node_id  TEXT NOT NULL,
                 -- Whether the node's earnings for the token were held. Spends
                 -- wait for a recorder to confirm them unless the token has
                 -- no other recorder.
                 credited INTEGER NOT NULL DEFAULT 1,
                 -- Whether the node asked this coordinator itself, as opposed
                 -- to the spend being taken in from another recorder.
                 recorded_here INTEGER NOT NULL DEFAULT 1,
                 PRIMARY KEY (month, message)
             );
             CREATE TABLE IF NOT EXISTS last_seen (
                 only_row INTEGER PRIMARY KEY CHECK (only_row = 0),
                 at       INTEGER NOT NULL
             );",
        )?;
        Ok(TokenIssuer {
            connection: Arc::new(Mutex::new(connection)),
            issuer,
        })
    }

    /// The public key of `month` and `kind` in DER, made the first time it is
    /// asked for.
    pub async fn public_key(&self, month: u64, kind: TokenKind) -> Result<Vec<u8>, IssueError> {
        let connection = self.connection.clone().lock_owned().await;
        // Making a 2048-bit RSA key takes long enough, seconds in a debug
        // build, to stall every other task on the thread, such as the checks
        // that nodes answer, so it runs where blocking is allowed.
        let made = tokio::task::spawn_blocking(move || key_of(&connection, month, kind)).await;
        let (_, public_key) = made.map_err(|error| IssueError::Key(error.to_string()))??;
        Ok(public_key)
    }

    /// The public key of `month` and `kind` in DER if it was made already,
    /// and never makes one. This is how the keys of a month that is over are
    /// read: asking for such a month must not create a key that could sign
    /// tokens nobody can spend.
    pub async fn existing_public_key(
        &self,
        month: u64,
        kind: TokenKind,
    ) -> rusqlite::Result<Option<Vec<u8>>> {
        let connection = self.connection.lock().await;
        existing_public_key_of(&connection, month, kind)
    }

    /// Adds `tokens` to the balance of `email`, for tokens bought or earned.
    pub async fn credit(&self, email: &str, tokens: u64) -> rusqlite::Result<u64> {
        let connection = self.connection.lock().await;
        connection.query_row(
            "INSERT INTO balance (email, tokens) VALUES (?1, ?2)
             ON CONFLICT (email) DO UPDATE SET tokens = tokens + excluded.tokens
             RETURNING tokens",
            params![normalize_email(email), tokens],
            |row| row.get(0),
        )
    }

    /// The paid tokens `email` can still take.
    #[cfg(test)]
    pub async fn balance(&self, email: &str) -> rusqlite::Result<u64> {
        let connection = self.connection.lock().await;
        balance_of(&connection, &normalize_email(email))
    }

    /// Signs `blinded` as tokens of `kind` for `email` in `month`, if the
    /// account has that many left: of its `allowance` for allowance tokens,
    /// of its balance for paid ones. The caller has checked the sign-in.
    pub async fn issue(
        &self,
        email: &str,
        month: u64,
        kind: TokenKind,
        blinded: &[HexBytes],
        allowance: u64,
    ) -> Result<Vec<HexBytes>, IssueError> {
        let mut connection = self.connection.lock().await;
        let email = normalize_email(email);
        let count = blinded.len() as u64;
        // One transaction, so the balance is taken only if the tokens are
        // signed, and the other way round.
        let transaction = connection.transaction()?;
        match kind {
            TokenKind::Allowance => {
                let left =
                    allowance.saturating_sub(issued_count(&transaction, &email, month, kind)?);
                if count > left {
                    return Err(IssueError::OverAllowance { left });
                }
            }
            TokenKind::Paid => {
                let balance = balance_of(&transaction, &email)?;
                if count > balance {
                    return Err(IssueError::OverBalance { balance });
                }
                transaction.execute(
                    "UPDATE balance SET tokens = tokens - ?2 WHERE email = ?1",
                    params![email, count],
                )?;
            }
        }
        let signatures = sign_blinded(&transaction, month, kind, blinded)?;
        transaction.execute(
            "INSERT INTO issued_tokens (email, month, kind, count) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT (email, month, kind) DO UPDATE SET count = count + excluded.count",
            params![email, month, kind.as_str(), count],
        )?;
        transaction.commit()?;
        Ok(signatures)
    }

    /// A paid token of `month` for the coordinator's own use: paying nodes to
    /// keep its audit pieces and the pieces it rebuilt.
    ///
    /// It goes through blinding like any account's token, so it looks the
    /// same to the node; no balance pays for it, since the coordinator is
    /// the one that issues paid tokens. When the node spends it, its value
    /// goes to the node's operator like any other.
    pub async fn mint_own(&self, month: u64) -> Result<Token, IssueError> {
        let connection = self.connection.lock().await;
        let (secret_key, public_key) = key_of(&connection, month, TokenKind::Paid)?;
        let key_error = |error: blind_rsa_signatures::Error| IssueError::Key(error.to_string());
        let secret_key = SecretKeySha384PSSRandomized::from_der(&secret_key).map_err(key_error)?;
        let public_key = PublicKeySha384PSSRandomized::from_der(&public_key).map_err(key_error)?;
        let mut message = [0u8; 32];
        getrandom::fill(&mut message).expect("the operating system's random source works");
        let blinding = public_key
            .blind(&mut DefaultRng, message)
            .map_err(key_error)?;
        let blind_signature = secret_key
            .blind_sign(&blinding.blind_message)
            .map_err(key_error)?;
        let signature = public_key
            .finalize(&blind_signature, &blinding, message)
            .map_err(key_error)?;
        // The randomized variant always sets a randomizer when blinding.
        let randomizer = blinding
            .msg_randomizer
            .ok_or_else(|| IssueError::Key("blinding set no randomizer".into()))?;
        Ok(Token {
            issuer: self.issuer,
            month,
            kind: TokenKind::Paid,
            message,
            randomizer: randomizer.0,
            signature: signature.0,
        })
    }

    /// The accounts that took tokens in the month before `month` but none in
    /// `month`: their data runs out unless they take tokens again.
    pub async fn lapsed_accounts(&self, month: u64) -> rusqlite::Result<Vec<String>> {
        let connection = self.connection.lock().await;
        let mut statement = connection.prepare(
            "SELECT DISTINCT email FROM issued_tokens WHERE month + 1 = ?1
             AND email NOT IN (SELECT email FROM issued_tokens WHERE month = ?1)
             ORDER BY email",
        )?;
        let emails = statement.query_map(params![month], |row| row.get(0))?;
        emails.collect()
    }

    /// Notes that `email` took `count` paid tokens in `month`, without
    /// signing anything; for tests of what follows from issued counts.
    #[cfg(test)]
    pub async fn record_issued(&self, email: &str, month: u64, count: u64) -> rusqlite::Result<()> {
        let connection = self.connection.lock().await;
        connection.execute(
            "INSERT INTO issued_tokens (email, month, kind, count) VALUES (?1, ?2, 'paid', ?3)",
            params![email, month, count],
        )?;
        Ok(())
    }

    /// Spends `token` for the node `node_id` at `current_month`, once.
    ///
    /// With `credit_at_once` the node's earnings are due when it is spent
    /// ([`Spent::Now`]). Without, they wait until a recorder shows that the
    /// node got its majority, since this coordinator saying "spent now" is
    /// only one of the two answers it needs: a node that did not get the
    /// other has not accepted the token and is owed nothing.
    pub async fn spend(
        &self,
        token: &Token,
        node_id: &NodeId,
        current_month: u64,
        credit_at_once: bool,
    ) -> Result<Spent, IssueError> {
        // Only the issuer keeps the spent list of its tokens. Recording
        // another coordinator's token here would let it be spent once at
        // each coordinator.
        if token.issuer != self.issuer {
            return Ok(Spent::Invalid);
        }
        let connection = self.connection.lock().await;
        // A token is valid in its month and the next.
        let is_valid_month = token.month == current_month || token.month + 1 == current_month;
        if !is_valid_month {
            return Ok(Spent::Invalid);
        }
        let (_, public_key) = key_of(&connection, token.month, token.kind)?;
        if !token.is_signed_by(&public_key) {
            return Ok(Spent::Invalid);
        }
        let inserted = connection.execute(
            "INSERT OR IGNORE INTO spent (month, message, node_id, credited)
             VALUES (?1, ?2, ?3, ?4)",
            params![
                token.month,
                token.message,
                node_id.to_string(),
                credit_at_once
            ],
        )?;
        // Tokens of older months can no longer be spent, so neither can
        // their spent list say anything.
        connection.execute(
            "DELETE FROM spent WHERE month + 1 < ?1",
            params![current_month],
        )?;
        if inserted == 1 && credit_at_once {
            return Ok(Spent::Now);
        }
        if inserted == 1 {
            return Ok(Spent::NowAwaitingRecorder);
        }
        let spent_by: String = connection.query_row(
            "SELECT node_id FROM spent WHERE month = ?1 AND message = ?2",
            params![token.month, token.message],
            |row| row.get(0),
        )?;
        if spent_by != node_id.to_string() {
            return Ok(Spent::Before);
        }
        // A node whose answer was lost asks again. Telling it "before" would
        // burn a token that only some of the recorders took. A spend taken in
        // from a recorder has that recorder behind it, so the node's own
        // request is the second answer it needed and credits it. One the
        // node made here earlier has no recorder behind it yet, and asking
        // again shows nothing.
        let credited_now = connection.execute(
            "UPDATE spent SET credited = 1
             WHERE month = ?1 AND message = ?2 AND credited = 0 AND recorded_here = 0",
            params![token.month, token.message],
        )?;
        if credited_now == 1 {
            return Ok(Spent::Now);
        }
        Ok(Spent::Again)
    }

    /// Takes in a spend of `token` by `node_id` that another recorder held
    /// while this coordinator was away, at `current_month`, if `token` is a
    /// valid paid token of this coordinator's.
    ///
    /// The caller has checked the node's signature. The token is checked here
    /// against this coordinator's own month key, never against anything the
    /// recorder said, and a month with no key here is refused instead of
    /// getting one made: no token of it can have been signed. The spend is
    /// kept without credit; [`TokenIssuer::mark_credited`] says when the
    /// caller credits it.
    pub async fn take_in(
        &self,
        token: &Token,
        node_id: &NodeId,
        current_month: u64,
    ) -> Result<TakenIn, IssueError> {
        // Only paid tokens have recorders besides the issuer, and allowance
        // tokens are not worth anything to other nodes.
        if token.issuer != self.issuer || token.kind != TokenKind::Paid {
            return Ok(TakenIn::Invalid);
        }
        let is_valid_month = token.month == current_month || token.month + 1 == current_month;
        if !is_valid_month {
            return Ok(TakenIn::Invalid);
        }
        let connection = self.connection.lock().await;
        let Some(public_key) = existing_public_key_of(&connection, token.month, token.kind)? else {
            return Ok(TakenIn::Invalid);
        };
        if !token.is_signed_by(&public_key) {
            return Ok(TakenIn::Invalid);
        }
        connection.execute(
            "INSERT OR IGNORE INTO spent (month, message, node_id, credited, recorded_here)
             VALUES (?1, ?2, ?3, 0, 0)",
            params![token.month, token.message, node_id.to_string()],
        )?;
        let (spent_by, credited, recorded_here): (String, bool, bool) = connection.query_row(
            "SELECT node_id, credited, recorded_here FROM spent
             WHERE month = ?1 AND message = ?2",
            params![token.month, token.message],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        if spent_by == node_id.to_string() && !credited {
            return Ok(TakenIn::Uncredited { recorded_here });
        }
        Ok(TakenIn::Settled)
    }

    /// Marks the spend by `node_id` of the token with `message` of `month` as
    /// credited, and returns whether it was not yet, which is when the
    /// caller holds the node's earnings. A spend is credited once, however
    /// often this is asked.
    pub async fn mark_credited(
        &self,
        month: u64,
        message: &[u8; 32],
        node_id: &NodeId,
    ) -> rusqlite::Result<bool> {
        let connection = self.connection.lock().await;
        let marked = connection.execute(
            "UPDATE spent SET credited = 1
             WHERE month = ?1 AND message = ?2 AND node_id = ?3 AND credited = 0",
            params![month, message, node_id.to_string()],
        )?;
        Ok(marked == 1)
    }

    /// When this coordinator last noted that it was running, in Unix
    /// seconds, if it ever did.
    pub async fn last_seen(&self) -> rusqlite::Result<Option<u64>> {
        let connection = self.connection.lock().await;
        connection
            .query_row("SELECT at FROM last_seen WHERE only_row = 0", [], |row| {
                row.get(0)
            })
            .optional()
    }

    /// Notes that this coordinator was running at `now`.
    pub async fn note_running(&self, now: u64) -> rusqlite::Result<()> {
        let connection = self.connection.lock().await;
        connection.execute(
            "INSERT INTO last_seen (only_row, at) VALUES (0, ?1)
             ON CONFLICT (only_row) DO UPDATE SET at = excluded.at",
            params![now],
        )?;
        Ok(())
    }
}

/// The public key of `month` and `kind` in DER, if one was made.
fn existing_public_key_of(
    connection: &Connection,
    month: u64,
    kind: TokenKind,
) -> rusqlite::Result<Option<Vec<u8>>> {
    connection
        .query_row(
            "SELECT public_key FROM token_key WHERE month = ?1 AND kind = ?2",
            params![month, kind.as_str()],
            |row| row.get(0),
        )
        .optional()
}

/// How many tokens of `kind` `email` took in `month`.
fn issued_count(
    connection: &Connection,
    email: &str,
    month: u64,
    kind: TokenKind,
) -> rusqlite::Result<u64> {
    Ok(connection
        .query_row(
            "SELECT count FROM issued_tokens WHERE email = ?1 AND month = ?2 AND kind = ?3",
            params![email, month, kind.as_str()],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// The balance of the normalized `email`.
fn balance_of(connection: &Connection, email: &str) -> rusqlite::Result<u64> {
    Ok(connection
        .query_row(
            "SELECT tokens FROM balance WHERE email = ?1",
            params![email],
            |row| row.get(0),
        )
        .optional()?
        .unwrap_or(0))
}

/// The blind signatures on `blinded` with the key of `month` and `kind`.
fn sign_blinded(
    connection: &Connection,
    month: u64,
    kind: TokenKind,
    blinded: &[HexBytes],
) -> Result<Vec<HexBytes>, IssueError> {
    let (secret_key, _) = key_of(connection, month, kind)?;
    let secret_key = SecretKeySha384PSSRandomized::from_der(&secret_key)
        .map_err(|error| IssueError::Key(error.to_string()))?;
    let mut signatures = Vec::with_capacity(blinded.len());
    for message in blinded {
        let signature = secret_key
            .blind_sign(BlindMessage(message.0.clone()))
            .map_err(|_| IssueError::BadBlindMessage)?;
        signatures.push(HexBytes(signature.0));
    }
    Ok(signatures)
}

/// The secret and public key of `month` and `kind` in DER, made if there is
/// none yet.
fn key_of(
    connection: &Connection,
    month: u64,
    kind: TokenKind,
) -> Result<(Vec<u8>, Vec<u8>), IssueError> {
    let held = connection
        .query_row(
            "SELECT secret_key, public_key FROM token_key WHERE month = ?1 AND kind = ?2",
            params![month, kind.as_str()],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional()?;
    if let Some(keys) = held {
        return Ok(keys);
    }
    let key_pair = KeyPairSha384PSSRandomized::generate(&mut DefaultRng, KEY_BITS)
        .map_err(|error| IssueError::Key(error.to_string()))?;
    let secret_key = key_pair
        .sk
        .to_der()
        .map_err(|error| IssueError::Key(error.to_string()))?;
    let public_key = key_pair
        .pk
        .to_der()
        .map_err(|error| IssueError::Key(error.to_string()))?;
    connection.execute(
        "INSERT INTO token_key (month, kind, secret_key, public_key) VALUES (?1, ?2, ?3, ?4)",
        params![month, kind.as_str(), secret_key, public_key],
    )?;
    Ok((secret_key, public_key))
}

#[cfg(test)]
mod tests {
    use super::*;

    const OWN_KEY: CoordinatorKey = CoordinatorKey([1; 32]);

    fn issuer() -> (tempfile::TempDir, TokenIssuer) {
        let directory = tempfile::tempdir().unwrap();
        let issuer = TokenIssuer::open(directory.path(), OWN_KEY).unwrap();
        (directory, issuer)
    }

    fn node(byte: u8) -> NodeId {
        NodeId::of(&[byte; 32])
    }

    /// What spending `token` in month 7 for the node made of `byte` came to,
    /// for a token whose earnings are due at once.
    async fn spend(issuer: &TokenIssuer, token: &Token, byte: u8) -> Spent {
        issuer.spend(token, &node(byte), 7, true).await.unwrap()
    }

    /// Whether marking the spend of `token` by `node_id` credited was news.
    async fn mark_credited(issuer: &TokenIssuer, token: &Token, node_id: NodeId) -> bool {
        issuer
            .mark_credited(token.month, &token.message, &node_id)
            .await
            .unwrap()
    }

    #[tokio::test]
    async fn own_tokens_name_this_coordinator_and_spend_once() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();

        assert_eq!(token.issuer, OWN_KEY);
        assert_eq!(spend(&issuer, &token, 1).await, Spent::Now);
        assert_eq!(spend(&issuer, &token, 2).await, Spent::Before);
    }

    #[tokio::test]
    async fn the_node_that_spent_a_token_may_ask_again_without_spending_it_twice() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();

        spend(&issuer, &token, 1).await;

        assert_eq!(spend(&issuer, &token, 1).await, Spent::Again);
        // Another node still finds it spent, whichever asked first.
        assert_eq!(spend(&issuer, &token, 2).await, Spent::Before);
    }

    #[tokio::test]
    async fn tokens_naming_another_issuer_are_not_spent_here() {
        let (_directory, issuer) = issuer();
        let mut token = issuer.mint_own(7).await.unwrap();
        token.issuer = CoordinatorKey([2; 32]);

        assert_eq!(spend(&issuer, &token, 1).await, Spent::Invalid);
    }

    #[tokio::test]
    async fn a_spend_waiting_for_a_recorder_is_credited_once_one_confirms_it() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();

        let first = issuer.spend(&token, &node(1), 7, false).await.unwrap();
        // Asking again, even often, confirms nothing: no recorder is behind
        // the node's request.
        let again = issuer.spend(&token, &node(1), 7, false).await.unwrap();
        let by_another = issuer.spend(&token, &node(2), 7, false).await.unwrap();
        // A recorder handing over the same spend is what confirms it.
        let found = issuer.take_in(&token, &node(1), 7).await.unwrap();

        assert_eq!(first, Spent::NowAwaitingRecorder);
        assert_eq!(again, Spent::Again);
        assert_eq!(by_another, Spent::Before);
        assert_eq!(
            found,
            TakenIn::Uncredited {
                recorded_here: true
            }
        );
        assert!(mark_credited(&issuer, &token, node(1)).await);
        assert!(!mark_credited(&issuer, &token, node(1)).await);
    }

    #[tokio::test]
    async fn a_spend_taken_in_wins_the_token_and_is_credited_once() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();

        let taken = issuer.take_in(&token, &node(1), 7).await.unwrap();
        let taken_again = issuer.take_in(&token, &node(1), 7).await.unwrap();
        // Another node finds the token spent, and is not credited for it.
        let spent_by_another = spend(&issuer, &token, 2).await;
        let other_taken_in = issuer.take_in(&token, &node(2), 7).await.unwrap();

        assert_eq!(
            taken,
            TakenIn::Uncredited {
                recorded_here: false
            }
        );
        assert_eq!(
            taken_again,
            TakenIn::Uncredited {
                recorded_here: false
            }
        );
        assert_eq!(spent_by_another, Spent::Before);
        assert_eq!(other_taken_in, TakenIn::Settled);
        // The first to credit it is the one that holds the earnings.
        assert!(mark_credited(&issuer, &token, node(1)).await);
        assert!(!mark_credited(&issuer, &token, node(1)).await);
        assert!(!mark_credited(&issuer, &token, node(2)).await);
        assert_eq!(
            issuer.take_in(&token, &node(1), 7).await.unwrap(),
            TakenIn::Settled
        );
    }

    #[tokio::test]
    async fn a_node_asking_for_itself_credits_a_spend_that_was_taken_in() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();
        issuer.take_in(&token, &node(1), 7).await.unwrap();

        // Even when the token would wait for a recorder: one handed it over.
        let first = issuer.spend(&token, &node(1), 7, false).await.unwrap();
        let second = issuer.spend(&token, &node(1), 7, false).await.unwrap();

        assert_eq!(first, Spent::Now);
        assert_eq!(second, Spent::Again);
        assert!(!mark_credited(&issuer, &token, node(1)).await);
    }

    #[tokio::test]
    async fn a_spend_made_here_is_not_taken_in_for_credit_again() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();
        spend(&issuer, &token, 1).await;

        let taken = issuer.take_in(&token, &node(1), 7).await.unwrap();

        assert_eq!(taken, TakenIn::Settled);
        assert!(!mark_credited(&issuer, &token, node(1)).await);
    }

    #[tokio::test]
    async fn spends_of_tokens_that_are_not_valid_here_are_not_taken_in() {
        let (_directory, issuer) = issuer();
        let token = issuer.mint_own(7).await.unwrap();
        let mut altered_signature = token.clone();
        altered_signature.signature[0] ^= 1;
        let mut other_issuer = token.clone();
        other_issuer.issuer = CoordinatorKey([2; 32]);
        let mut allowance = token.clone();
        allowance.kind = TokenKind::Allowance;
        let mut other_message = token.clone();
        other_message.message[0] ^= 1;
        let mut month_without_key = token.clone();
        month_without_key.month = 8;

        for invalid in [
            &altered_signature,
            &other_issuer,
            &allowance,
            &other_message,
            &month_without_key,
        ] {
            let taken = issuer.take_in(invalid, &node(1), 8).await.unwrap();
            assert_eq!(taken, TakenIn::Invalid);
        }
        // Month 7's tokens are over once month 9 begins.
        assert_eq!(
            issuer.take_in(&token, &node(1), 9).await.unwrap(),
            TakenIn::Invalid
        );
        // None of them is in the spent list, and no key was made for a
        // month that had none.
        assert_eq!(spend(&issuer, &token, 2).await, Spent::Now);
        let key = issuer.existing_public_key(8, TokenKind::Paid).await;
        assert_eq!(key.unwrap(), None);
    }

    #[tokio::test]
    async fn the_time_it_was_last_running_is_kept() {
        let (_directory, issuer) = issuer();
        assert_eq!(issuer.last_seen().await.unwrap(), None);

        issuer.note_running(100).await.unwrap();
        issuer.note_running(250).await.unwrap();

        assert_eq!(issuer.last_seen().await.unwrap(), Some(250));
    }

    #[tokio::test]
    async fn reading_an_existing_key_never_makes_one() {
        let (_directory, issuer) = issuer();

        let before = issuer.existing_public_key(7, TokenKind::Paid).await;
        let made = issuer.public_key(7, TokenKind::Paid).await.unwrap();
        let after = issuer.existing_public_key(7, TokenKind::Paid).await;

        assert_eq!(before.unwrap(), None);
        assert_eq!(after.unwrap(), Some(made));
        // Allowance has no key of this month, though paid does.
        let other_kind = issuer.existing_public_key(7, TokenKind::Allowance).await;
        assert_eq!(other_kind.unwrap(), None);
    }

    #[tokio::test]
    async fn paid_tokens_come_out_of_the_balance() {
        let (_directory, issuer) = issuer();
        assert_eq!(issuer.credit("Ana@Example.org", 3).await.unwrap(), 3);
        // Not valid blinded messages, but the balance is checked first.
        let four = vec![HexBytes(vec![1]); 4];

        let result = issuer
            .issue("ana@example.org", 1, TokenKind::Paid, &four, 0)
            .await;

        assert!(matches!(
            result,
            Err(IssueError::OverBalance { balance: 3 })
        ));
        assert_eq!(issuer.balance("ana@example.org").await.unwrap(), 3);
    }

    #[tokio::test]
    async fn a_refused_signature_takes_nothing_from_the_balance() {
        let (_directory, issuer) = issuer();
        issuer.credit("ana@example.org", 3).await.unwrap();
        let not_blinded = vec![HexBytes(vec![1])];

        let result = issuer
            .issue("ana@example.org", 1, TokenKind::Paid, &not_blinded, 0)
            .await;

        assert!(matches!(result, Err(IssueError::BadBlindMessage)));
        assert_eq!(issuer.balance("ana@example.org").await.unwrap(), 3);
    }
}
