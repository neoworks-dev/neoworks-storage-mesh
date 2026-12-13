//! Taking an account's tokens out of a coordinator that announced it leaves.
//!
//! A balance is kept at the coordinator that sold the tokens, so it goes when
//! the coordinator does. Before the majority removes a coordinator it
//! announces a date in the coordinator list ([`CoordinatorList::leaving`]).
//! From then on an account with a balance there takes it out as paid tokens
//! into its wallet ([`rescue_into_wallet`]); tokens already taken don't
//! depend on the coordinator they came from.
//!
//! When to take is a trade between two losses. A token is valid in its month
//! and the next ([`mesh_core::tokens::month_of`]), so tokens taken long
//! before the date would expire before they are used, and a balance left
//! until after it is gone. Accounts therefore take in the last
//! [`RESCUE_WINDOW_SECONDS`] before the date and are told about the
//! announcement from the day they see it. Running [`rescue_into_wallet`]
//! daily (`mesh rescue-tokens` from a timer) tries again after a coordinator
//! that was unreachable, and takes tokens bought there since. Nothing is
//! attempted once the date has passed.

use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::tokens::{MAX_ISSUE_PER_REQUEST, Token, TokenKind};

use crate::index::{Index, IndexError, Session};
use crate::node_client::NodeClient;
use crate::sign_in::{SignInError, auth_key};
use crate::tokens::{TokenError, balance, get_tokens};

/// How long before a coordinator leaves its balances are taken: two weeks, so
/// that devices running daily try fourteen times, while tokens taken then
/// are valid for 30 days at least.
pub const RESCUE_WINDOW_SECONDS: u64 = 14 * 24 * 60 * 60;

/// Why tokens could not be taken out of a leaving coordinator.
#[derive(Debug, thiserror::Error)]
pub enum RescueError {
    #[error("signing in at the leaving coordinator: {0}")]
    SignIn(#[from] SignInError),
    #[error("asking the leaving coordinator for tokens: {0}")]
    Tokens(#[from] TokenError),
}

/// What became of the balance at one leaving coordinator.
#[derive(Debug)]
pub enum RescueOutcome {
    /// The date has passed. Nothing was attempted.
    AlreadyLeft,
    /// The date is further off than [`RESCUE_WINDOW_SECONDS`]. The account
    /// holds `balance` tokens there, and nothing was taken yet.
    TooEarly { balance: u64 },
    /// All of the balance was taken.
    Taken { tokens: Vec<Token> },
    /// Taking stopped on `error`. `taken` are the tokens that came out
    /// before, and `left` is how many remain at the coordinator, or `None`
    /// when the balance could not be read. The next run tries again.
    Failed {
        taken: Vec<Token>,
        left: Option<u64>,
        error: RescueError,
    },
}

/// A leaving coordinator, when it leaves, and what became of the account's
/// balance there.
#[derive(Debug)]
pub struct Rescue {
    pub coordinator: ListedCoordinator,
    /// When the coordinator leaves, in Unix seconds.
    pub leaves_at: u64,
    pub outcome: RescueOutcome,
}

impl Rescue {
    /// The tokens this rescue took, which belong in the wallet whether or not
    /// it went all the way.
    pub fn taken(&self) -> &[Token] {
        match &self.outcome {
            RescueOutcome::Taken { tokens } => tokens,
            RescueOutcome::Failed { taken, .. } => taken,
            RescueOutcome::AlreadyLeft | RescueOutcome::TooEarly { .. } => &[],
        }
    }
}

/// Takes the balance of the account `email` out of every coordinator on
/// `coordinators` that announced it leaves, as of `now` in Unix seconds, and
/// returns the paid tokens in each [`Rescue`]. Coordinators that did not
/// announce anything are not asked for anything.
pub async fn rescue_balances(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    email: &str,
    password: &str,
    now: u64,
) -> Vec<Rescue> {
    let mut rescues = Vec::new();
    for (coordinator, leaves_at) in coordinators.leaving() {
        let outcome = rescue_from(
            client,
            coordinators,
            coordinator,
            leaves_at,
            email,
            password,
            now,
        )
        .await;
        rescues.push(Rescue {
            coordinator: coordinator.clone(),
            leaves_at,
            outcome,
        });
    }
    rescues
}

/// [`rescue_balances`] and then the wallet in `index`: every token taken goes
/// in, including those a rescue took before it failed, and the index is
/// saved. The rescues say what was taken and what is left.
pub async fn rescue_into_wallet(
    index: &mut Index,
    session: &Session<'_>,
    coordinators: &CoordinatorList,
    email: &str,
    password: &str,
    now: u64,
) -> Result<Vec<Rescue>, IndexError> {
    let rescues = rescue_balances(session.client, coordinators, email, password, now).await;
    let taken: Vec<Token> = rescues
        .iter()
        .flat_map(|rescue| rescue.taken().iter().cloned())
        .collect();
    if taken.is_empty() {
        return Ok(rescues);
    }
    // Pulled first so that the tokens go into the newest index another
    // device may have saved since.
    index.pull(session).await?;
    index.add_tokens(session, &taken).await?;
    Ok(rescues)
}

/// What becomes of the balance at `coordinator`, which leaves at `leaves_at`.
async fn rescue_from(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    coordinator: &ListedCoordinator,
    leaves_at: u64,
    email: &str,
    password: &str,
    now: u64,
) -> RescueOutcome {
    if now >= leaves_at {
        return RescueOutcome::AlreadyLeft;
    }
    let url = &coordinator.url;
    let (auth_key, balance) = match read_balance(client, url, email, password).await {
        Ok(read) => read,
        Err(error) => {
            return RescueOutcome::Failed {
                taken: Vec::new(),
                left: None,
                error,
            };
        }
    };
    if leaves_at - now > RESCUE_WINDOW_SECONDS {
        return RescueOutcome::TooEarly { balance };
    }
    take_all(client, coordinators, url, email, auth_key, balance).await
}

/// The account's auth key at `coordinator`, which its salt makes different
/// from one coordinator to the next, and the balance it proves.
async fn read_balance(
    client: &NodeClient,
    coordinator: &str,
    email: &str,
    password: &str,
) -> Result<([u8; 32], u64), RescueError> {
    let auth_key = auth_key(client, coordinator, email, password).await?;
    let balance = balance(client, coordinator, email, auth_key).await?;
    Ok((auth_key, balance))
}

/// Takes `balance` paid tokens from `coordinator`, in as many requests as
/// the most it issues at once requires.
async fn take_all(
    client: &NodeClient,
    coordinators: &CoordinatorList,
    coordinator: &str,
    email: &str,
    auth_key: [u8; 32],
    balance: u64,
) -> RescueOutcome {
    let mut taken: Vec<Token> = Vec::new();
    while (taken.len() as u64) < balance {
        let left = balance - taken.len() as u64;
        let count = left.min(MAX_ISSUE_PER_REQUEST as u64) as usize;
        let batch = get_tokens(
            client,
            coordinator,
            coordinators,
            email,
            auth_key,
            TokenKind::Paid,
            count,
        )
        .await;
        match batch {
            Ok(tokens) => taken.extend(tokens),
            Err(error) => {
                return RescueOutcome::Failed {
                    taken,
                    left: Some(left),
                    error: error.into(),
                };
            }
        }
    }
    RescueOutcome::Taken { tokens: taken }
}
