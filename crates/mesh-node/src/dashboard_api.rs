//! What the dashboard's JSON API says and takes, and where.
//!
//! This is the one place the API's shape is written down, so the dashboard's
//! frontend can mirror it. Every route is under `/api/` and answers JSON.
//! Errors are an [`ApiError`] with the matching status code.
//!
//! - `GET /api/session` returns a [`SessionStatus`] to anyone.
//! - `POST /api/setup` takes a [`SetupRequest`] and returns a
//!   [`SessionStatus`] with a session cookie, or `401 Unauthorized` when the
//!   code is wrong, `409 Conflict` when the node is set up already, `400 Bad
//!   Request` when the password is too short or too long.
//! - `POST /api/login` takes a [`LoginRequest`] and returns a
//!   [`SessionStatus`] with a session cookie, or `401 Unauthorized`, or `409
//!   Conflict` when the node has no password yet.
//! - `POST /api/logout` ends the session of the request, if it has one, and
//!   answers `204 No Content`.
//! - `GET /api/status` returns a [`NodeStatus`], and `401 Unauthorized`
//!   without a session.
//! - `GET /api/settings` returns the [`OperatorSettings`], and `PUT
//!   /api/settings` takes a [`SettingsUpdate`], keeps it and returns the new
//!   [`OperatorSettings`]. It answers `409 Conflict` when the node's pieces
//!   already take more space than the update offers.
//! - `GET /api/earnings` returns the [`TokenEarnings`] the coordinator keeps
//!   for the node. It answers `409 Conflict` when the node has no
//!   coordinator, and `502 Bad Gateway` when the coordinator cannot be
//!   reached or refuses.
//! - `GET /api/returns` returns the [`EstimatedReturns`]: the node's price
//!   class and what the space it offers would earn at that price.
//! - `GET /api/activity` returns the [`NodeActivity`]: what the node stored,
//!   received as repairs, renewed and answered, in all and for each hour of
//!   the last day.
//! - `GET /api/account-sync` returns the [`AccountSync`]: what the operator's
//!   own NeoWorks account keeps in the mesh, read from the account's index
//!   in the background. `linked: false` until the operator signed in to the
//!   account during onboarding. The node only reads: it never saves to the
//!   index, renews, or spends the account's tokens.
//!
//! Setting a node up goes in steps, which a page can drive one after the
//! other. Every one of these answers an [`OnboardingStatus`] unless it says
//! otherwise, and the status says which step comes next, so a page that
//! reloads, or a node that restarts, resumes where it left off. All of them
//! answer `409 Conflict` when the node has no coordinator.
//!
//! - `GET /api/onboarding` returns the [`OnboardingStatus`].
//! - `POST /api/onboarding/speed-test` measures the node's upload and
//!   download speed against its coordinator, which takes up to a minute or
//!   two, and returns the status with the new [`OnboardingSpeedTest`]. A
//!   connection below [`MINIMUM_UPLOAD_BITS_PER_SECOND`] is not an error:
//!   the test says `passed: false` and why in words, and the later steps
//!   refuse with `409 Conflict` until a test passes. Answers `409 Conflict`
//!   too when the node is not registered with the coordinator yet, `429 Too
//!   Many Requests` with a `Retry-After` header when it asked a moment ago,
//!   and `502 Bad Gateway` when the coordinator cannot be reached or refuses.
//! - `GET /api/onboarding/estimate` returns an [`OnboardingEstimate`]: the
//!   price class the node would likely reach at the measured speed and what
//!   the space offered would earn. The optional query `capacity_bytes` asks
//!   about another amount of space than the node offers now. `409 Conflict`
//!   until a speed test passed.
//! - `POST /api/onboarding/account` takes an [`AccountSignIn`], opens the
//!   operator's NeoWorks account with it, links the node to the account and
//!   keeps the account's key in the node's data directory. `401
//!   Unauthorized` for a wrong email or password, with nothing kept, `409
//!   Conflict` until a speed test passed, and `502 Bad Gateway` when the
//!   mesh or the coordinator cannot be reached. The password and the key
//!   are never returned or logged.
//! - `PUT /api/onboarding/space` takes a [`SettingsUpdate`], like `PUT
//!   /api/settings`, and marks the step done. The same `409 Conflict` as
//!   there when pieces take more space, and until a speed test passed.
//!
//! Everything but `/api/session`, `/api/setup` and `/api/login` needs a
//! session. Setup and login answer `429 Too Many Requests` with a
//! `Retry-After` header in seconds after too many failed attempts in a row.
//!
//! Every request must name the dashboard in its `Host` header, as
//! [`dashboard_hosts`](crate::dashboard_hosts) says, or it is refused with
//! `403 Forbidden` and an [`ApiError`].
//!
//! Token amounts are in millionths of a token, so that a month's share of a
//! small piece is not rounded to nothing; a token is worth 0.1 euro cents.
//! A TB is 10^12 bytes.

use mesh_core::prices::NodeClass;
use serde::{Deserialize, Serialize};

/// The route that says whether setup is done and whether the request is
/// signed in.
pub const SESSION_ROUTE: &str = "/api/session";
/// The route that exchanges the setup code for a password.
pub const SETUP_ROUTE: &str = "/api/setup";
/// The route that signs in with the password.
pub const LOGIN_ROUTE: &str = "/api/login";
/// The route that ends a session.
pub const LOGOUT_ROUTE: &str = "/api/logout";
/// The route with the node's numbers.
pub const STATUS_ROUTE: &str = "/api/status";
/// The route with the settings the operator can change.
pub const SETTINGS_ROUTE: &str = "/api/settings";
/// The route with what the node earned.
pub const EARNINGS_ROUTE: &str = "/api/earnings";
/// The route with what the node would earn.
pub const RETURNS_ROUTE: &str = "/api/returns";
/// The route with what the node has done lately.
pub const ACTIVITY_ROUTE: &str = "/api/activity";
/// The route with the sync status of the operator's own account.
pub const ACCOUNT_SYNC_ROUTE: &str = "/api/account-sync";
/// The route with which onboarding steps are done.
pub const ONBOARDING_ROUTE: &str = "/api/onboarding";
/// The route that measures the node's speed.
pub const ONBOARDING_SPEED_TEST_ROUTE: &str = "/api/onboarding/speed-test";
/// The route with the estimated class and earnings of a node that passed.
pub const ONBOARDING_ESTIMATE_ROUTE: &str = "/api/onboarding/estimate";
/// The route that links the node to the operator's account.
pub const ONBOARDING_ACCOUNT_ROUTE: &str = "/api/onboarding/account";
/// The route that sets the space the node offers as a step.
pub const ONBOARDING_SPACE_ROUTE: &str = "/api/onboarding/space";

/// The least upload speed a node needs to go on, in bits per second: 25
/// Mbit/s. A 9 MiB piece then takes a few seconds to send. A slower node
/// would land in no price class and slow down everyone reading from it.
pub const MINIMUM_UPLOAD_BITS_PER_SECOND: u64 = 25_000_000;

/// The name of the session cookie.
pub const SESSION_COOKIE: &str = "mesh_session";

/// The fewest characters a dashboard password has. The dashboard may be
/// reachable by everyone on the operator's network, so a short password is
/// not an option.
pub const MIN_PASSWORD_CHARS: usize = 12;

/// The most bytes a dashboard password has. Argon2 reads all of it, so
/// without a limit a request could make the node hash megabytes.
pub const MAX_PASSWORD_BYTES: usize = 1024;

/// Whether the node has a dashboard password yet, and whether the request
/// carries a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatus {
    /// Whether the setup code has been exchanged for a password. Until then
    /// the dashboard shows the setup page, and after it the sign-in page.
    pub setup_done: bool,
    /// Whether the request carries a session that is still valid.
    pub signed_in: bool,
}

/// The first visit: the code the node printed, and the password to set.
///
/// Not `Debug`, so a password can't end up in a log by accident.
#[derive(Serialize, Deserialize)]
pub struct SetupRequest {
    pub setup_code: String,
    pub password: String,
}

/// A later visit. Not `Debug`, for the same reason as [`SetupRequest`].
#[derive(Serialize, Deserialize)]
pub struct LoginRequest {
    pub password: String,
}

/// What the node stores and how long it has been up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeStatus {
    /// The bytes the operator offers to store, when the node was told.
    pub offered_bytes: Option<u64>,
    /// The bytes all pieces take together. Pieces whose lease ended but
    /// which the sweep has not deleted yet count, since they still take
    /// space.
    pub used_bytes: u64,
    /// What is left of the offered bytes, when the node was told.
    pub free_bytes: Option<u64>,
    /// How many pieces the node holds.
    pub pieces_held: u64,
    /// Seconds since the node started.
    pub uptime_seconds: u64,
}

/// What the operator can change, and what limits it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct OperatorSettings {
    /// The bytes the operator offers to store, when the node was told. The
    /// node tells its coordinator, which prices the node's class by how
    /// full the class's offered space is.
    pub capacity_bytes: Option<u64>,
    /// The bytes all pieces take together, which `capacity_bytes` cannot go
    /// below.
    pub used_bytes: u64,
}

/// The new settings the operator asks for.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SettingsUpdate {
    /// The bytes to offer from now on, at least what pieces take now.
    pub capacity_bytes: u64,
}

/// What the node has earned from the tokens users spent on it, as the
/// coordinator counts it. A spent token's value is held and released evenly
/// over the month its tab lasts, for as long as the node stays up and passes
/// audits, and released value is credited to the operator's account in whole
/// tokens. What the node earned in all is `held + released`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TokenEarnings {
    /// Held until the months of the tabs end, and not released yet.
    pub held_microtokens: u64,
    /// Released to the node, whether credited to the operator yet or not.
    pub released_microtokens: u64,
    /// The part of the released tokens credited to the operator's account,
    /// which the operator can spend on storage. The account's own balance
    /// shows what is left after spending.
    pub spendable_microtokens: u64,
    /// The email of the account the earnings go to, if the node named one.
    /// Without one, released tokens wait at the coordinator.
    pub operator_email: Option<String>,
}

/// What the node's space would earn at its price. The price and the numbers
/// about the node's space are facts; the two `estimated_` amounts are
/// estimates, and `note` says so in words for the person at the dashboard.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EstimatedReturns {
    /// The class the coordinator lists the node in, or `None` while it lists
    /// none: the node is not registered yet, not reliable enough for any
    /// class, or the coordinator cannot be reached.
    pub class: Option<NodeClass>,
    /// What storing on the node costs users now, in whole tokens per TB of
    /// pieces and month. Prices change once a day.
    pub tokens_per_tb_month: Option<u64>,
    /// The bytes the operator offers, when the node was told.
    pub offered_bytes: Option<u64>,
    /// The bytes all pieces take together now.
    pub used_bytes: u64,
    /// An estimate of a month's earnings if users filled all the offered
    /// space at today's price: the price times the offered TB. `None`
    /// without a price or offered space.
    pub estimated_microtokens_per_month_if_full: Option<u64>,
    /// An estimate of a month's earnings if the space in use now stayed in
    /// use at today's price: the price times the used TB. `None` without a
    /// price.
    pub estimated_microtokens_per_month_at_current_use: Option<u64>,
    /// What the estimates leave out, in words.
    pub note: String,
}

/// What [`EstimatedReturns::note`] says.
pub const ESTIMATE_NOTE: &str = "Estimates, not promises. They multiply today's price by the space \
     offered, or by the space in use now. Prices move once a day with how full the class is, \
     the node earns only while it stays up and passes audits, and users pay for storage \
     over the month, so what arrives in a month differs.";

/// How many of each thing the node counts.
///
/// A piece stored by a coordinator's repair is counted in `repairs_received`
/// and not in `pieces_stored`, when the repair carries the signed mark of the
/// coordinator the node is registered with
/// ([`mesh_core::repair_mark`]). A repair by another coordinator counts as
/// an ordinary store.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityCounts {
    /// Pieces the node did not hold and now does, stored by users and by
    /// repairs that did not carry the mark. Storing a piece it already holds
    /// only extends its lease and is not counted.
    pub pieces_stored: u64,
    /// Pieces the node did not hold and now does, stored by its
    /// coordinator's repair after another node lost them.
    pub repairs_received: u64,
    /// Leases of pieces the node holds that were extended by a renewal.
    pub renewals: u64,
    /// Storage challenges the node received for a piece, whether it held the
    /// piece or not. A client or a coordinator sends one to check that the
    /// node still has the piece's bytes.
    pub audits_asked: u64,
    /// Storage challenges the node answered with proofs. The node cannot see
    /// whether the asker accepted them, but proofs come from the piece's own
    /// bytes, so a piece that is damaged or gone fails here or at the asker.
    /// `audits_asked - audits_passed` challenges found the piece missing.
    pub audits_passed: u64,
}

/// What the node counted in one hour.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityHour {
    /// The start of the hour, in Unix seconds. Hours start on the full hour
    /// of UTC.
    pub hour_start: u64,
    #[serde(flatten)]
    pub counts: ActivityCounts,
}

/// What the node has done, for the dashboard's chart.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NodeActivity {
    /// When the node started counting, in Unix seconds. The totals cover the
    /// time since.
    pub counting_since: u64,
    /// Everything counted since `counting_since`.
    pub totals: ActivityCounts,
    /// The last 24 hours, the oldest first and the current one last, which
    /// is not over yet. Hours with nothing counted are there with zeros.
    pub hours: Vec<ActivityHour>,
}

/// What a file's renewal date has to be within, from now, for the file to
/// count as at risk: 7 days.
pub const RENEWAL_WARNING_SECONDS: u64 = 7 * 24 * 60 * 60;

/// What the operator's account keeps in the mesh, read from its index.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountFiles {
    /// How many files the index lists.
    pub file_count: u64,
    /// The bytes of all those files together, as the files were before they
    /// were sealed and cut into pieces.
    pub total_bytes: u64,
    /// The earliest date by which one of the files needs renewing, in Unix
    /// seconds, or `None` without files. It is by the clock of the device
    /// that stored or renewed the file.
    pub earliest_renew_by: Option<u64>,
    /// How many files are at risk: their renewal date has passed or is within
    /// `risk_window_seconds` from now. A file nobody renews is deleted by the
    /// nodes once its leases end. Counted when the page asks, not when the
    /// index was read.
    pub files_at_risk: u64,
    /// The window `files_at_risk` counts in: [`RENEWAL_WARNING_SECONDS`].
    pub risk_window_seconds: u64,
    /// When the index last changed, in Unix seconds on the clock of the
    /// device that changed it: when a device saved or removed a file, or
    /// renewed. `None` for an account that never saved anything.
    pub index_changed_at: Option<u64>,
}

/// The sync status of the operator's own account. The dashboard shows status
/// only and syncs nothing: the node reads the account's index every so often
/// and keeps the newest answer, so a page load asks the mesh for nothing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AccountSync {
    /// Whether the operator signed in to their account during onboarding. The
    /// other fields are empty until then.
    pub linked: bool,
    /// The email of the account the node is linked to, if the node knows it.
    pub email: Option<String>,
    /// What the newest successful read found, or `None` until the first read
    /// succeeded.
    pub files: Option<AccountFiles>,
    /// When `files` was read, in Unix seconds.
    pub read_at: Option<u64>,
    /// Why the newest read failed, in words. Cleared by the next read that
    /// succeeds; `files` is the one before it meanwhile.
    pub error: Option<String>,
}

/// A step of setting the node up. The estimate between the speed test and
/// the account is read only, so it has no step of its own: a page shows it
/// once the speed test passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OnboardingStep {
    /// Measure the node's speed against its coordinator.
    SpeedTest,
    /// Sign in with the NeoWorks account the node's earnings go to.
    Account,
    /// Choose how much space to offer.
    Space,
}

/// What the newest speed test found, and whether it is enough.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingSpeedTest {
    /// How fast the coordinator timed the node's upload, in bits per second,
    /// or `None` when it could not time one.
    pub upload_bits_per_second: Option<u64>,
    /// How fast the node took the coordinator's speed test, in bits per
    /// second, or `None` when that could not be timed. It does not decide
    /// anything.
    pub download_bits_per_second: Option<u64>,
    /// Whether the upload reaches [`MINIMUM_UPLOAD_BITS_PER_SECOND`]. Only a
    /// node that passed goes on.
    pub passed: bool,
    /// What the result means, in words for the person at the dashboard. When
    /// the node did not pass, this is why onboarding stops.
    pub message: String,
    /// When the test ran, in Unix seconds.
    pub measured_at: u64,
}

/// Which setup steps are done.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingStatus {
    /// The step to show next, or `None` when all are done.
    pub next_step: Option<OnboardingStep>,
    /// The least upload speed a node needs to go on, in bits per second.
    pub minimum_upload_bits_per_second: u64,
    /// The newest speed test, if the node had one.
    pub speed_test: Option<OnboardingSpeedTest>,
    /// The email of the account the node is linked to, once the operator
    /// signed in. The account's key is on the node but never in an answer.
    pub account_email: Option<String>,
    /// Whether the operator chose the space to offer.
    pub space_chosen: bool,
    /// The bytes the operator offers to store, when the node was told.
    pub offered_bytes: Option<u64>,
}

/// The price class a node that passed would likely reach, and what its space
/// would earn there. A class depends on how long the node stays up and on the
/// audits it passes, which a new node has no record of yet, so the class is
/// the one its speed allows if both hold; `assumptions` says so in words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct OnboardingEstimate {
    /// The upload speed the estimate is for, in bits per second.
    pub upload_bits_per_second: u64,
    /// The best class the upload speed allows, or `None` when the
    /// coordinator's table has none for it.
    pub class: Option<NodeClass>,
    /// The least uptime the class asks of a node, in thousandths.
    pub required_uptime_permille: Option<u16>,
    /// What storing in the class costs users now, in whole tokens per TB of
    /// pieces and month.
    pub tokens_per_tb_month: Option<u64>,
    /// The bytes the estimate is for: the `capacity_bytes` of the request, or
    /// the space the node offers now.
    pub offered_bytes: Option<u64>,
    /// An estimate of a month's earnings if users filled all of that space at
    /// today's price, in millionths of a token. `None` without a class or
    /// space.
    pub estimated_microtokens_per_month_if_full: Option<u64>,
    /// What the class is assuming, in words.
    pub assumptions: String,
    /// What the estimate leaves out, in words ([`ESTIMATE_NOTE`]).
    pub note: String,
}

/// The operator's NeoWorks email and password. Not `Debug`, so a password
/// can't end up in a log by accident.
#[derive(Serialize, Deserialize)]
pub struct AccountSignIn {
    pub email: String,
    pub password: String,
}

/// Why a request failed, in words for the person at the dashboard.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub message: String,
}
