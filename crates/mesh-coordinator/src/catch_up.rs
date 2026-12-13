//! A coordinator taking in the spends other coordinators recorded of its
//! tokens that it missed: those of the time it was offline first, then, while
//! it runs, any its own request failed to get.
//!
//! A paid token's spend is recorded at its issuer and at two other
//! coordinators ([`mesh_core::tokens::spend_recorders`]), and a node takes the
//! token once two of the three say it was spent just now. While the issuer is
//! offline the other two settle it between them, so on its return the issuer
//! does not have those tokens in its spent list. It asks the other
//! coordinators for what they recorded since it was last seen running
//! ([`mesh_core::tokens::RecordedSpendsQuery`]), checks every spend again
//! itself, and only then answers new spends of paid tokens: until it has, it
//! could say "spent now" for a token another node spent while it was away.
//!
//! Nothing a recorder says is taken on trust. For each spend this coordinator
//! checks the node's signature, that the recorder is one of the token's
//! recorders, and, against its own month key, the token's signature and
//! month ([`crate::token_issuer::TokenIssuer::take_in`]). A recorder can
//! therefore leave spends out, but not add ones nodes did not make.
//!
//! # When it is safe to start answering
//!
//! A spend a node got a majority for while the issuer was away was recorded
//! at both of the token's other recorders, so reading either of them shows
//! it. Each token has a different pair of other recorders, so the issuer can
//! be sure to have seen every such spend once it has read from all the other
//! coordinators but one. With fewer answers it keeps asking those that did
//! not answer, every `catch_up_retry`, and goes on refusing paid spends;
//! nodes treat that like any coordinator that is down, and the other two
//! recorders still carry the token. This is the same limit as "a second
//! coordinator down stops that issuer's tokens", not a new one. Allowance
//! tokens are recorded nowhere else, so their spends are never held up.
//!
//! # Reading again while running
//!
//! Once the gate is open the coordinator goes on reading the others every
//! `publish_interval`, without the gate: it already answers, and the read only
//! brings in spends it missed and confirms earnings. A node's request can fail
//! to reach the issuer while the two other recorders take it, and without this
//! that node's operator would never be credited for a token the node accepted.
//! Each pass reads a recorder from the start of the last pass that read it
//! completely, less the allowed clock difference between coordinators, so a
//! recorder that was down is read from where it was last read. A pass reads at
//! most `catch_up_max_pages` pages from a recorder; a recorder that answers
//! with more, such as one repeating valid spends, counts as not having
//! answered, so it cannot keep this coordinator reading for ever.
//!
//! # Earnings
//!
//! A node's operator earns a token's value once it is spent at the node
//! ([`crate::earnings`]), and only if the node accepted it: when a majority of
//! the token's recorders said "spent now" to the node. A recorder showing it
//! holds the node's request is how this coordinator learns the node got that
//! far, so earnings wait for it, in two cases.
//!
//! - A spend the node made here, which says "spent now" itself and so needs
//!   just one other recorder to hold it. A recorder that could not be asked
//!   proves nothing and is read again in a later pass. A spend nobody else
//!   holds is not credited: the node has not accepted the token. If the node
//!   later gets its majority, the recorder's record is what credits it, and
//!   the delay is at most one pass.
//! - A spend taken in, which this coordinator never answered, needs the node's
//!   whole majority among the recorders: those that hold the spend, together
//!   with those that could not be asked, must be a majority of the token's
//!   recorders. Recorders that could not be asked count as holding it because
//!   a later pass would find only the recorders it reads then, never all of
//!   them together, so waiting could not settle it. A spend held by one
//!   recorder while another that was asked lacks it was not accepted. If that
//!   node asks this coordinator itself later, with the recorder behind it,
//!   that request credits it ([`crate::token_issuer::Spent::Now`]).
//!
//! Each spend is credited once, whichever of these gets there first.
//!
//! The coordinator notes that it is running once a minute, and the next
//! start asks for spends since the last note, minus the allowed clock
//! difference between coordinators. A start with no note asks for every
//! spend of a month whose tokens can still be spent.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use mesh_core::NodeId;
use mesh_core::node_list::{CoordinatorKey, CoordinatorList, ListedCoordinator};
use mesh_core::signed::{Signed, SigningKey};
use mesh_core::tokens::{
    MICROTOKENS_PER_TOKEN, MONTH_SECONDS, OTHER_RECORDERS, RECORDED_SPENDS_ROUTE, RecordedSpends,
    RecordedSpendsQuery, SpendRequest, is_signed_by_named_node, majority_of, month_of,
    spend_recorders,
};
use reqwest::StatusCode;

use crate::clock::unix_now;
use crate::earnings::Earnings;
use crate::settings::CoordinatorSettings;
use crate::token_issuer::{IssueError, TakenIn, TokenIssuer};

/// How often the coordinator notes that it is running, which bounds how much
/// of the time before a crash the next start asks for twice.
const RUNNING_NOTE_INTERVAL: Duration = Duration::from_secs(60);

/// Whether this coordinator has taken in the spends recorded while it was
/// away, so that it may answer new spends of paid tokens.
pub struct CatchUpGate {
    is_open: AtomicBool,
}

impl CatchUpGate {
    fn new(is_open: bool) -> Self {
        CatchUpGate {
            is_open: AtomicBool::new(is_open),
        }
    }

    /// Whether the catch-up is done.
    pub fn is_open(&self) -> bool {
        self.is_open.load(Ordering::Acquire)
    }

    fn open(&self) {
        self.is_open.store(true, Ordering::Release);
    }
}

/// What taking in a recorder's spends can fail on.
#[derive(Debug, thiserror::Error)]
enum CatchUpError {
    #[error("asking: {0}")]
    Request(#[from] reqwest::Error),
    #[error("refused with {0}")]
    Refused(StatusCode),
    #[error("an answer that is not a page of spends: {0}")]
    Unreadable(#[from] serde_json::Error),
    #[error("a page that does not continue where the last ended")]
    NoProgress,
    #[error("more pages than one pass reads")]
    TooManyPages,
    #[error("checking a spend: {0}")]
    Local(#[from] IssueError),
}

/// The time to ask a recorder for spends from, when everything before `time`
/// was read: `time` less `clock_difference`, since recorders date spends by
/// their own clocks. Never before the oldest month whose tokens can still be
/// spent at `now`, which is as far back as any recorder keeps spends.
fn not_before(time: u64, clock_difference: Duration, now: u64) -> u64 {
    let oldest_valid = month_of(now).saturating_sub(1) * MONTH_SECONDS;
    time.saturating_sub(clock_difference.as_secs())
        .max(oldest_valid)
}

/// What a coordinator needs to catch up.
pub struct CatchUp {
    http: reqwest::Client,
    key: SigningKey,
    tokens: Arc<TokenIssuer>,
    earnings: Arc<Earnings>,
    /// The list this coordinator was started with, which says who records
    /// which token.
    coordinators: Option<Arc<CoordinatorList>>,
    /// The listed coordinators other than this one; none when there is no
    /// list or this coordinator is not on it, and then nothing was recorded
    /// elsewhere.
    others: Vec<ListedCoordinator>,
    gate: Arc<CatchUpGate>,
}

/// The spends handed over so far that wait for earnings, and who handed them
/// over.
#[derive(Default)]
struct Gathered {
    /// Coordinators that handed over everything they had.
    answered: Vec<CoordinatorKey>,
    /// By month and message of the token.
    uncredited: HashMap<(u64, [u8; 32]), Held>,
}

/// A spend in the spent list without credit, and the recorders that hold it.
struct Held {
    node_id: NodeId,
    /// Whether the node asked this coordinator itself, which said "spent now".
    recorded_here: bool,
    /// How many coordinators record the token, this one included.
    recorder_count: usize,
    /// The recorders of the token other than this coordinator.
    other_recorders: Vec<CoordinatorKey>,
    /// Those of them that handed this spend over.
    holders: Vec<CoordinatorKey>,
}

impl Gathered {
    /// Whether the node may be taken to have got its majority of `held`'s
    /// recorders, so that its operator is credited.
    fn is_confirmed(&self, held: &Held) -> bool {
        let majority = majority_of(held.recorder_count);
        // This coordinator's own "spent now" is one of the majority, and the
        // recorders that hold the spend are the rest. A recorder that was not
        // asked is not counted: it will be read again, and one holder is all
        // that is needed.
        if held.recorded_here {
            return held.holders.len() + 1 >= majority;
        }
        // This coordinator did not answer the node, so the whole majority
        // must be among the others. Those that could not be asked count, since
        // no later pass reads all of them together to settle it.
        let not_asked = held
            .other_recorders
            .iter()
            .filter(|recorder| !self.answered.contains(recorder))
            .count();
        held.holders.len() + not_asked >= majority
    }
}

impl CatchUp {
    /// Prepares the catch-up of the coordinator with `key`, which keeps its
    /// spent list in `tokens` and holds earnings in `earnings`. Without other
    /// coordinators on `coordinators` there is nothing to catch up on, and the
    /// gate starts open.
    pub fn new(
        http: reqwest::Client,
        key: SigningKey,
        tokens: Arc<TokenIssuer>,
        earnings: Arc<Earnings>,
        coordinators: Option<Arc<CoordinatorList>>,
    ) -> Self {
        let own_key = CoordinatorKey(key.verifying_key().to_bytes());
        let others: Vec<ListedCoordinator> = match &coordinators {
            Some(list) if list.contains(&own_key) => list
                .coordinators
                .iter()
                .filter(|coordinator| coordinator.key != own_key)
                .cloned()
                .collect(),
            _ => Vec::new(),
        };
        let gate = Arc::new(CatchUpGate::new(others.is_empty()));
        CatchUp {
            http,
            key,
            tokens,
            earnings,
            coordinators,
            others,
            gate,
        }
    }

    /// The gate that opens when the catch-up is done.
    pub fn gate(&self) -> Arc<CatchUpGate> {
        self.gate.clone()
    }

    /// Takes in what the other coordinators recorded, opens the gate, and
    /// then reads them again every `publish_interval` while noting that this
    /// coordinator is running, forever.
    pub async fn run_forever(self, settings: CoordinatorSettings) {
        let started = unix_now();
        let since = self.start_of_gap(settings.max_record_age, started).await;
        let gathered = self.gather(since, &settings).await;
        self.credit_confirmed(&gathered, started).await;
        self.gate.open();
        // A recorder that answered was read from `since` on, after `started`,
        // so the next read of it starts from there. One that did not is read
        // from `since` again.
        let mut next_since = HashMap::new();
        for recorder in &self.others {
            let read_up_to = if gathered.answered.contains(&recorder.key) {
                not_before(started, settings.max_record_age, started)
            } else {
                since
            };
            next_since.insert(recorder.key, read_up_to);
        }
        tokio::join!(
            self.note_running_forever(),
            self.read_again_forever(next_since, &settings)
        );
    }

    /// Notes that this coordinator is running, once every
    /// [`RUNNING_NOTE_INTERVAL`].
    async fn note_running_forever(&self) {
        loop {
            if let Err(error) = self.tokens.note_running(unix_now()).await {
                eprintln!("catching up: noting the time: {error}");
            }
            tokio::time::sleep(RUNNING_NOTE_INTERVAL).await;
        }
    }

    /// Reads the other coordinators again every `publish_interval`, each from
    /// the time in `next_since`.
    async fn read_again_forever(
        &self,
        mut next_since: HashMap<CoordinatorKey, u64>,
        settings: &CoordinatorSettings,
    ) {
        loop {
            tokio::time::sleep(settings.publish_interval).await;
            let started = unix_now();
            let gathered = self.read_once(&mut next_since, started, settings).await;
            self.credit_confirmed(&gathered, started).await;
        }
    }

    /// One pass: reads every other coordinator once, each from its time in
    /// `next_since`, and moves the time of every one that was read completely
    /// up to `started`, less the clock difference. One that could not be read
    /// keeps its time, so the next pass reads what it missed.
    async fn read_once(
        &self,
        next_since: &mut HashMap<CoordinatorKey, u64>,
        started: u64,
        settings: &CoordinatorSettings,
    ) -> Gathered {
        let mut gathered = Gathered::default();
        for recorder in &self.others {
            let since = next_since.get(&recorder.key).copied().unwrap_or_default();
            let taken = self
                .take_in_from(recorder, since, settings.catch_up_max_pages, &mut gathered)
                .await;
            if let Err(error) = taken {
                eprintln!("catching up: {}: {error}", recorder.url);
                continue;
            }
            gathered.answered.push(recorder.key);
            next_since.insert(
                recorder.key,
                not_before(started, settings.max_record_age, started),
            );
        }
        gathered
    }

    /// The time from which recorders are asked for spends at start: when this
    /// coordinator was last running, less `clock_difference`, since the
    /// recorders date spends by their own clocks. Never before the oldest
    /// month whose tokens can still be spent, which is as far back as any
    /// recorder keeps spends.
    async fn start_of_gap(&self, clock_difference: Duration, now: u64) -> u64 {
        let last_seen = match self.tokens.last_seen().await {
            Ok(last_seen) => last_seen,
            Err(error) => {
                // Asking for more than needed costs time, not correctness.
                eprintln!("catching up: reading when this coordinator last ran: {error}");
                None
            }
        };
        // Never run: the oldest time there is.
        let Some(last_seen) = last_seen else {
            return not_before(0, clock_difference, now);
        };
        not_before(last_seen, clock_difference, now)
    }

    /// Asks the other coordinators for their spends since `since` until
    /// enough of them answered to be sure of having seen every spend a node
    /// got a majority for.
    async fn gather(&self, since: u64, settings: &CoordinatorSettings) -> Gathered {
        // Reading all the others but `OTHER_RECORDERS - 1` shows at least
        // one of every token's two other recorders.
        let needed = self.others.len().saturating_sub(OTHER_RECORDERS - 1);
        let mut gathered = Gathered::default();
        loop {
            for recorder in &self.others {
                if gathered.answered.contains(&recorder.key) {
                    continue;
                }
                let taken = self
                    .take_in_from(recorder, since, settings.catch_up_max_pages, &mut gathered)
                    .await;
                match taken {
                    Ok(()) => gathered.answered.push(recorder.key),
                    Err(error) => eprintln!("catching up: {}: {error}", recorder.url),
                }
            }
            if gathered.answered.len() >= needed {
                return gathered;
            }
            eprintln!(
                "catching up: {} of the {needed} coordinators needed have answered",
                gathered.answered.len()
            );
            tokio::time::sleep(settings.catch_up_retry).await;
        }
    }

    /// Reads the pages `recorder` has since `since`, at most `max_pages` of
    /// them, and takes in their spends.
    async fn take_in_from(
        &self,
        recorder: &ListedCoordinator,
        since: u64,
        max_pages: usize,
        gathered: &mut Gathered,
    ) -> Result<(), CatchUpError> {
        let mut after = 0;
        for _ in 0..max_pages {
            let page = self.fetch_page(recorder, since, after).await?;
            for request in &page.spends {
                self.take_in_spend(&recorder.key, request, gathered).await?;
            }
            let Some(next) = page.next else {
                return Ok(());
            };
            // A recorder that never moves on would keep this coordinator
            // asking for ever.
            if next <= after || page.spends.is_empty() {
                return Err(CatchUpError::NoProgress);
            }
            after = next;
        }
        // Pages that do move on can still go on for ever, such as a recorder
        // repeating valid spends, and each page costs this coordinator a
        // request and the checks of up to 500 spends.
        Err(CatchUpError::TooManyPages)
    }

    /// One page of the spends `recorder` holds of this coordinator's tokens.
    async fn fetch_page(
        &self,
        recorder: &ListedCoordinator,
        since: u64,
        after: u64,
    ) -> Result<RecordedSpends, CatchUpError> {
        let query = RecordedSpendsQuery {
            recorder: recorder.key,
            since,
            after,
            signed_at: unix_now(),
        };
        let url = format!(
            "{}{RECORDED_SPENDS_ROUTE}",
            recorder.url.trim_end_matches('/')
        );
        // A query is plain integers and bytes, which always serialize.
        let body = serde_json::to_vec(&Signed::sign(&self.key, query))
            .expect("a recorded spends query serializes");
        let response = self
            .http
            .post(url)
            .header("content-type", "application/json")
            .body(body)
            .send()
            .await?;
        if !response.status().is_success() {
            return Err(CatchUpError::Refused(response.status()));
        }
        let answer = response.bytes().await?;
        Ok(serde_json::from_slice(&answer)?)
    }

    /// Checks one spend `recorder` handed over and, if it holds, puts it in
    /// the spent list and notes who holds it.
    async fn take_in_spend(
        &self,
        recorder: &CoordinatorKey,
        request: &Signed<SpendRequest>,
        gathered: &mut Gathered,
    ) -> Result<(), IssueError> {
        // Without the node's signature, a recorder could put any node's id on
        // a token it saw.
        if !is_signed_by_named_node(request) {
            return Ok(());
        }
        let SpendRequest { node_id, token } = &request.body;
        let Some(list) = &self.coordinators else {
            return Ok(());
        };
        let recorders = spend_recorders(token, list);
        let other_recorders: Vec<CoordinatorKey> = recorders
            .iter()
            .skip(1)
            .map(|coordinator| coordinator.key)
            .collect();
        // A coordinator that is not one of the token's recorders has no
        // business holding its spend, and nothing it says about who spent
        // first means anything.
        if !other_recorders.contains(recorder) {
            return Ok(());
        }
        let taken = self
            .tokens
            .take_in(token, node_id, month_of(unix_now()))
            .await?;
        let TakenIn::Uncredited { recorded_here } = taken else {
            return Ok(());
        };
        let held = gathered
            .uncredited
            .entry((token.month, token.message))
            .or_insert_with(|| Held {
                node_id: *node_id,
                recorded_here,
                recorder_count: recorders.len(),
                other_recorders,
                holders: Vec::new(),
            });
        if !held.holders.contains(recorder) {
            held.holders.push(*recorder);
        }
        Ok(())
    }

    /// Holds the earnings of every spend taken in that the recorders
    /// confirm, once each.
    async fn credit_confirmed(&self, gathered: &Gathered, now: u64) {
        for (&(month, message), held) in &gathered.uncredited {
            if !gathered.is_confirmed(held) {
                continue;
            }
            let credited = self
                .tokens
                .mark_credited(month, &message, &held.node_id)
                .await;
            match credited {
                // Another request credited it between.
                Ok(false) => continue,
                Ok(true) => {}
                Err(error) => {
                    eprintln!("catching up: marking a spend credited: {error}");
                    continue;
                }
            }
            let held_earnings = self
                .earnings
                .hold(
                    &held.node_id,
                    MICROTOKENS_PER_TOKEN,
                    now,
                    now + MONTH_SECONDS,
                )
                .await;
            // The token is spent either way; failing here only loses the
            // operator's share, so it is logged, as when a node spends here.
            if let Err(error) = held_earnings {
                eprintln!(
                    "earnings: holding a token for node {}: {error}",
                    held.node_id
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

    use mesh_core::tokens::Token;
    use tempfile::TempDir;

    use super::*;
    use crate::token_issuer::Spent;

    const FIRST_RECORDER: CoordinatorKey = CoordinatorKey([2; 32]);
    const SECOND_RECORDER: CoordinatorKey = CoordinatorKey([3; 32]);

    /// A coordinator on a list of three, whose other two are the recorders of
    /// every token it issues.
    struct Returning {
        _directory: TempDir,
        catch_up: CatchUp,
        tokens: Arc<TokenIssuer>,
        earnings: Arc<Earnings>,
    }

    /// A URL nothing listens on.
    const NO_ONE_THERE: &str = "http://127.0.0.1:1";

    fn listed(key: CoordinatorKey) -> ListedCoordinator {
        listed_at(key, NO_ONE_THERE)
    }

    fn listed_at(key: CoordinatorKey, url: &str) -> ListedCoordinator {
        ListedCoordinator {
            key,
            url: url.into(),
        }
    }

    fn returning() -> Returning {
        returning_at(NO_ONE_THERE, NO_ONE_THERE)
    }

    /// Like [`returning`], with the recorders at the given URLs.
    fn returning_at(first_recorder_url: &str, second_recorder_url: &str) -> Returning {
        let directory = tempfile::tempdir().unwrap();
        let key = SigningKey::from_bytes(&[1; 32]);
        let own_key = CoordinatorKey(key.verifying_key().to_bytes());
        let list = CoordinatorList {
            version: 1,
            coordinators: vec![
                listed(own_key),
                listed_at(FIRST_RECORDER, first_recorder_url),
                listed_at(SECOND_RECORDER, second_recorder_url),
            ],
        };
        let tokens = Arc::new(TokenIssuer::open(directory.path(), own_key).unwrap());
        let earnings = Arc::new(Earnings::open(directory.path()).unwrap());
        let catch_up = CatchUp::new(
            reqwest::Client::new(),
            key,
            tokens.clone(),
            earnings.clone(),
            Some(Arc::new(list)),
        );
        Returning {
            _directory: directory,
            catch_up,
            tokens,
            earnings,
        }
    }

    fn node_key(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn node(seed: u8) -> NodeId {
        NodeId::of(&node_key(seed).verifying_key().to_bytes())
    }

    fn spend_by(seed: u8, token: &Token) -> Signed<SpendRequest> {
        let body = SpendRequest {
            node_id: node(seed),
            token: token.clone(),
        };
        Signed::sign(&node_key(seed), body)
    }

    /// How much `node_id` has earned, in millionths of a token, once
    /// everything held for it is due.
    async fn earned(returning: &Returning, node_id: NodeId) -> u64 {
        let up = HashSet::from([node_id]);
        let after_the_month = unix_now() + 2 * MONTH_SECONDS;
        returning
            .earnings
            .settle(after_the_month, &up)
            .await
            .unwrap();
        returning.earnings.unpaid(&node_id).await.unwrap()
    }

    /// The month tokens are valid in now.
    fn this_month() -> u64 {
        month_of(unix_now())
    }

    /// What the node made of `seed` asking this coordinator to spend `token`
    /// comes to, for a token whose earnings are due at once.
    async fn spend(returning: &Returning, token: &Token, seed: u8) -> Spent {
        returning
            .tokens
            .spend(token, &node(seed), this_month(), true)
            .await
            .unwrap()
    }

    /// Hands over `request` as `recorder` did, and notes that these
    /// recorders answered.
    async fn hand_over(
        returning: &Returning,
        gathered: &mut Gathered,
        recorder: CoordinatorKey,
        request: &Signed<SpendRequest>,
    ) {
        returning
            .catch_up
            .take_in_spend(&recorder, request, gathered)
            .await
            .unwrap();
    }

    fn answered(recorders: &[CoordinatorKey]) -> Gathered {
        Gathered {
            answered: recorders.to_vec(),
            ..Gathered::default()
        }
    }

    #[tokio::test]
    async fn a_spend_both_other_recorders_hold_is_taken_in_and_credited_once() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let request = spend_by(1, &token);
        let mut gathered = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        hand_over(&returning, &mut gathered, FIRST_RECORDER, &request).await;
        hand_over(&returning, &mut gathered, SECOND_RECORDER, &request).await;

        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;
        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        // Another node finds the token spent, the node itself is told so
        // again, and neither asking credits it a second time.
        let by_another = spend(&returning, &token, 2).await;
        let by_the_node = spend(&returning, &token, 1).await;
        assert_eq!(by_another, Spent::Before);
        assert_eq!(by_the_node, Spent::Again);
        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }

    #[tokio::test]
    async fn a_spend_only_one_recorder_holds_is_taken_in_but_not_credited() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let mut gathered = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        hand_over(
            &returning,
            &mut gathered,
            FIRST_RECORDER,
            &spend_by(1, &token),
        )
        .await;

        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        // The second recorder answered without it, so the node did not get
        // its majority; the token still belongs to the node that was first.
        let by_another = spend(&returning, &token, 2).await;
        assert_eq!(by_another, Spent::Before);
        assert_eq!(earned(&returning, node(1)).await, 0);
        // If the node asks here itself, that credits it.
        let by_the_node = spend(&returning, &token, 1).await;
        assert_eq!(by_the_node, Spent::Now);
    }

    #[tokio::test]
    async fn a_spend_a_recorder_that_could_not_be_asked_may_have_held_is_credited() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let mut gathered = answered(&[FIRST_RECORDER]);
        hand_over(
            &returning,
            &mut gathered,
            FIRST_RECORDER,
            &spend_by(1, &token),
        )
        .await;

        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }

    #[tokio::test]
    async fn a_spend_taken_in_earlier_is_credited_when_a_later_catch_up_confirms_it() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let request = spend_by(1, &token);
        // The first catch-up ended before the second recorder answered.
        let mut first = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        hand_over(&returning, &mut first, FIRST_RECORDER, &request).await;
        returning
            .catch_up
            .credit_confirmed(&first, unix_now())
            .await;
        assert_eq!(earned(&returning, node(1)).await, 0);

        // The recorders now both hold it, and it is found again.
        let mut second = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        hand_over(&returning, &mut second, FIRST_RECORDER, &request).await;
        hand_over(&returning, &mut second, SECOND_RECORDER, &request).await;
        returning
            .catch_up
            .credit_confirmed(&second, unix_now())
            .await;

        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }

    #[tokio::test]
    async fn a_spend_the_node_made_here_is_not_credited_again() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        // The node's request reached this coordinator before it went down,
        // and credited it as the route does.
        spend(&returning, &token, 1).await;
        returning
            .earnings
            .hold(&node(1), MICROTOKENS_PER_TOKEN, unix_now(), unix_now() + 1)
            .await
            .unwrap();
        let request = spend_by(1, &token);
        let mut gathered = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        hand_over(&returning, &mut gathered, FIRST_RECORDER, &request).await;
        hand_over(&returning, &mut gathered, SECOND_RECORDER, &request).await;

        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }

    #[tokio::test]
    async fn spends_by_coordinators_that_do_not_record_the_token_are_ignored() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let stranger = CoordinatorKey([9; 32]);
        let mut gathered = answered(&[stranger]);

        hand_over(&returning, &mut gathered, stranger, &spend_by(1, &token)).await;
        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        assert_eq!(spend(&returning, &token, 2).await, Spent::Now);
    }

    #[tokio::test]
    async fn forged_or_altered_spends_are_not_taken_in() {
        let returning = returning();
        let month = this_month();
        let mut gathered = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        let mut genuine = Vec::new();
        // Each forgery is of a token this coordinator really issued, so that
        // taking it in would make the real spend fail.
        for forgery in 0..5 {
            let token = returning.tokens.mint_own(month).await.unwrap();
            let request = match forgery {
                // The token's signature does not hold.
                0 => {
                    let mut altered = token.clone();
                    altered.signature[0] ^= 1;
                    spend_by(1, &altered)
                }
                // The node's request was changed after it signed.
                1 => {
                    let mut altered = spend_by(1, &token);
                    altered.body.node_id = node(2);
                    altered
                }
                // The request names a node whose key did not sign it.
                2 => {
                    let mut impostor = spend_by(1, &token);
                    impostor.body.node_id = node(3);
                    impostor.signer = node_key(3).verifying_key().to_bytes();
                    impostor
                }
                // The token's month is changed to one it was not signed in.
                3 => {
                    let mut altered = token.clone();
                    altered.month = month - 1;
                    spend_by(1, &altered)
                }
                // The token's message is not the one that was signed.
                _ => {
                    let mut altered = token.clone();
                    altered.message[0] ^= 1;
                    spend_by(1, &altered)
                }
            };
            genuine.push(token);
            hand_over(&returning, &mut gathered, FIRST_RECORDER, &request).await;
            hand_over(&returning, &mut gathered, SECOND_RECORDER, &request).await;
        }

        returning
            .catch_up
            .credit_confirmed(&gathered, unix_now())
            .await;

        for token in &genuine {
            assert_eq!(spend(&returning, token, 4).await, Spent::Now);
        }
        assert_eq!(earned(&returning, node(1)).await, 0);
    }

    #[tokio::test]
    async fn catching_up_starts_where_the_coordinator_was_last_running() {
        let returning = returning();
        let now = 7 * MONTH_SECONDS + 1_000;
        let ten_minutes = Duration::from_secs(600);

        // Never run: every month whose tokens can still be spent.
        let never_run = returning.catch_up.start_of_gap(ten_minutes, now).await;
        returning.tokens.note_running(now - 5_000).await.unwrap();
        let recently = returning.catch_up.start_of_gap(ten_minutes, now).await;
        returning.tokens.note_running(MONTH_SECONDS).await.unwrap();
        let long_ago = returning.catch_up.start_of_gap(ten_minutes, now).await;

        assert_eq!(never_run, 6 * MONTH_SECONDS);
        assert_eq!(recently, now - 5_000 - 600);
        assert_eq!(long_ago, 6 * MONTH_SECONDS);
    }

    #[tokio::test]
    async fn the_gate_is_closed_only_while_there_are_other_coordinators_to_hear() {
        let returning = returning();
        let key = SigningKey::from_bytes(&[1; 32]);
        let alone = CoordinatorList {
            version: 1,
            coordinators: vec![listed(CoordinatorKey(key.verifying_key().to_bytes()))],
        };
        let not_listed = CoordinatorList {
            version: 1,
            coordinators: vec![listed(FIRST_RECORDER), listed(SECOND_RECORDER)],
        };
        let catch_up_with = |list: Option<CoordinatorList>| {
            CatchUp::new(
                reqwest::Client::new(),
                key.clone(),
                returning.tokens.clone(),
                returning.earnings.clone(),
                list.map(Arc::new),
            )
        };

        assert!(!returning.catch_up.gate().is_open());
        assert!(catch_up_with(None).gate().is_open());
        assert!(catch_up_with(Some(alone)).gate().is_open());
        // Tokens of a coordinator that is not listed have no recorders.
        assert!(catch_up_with(Some(not_listed)).gate().is_open());
    }

    /// A spend by node 1 of a token with three recorders, held by `holders`
    /// of the two recorders other than this coordinator.
    fn held_by(recorded_here: bool, holders: &[CoordinatorKey]) -> Held {
        Held {
            node_id: node(1),
            recorded_here,
            recorder_count: 3,
            other_recorders: vec![FIRST_RECORDER, SECOND_RECORDER],
            holders: holders.to_vec(),
        }
    }

    #[test]
    fn a_spend_made_here_needs_one_recorder_that_holds_it_and_no_other() {
        // The node's majority is this coordinator's "spent now" and one more.
        let none_holds_it = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        let one_holds_it = answered(&[FIRST_RECORDER]);

        assert!(!none_holds_it.is_confirmed(&held_by(true, &[])));
        // A recorder that could not be asked shows nothing either way.
        assert!(!one_holds_it.is_confirmed(&held_by(true, &[])));
        assert!(one_holds_it.is_confirmed(&held_by(true, &[FIRST_RECORDER])));
    }

    #[test]
    fn a_spend_taken_in_needs_the_majority_among_the_other_recorders() {
        let both_asked = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        let one_asked = answered(&[FIRST_RECORDER]);

        // Both asked: both must hold it.
        assert!(!both_asked.is_confirmed(&held_by(false, &[FIRST_RECORDER])));
        assert!(both_asked.is_confirmed(&held_by(false, &[FIRST_RECORDER, SECOND_RECORDER])));
        // One could not be asked, so it may hold it.
        assert!(one_asked.is_confirmed(&held_by(false, &[FIRST_RECORDER])));
    }

    #[tokio::test]
    async fn a_spend_the_node_made_here_is_credited_when_a_later_pass_finds_a_recorder_with_it() {
        let returning = returning();
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let spent = returning
            .tokens
            .spend(&token, &node(1), this_month(), false)
            .await;
        assert_eq!(spent.unwrap(), Spent::NowAwaitingRecorder);

        // Nobody holds it: the node did not get its majority, and so far the
        // operator is owed nothing.
        let none_holds_it = answered(&[FIRST_RECORDER, SECOND_RECORDER]);
        returning
            .catch_up
            .credit_confirmed(&none_holds_it, unix_now())
            .await;
        assert_eq!(earned(&returning, node(1)).await, 0);

        // The node's retry reached a recorder, which the next pass finds.
        let mut one_holds_it = answered(&[FIRST_RECORDER]);
        hand_over(
            &returning,
            &mut one_holds_it,
            FIRST_RECORDER,
            &spend_by(1, &token),
        )
        .await;
        returning
            .catch_up
            .credit_confirmed(&one_holds_it, unix_now())
            .await;
        returning
            .catch_up
            .credit_confirmed(&one_holds_it, unix_now())
            .await;

        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }

    /// Binds a port for a fake recorder and returns it with its URL.
    async fn bind() -> (tokio::net::TcpListener, String) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        (listener, url)
    }

    /// Serves `pages` pages that each hold `spend` on `listener`, whoever
    /// asks and whatever for, the last without a following page, as a
    /// recorder repeating a valid spend would; `usize::MAX` pages never end.
    /// Returns the count of requests it got.
    fn serve_pages(
        listener: tokio::net::TcpListener,
        spend: Signed<SpendRequest>,
        pages: usize,
    ) -> Arc<std::sync::atomic::AtomicUsize> {
        let requests = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let counted = requests.clone();
        let app = axum::Router::new().fallback(axum::routing::post(
            move |axum::Json(query): axum::Json<Signed<RecordedSpendsQuery>>| {
                counted.fetch_add(1, Ordering::SeqCst);
                // The page that follows the one after which `after` asks.
                let next_page = query.body.after + 1;
                let page = RecordedSpends {
                    spends: vec![spend.clone()],
                    next: (next_page < pages as u64).then_some(next_page),
                };
                async move { axum::Json(page) }
            },
        ));
        tokio::spawn(async move {
            let _ = axum::serve(listener, app).await;
        });
        requests
    }

    #[tokio::test]
    async fn a_recorder_is_read_up_to_the_page_cap_and_no_further() {
        let (listener, url) = bind().await;
        let returning = returning_at(&url, NO_ONE_THERE);
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let requests = serve_pages(listener, spend_by(1, &token), usize::MAX);
        let recorder = returning.catch_up.others[0].clone();

        let mut gathered = Gathered::default();
        let read = returning
            .catch_up
            .take_in_from(&recorder, 0, 3, &mut gathered)
            .await;

        assert!(matches!(read, Err(CatchUpError::TooManyPages)));
        assert_eq!(requests.load(Ordering::SeqCst), 3);
        // What it read before the cap was taken in all the same.
        assert!(
            gathered
                .uncredited
                .contains_key(&(token.month, token.message))
        );
    }

    #[tokio::test]
    async fn a_recorder_with_exactly_the_cap_in_pages_is_read_completely() {
        let (listener, url) = bind().await;
        let returning = returning_at(&url, NO_ONE_THERE);
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        let requests = serve_pages(listener, spend_by(1, &token), 3);
        let recorder = returning.catch_up.others[0].clone();

        let mut gathered = Gathered::default();
        let read = returning
            .catch_up
            .take_in_from(&recorder, 0, 3, &mut gathered)
            .await;
        let one_short = returning
            .catch_up
            .take_in_from(&recorder, 0, 2, &mut gathered)
            .await;

        assert!(read.is_ok());
        assert_eq!(requests.load(Ordering::SeqCst), 3 + 2);
        assert!(matches!(one_short, Err(CatchUpError::TooManyPages)));
    }

    #[tokio::test]
    async fn a_pass_does_not_count_a_recorder_it_stopped_reading_as_having_answered() {
        let (listener, url) = bind().await;
        let returning = returning_at(&url, NO_ONE_THERE);
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        serve_pages(listener, spend_by(1, &token), usize::MAX);
        let settings = CoordinatorSettings {
            catch_up_max_pages: 2,
            ..CoordinatorSettings::default()
        };
        let mut next_since = HashMap::from([(FIRST_RECORDER, 5), (SECOND_RECORDER, 5)]);

        let gathered = returning
            .catch_up
            .read_once(&mut next_since, unix_now(), &settings)
            .await;

        assert!(gathered.answered.is_empty());
        // Both are read from the same time again next pass.
        assert_eq!(next_since[&FIRST_RECORDER], 5);
        assert_eq!(next_since[&SECOND_RECORDER], 5);
    }

    #[tokio::test]
    async fn a_spend_missed_while_running_is_taken_in_and_credited_at_the_next_pass() {
        let (listener, url) = bind().await;
        let returning = returning_at(&url, NO_ONE_THERE);
        let token = returning.tokens.mint_own(this_month()).await.unwrap();
        serve_pages(listener, spend_by(1, &token), 1);
        let settings = CoordinatorSettings::default();
        let mut next_since = HashMap::from([(FIRST_RECORDER, 5), (SECOND_RECORDER, 5)]);
        let started = unix_now();

        // The first recorder holds a spend this coordinator never heard of;
        // the second could not be asked.
        let gathered = returning
            .catch_up
            .read_once(&mut next_since, started, &settings)
            .await;
        returning
            .catch_up
            .credit_confirmed(&gathered, started)
            .await;

        assert_eq!(gathered.answered, vec![FIRST_RECORDER]);
        // The next pass starts where this one did, less the clock difference,
        // for the recorder that was read, and stays for the one that was not.
        let clock_difference = settings.max_record_age;
        assert_eq!(
            next_since[&FIRST_RECORDER],
            not_before(started, clock_difference, started)
        );
        assert_eq!(next_since[&SECOND_RECORDER], 5);
        // The token is the node's, and the operator is credited once.
        assert_eq!(spend(&returning, &token, 2).await, Spent::Before);
        assert_eq!(earned(&returning, node(1)).await, MICROTOKENS_PER_TOKEN);
    }
}
