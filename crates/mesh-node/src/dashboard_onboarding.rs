//! Setting a new node up from its dashboard, step by step.
//!
//! The steps are: measure the node's speed against its coordinator, which
//! stops the setup when the upload is too slow; show what the node would
//! likely earn; link the node to the operator's NeoWorks account; and choose
//! how much space to offer. [`dashboard_api`](crate::dashboard_api) lists the
//! routes. Which steps are done is kept in the data directory
//! ([`onboarding_state`](crate::onboarding_state) and the account key), so a
//! restart resumes where the operator left off.
//!
//! The steps after the speed test refuse to run until a test passed, since a
//! node that is too slow lands in no price class and would slow down every
//! client that reads from it, so there is nothing to link or to offer.

use std::path::{Path, PathBuf};
use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::routing::{get, post, put};
use axum::{Json, Router};
use mesh_client::sign_in_bundle::BUNDLE_KDF;
use mesh_core::prices::NodeClass;
use mesh_core::sign_in::{KdfParams, normalize_email};
use mesh_core::signed::SigningKey;
use serde::Deserialize;
use tokio::sync::Mutex;

use crate::dashboard::{ApiFailure, Dashboard, SignedIn, change_capacity};
use crate::dashboard_api::{
    AccountSignIn, ESTIMATE_NOTE, MINIMUM_UPLOAD_BITS_PER_SECOND, ONBOARDING_ACCOUNT_ROUTE,
    ONBOARDING_ESTIMATE_ROUTE, ONBOARDING_ROUTE, ONBOARDING_SPACE_ROUTE,
    ONBOARDING_SPEED_TEST_ROUTE, OnboardingEstimate, OnboardingSpeedTest, OnboardingStatus,
    OnboardingStep, SettingsUpdate,
};
use crate::onboarding_state::{MeasuredSpeed, OnboardingState, OnboardingStateError};
use crate::operator_account_key;
use crate::operator_email::OperatorEmail;
use crate::operator_sign_in::{self, OperatorSignInError};
use crate::own_price::OwnPrice;
use crate::own_speed_test::{OwnSpeedTest, SpeedTestError};
use crate::registration::{RegistrationError, claim_operator};
use crate::returns_estimate::{class_by_speed, microtokens_per_month};

/// What onboarding asks of a node, and how.
#[derive(Clone, Copy, Debug)]
pub struct OnboardingSettings {
    /// The least upload speed a node needs to go on, in bits per second.
    /// Tests lower or raise it to see both sides of the gate without
    /// depending on the speed of the machine they run on.
    pub minimum_upload_bits_per_second: u64,
    /// How hard the account's password is stretched to find the account in
    /// the mesh. Every device must use the same settings, since they decide
    /// where the account is, so only tests change it from
    /// [`BUNDLE_KDF`].
    pub account_kdf: KdfParams,
}

impl Default for OnboardingSettings {
    /// [`MINIMUM_UPLOAD_BITS_PER_SECOND`] and the bundle's real Argon2
    /// settings.
    fn default() -> Self {
        OnboardingSettings {
            minimum_upload_bits_per_second: MINIMUM_UPLOAD_BITS_PER_SECOND,
            account_kdf: BUNDLE_KDF,
        }
    }
}

/// What the steps that talk to the node's coordinator need.
pub(crate) struct CoordinatorLink {
    url: String,
    key: SigningKey,
    speed: OwnSpeedTest,
    price: Arc<OwnPrice>,
    /// With a timeout, for the node list and the claim.
    http: reqwest::Client,
}

impl CoordinatorLink {
    /// The link of the node with `key` to the coordinator at `url`, whose
    /// prices `price` looks up.
    pub(crate) fn new(
        url: String,
        key: SigningKey,
        price: Arc<OwnPrice>,
        http: reqwest::Client,
    ) -> Self {
        CoordinatorLink {
            speed: OwnSpeedTest::new(url.clone(), key.clone()),
            url,
            key,
            price,
            http,
        }
    }
}

/// How far the operator got with setting the node up.
pub(crate) struct Onboarding {
    data_directory: PathBuf,
    settings: OnboardingSettings,
    state: OnboardingState,
    operator_email: Arc<OperatorEmail>,
    /// `None` for a node without a coordinator, which cannot be set up.
    coordinator: Option<CoordinatorLink>,
    /// Held while the operator signs in: the password is stretched with
    /// 256 MiB of memory, so two at once would be a lot to ask of a small
    /// machine, and each is a password guess made through the node.
    signing_in: Mutex<()>,
}

impl Onboarding {
    /// Opens the onboarding state kept in `data_directory`.
    pub(crate) fn open(
        data_directory: &Path,
        settings: OnboardingSettings,
        operator_email: Arc<OperatorEmail>,
        coordinator: Option<CoordinatorLink>,
    ) -> Result<Self, OnboardingStateError> {
        Ok(Onboarding {
            data_directory: data_directory.to_path_buf(),
            settings,
            state: OnboardingState::open(data_directory)?,
            operator_email,
            coordinator,
            signing_in: Mutex::new(()),
        })
    }

    /// The coordinator the steps talk to, or the answer that says the node
    /// has none.
    fn coordinator(&self) -> Result<&CoordinatorLink, ApiFailure> {
        self.coordinator.as_ref().ok_or_else(|| {
            ApiFailure::new(
                StatusCode::CONFLICT,
                "the node has no coordinator, which setting it up needs: it measures the \
                 node's speed there and links the operator's account there",
            )
        })
    }

    /// What `speed` means for the operator.
    fn judge(&self, speed: MeasuredSpeed) -> OnboardingSpeedTest {
        let minimum = self.settings.minimum_upload_bits_per_second;
        let passed = speed
            .upload_bits_per_second
            .is_some_and(|upload| upload >= minimum);
        OnboardingSpeedTest {
            upload_bits_per_second: speed.upload_bits_per_second,
            download_bits_per_second: speed.download_bits_per_second,
            passed,
            message: speed_test_message(speed.upload_bits_per_second, minimum),
            measured_at: speed.measured_at,
        }
    }

    /// The newest speed test and what it means, if the node had one.
    fn speed_test(&self) -> Option<OnboardingSpeedTest> {
        self.state.speed_test().map(|speed| self.judge(speed))
    }

    /// The newest speed test when it passed, otherwise the answer that
    /// refuses the step that needs it, with the reason in words.
    fn passed_speed_test(&self) -> Result<OnboardingSpeedTest, ApiFailure> {
        let Some(speed_test) = self.speed_test() else {
            return Err(ApiFailure::new(
                StatusCode::CONFLICT,
                "measure the node's speed first",
            ));
        };
        if !speed_test.passed {
            return Err(ApiFailure::new(StatusCode::CONFLICT, &speed_test.message));
        }
        Ok(speed_test)
    }

    /// Which steps are done.
    fn status(&self, offered_bytes: Option<u64>) -> OnboardingStatus {
        let speed_test = self.speed_test();
        let account_linked = operator_account_key::exists(&self.data_directory);
        let space_chosen = self.state.space_chosen();
        let next_step = if !speed_test.as_ref().is_some_and(|test| test.passed) {
            Some(OnboardingStep::SpeedTest)
        } else if !account_linked {
            Some(OnboardingStep::Account)
        } else if !space_chosen {
            Some(OnboardingStep::Space)
        } else {
            None
        };
        OnboardingStatus {
            next_step,
            minimum_upload_bits_per_second: self.settings.minimum_upload_bits_per_second,
            speed_test,
            account_email: if account_linked {
                self.operator_email.get()
            } else {
                None
            },
            space_chosen,
            offered_bytes,
        }
    }
}

/// The routes of the onboarding steps.
pub(crate) fn routes() -> Router<Dashboard> {
    Router::new()
        .route(ONBOARDING_ROUTE, get(get_onboarding))
        .route(ONBOARDING_SPEED_TEST_ROUTE, post(post_speed_test))
        .route(ONBOARDING_ESTIMATE_ROUTE, get(get_estimate))
        .route(ONBOARDING_ACCOUNT_ROUTE, post(post_account))
        .route(ONBOARDING_SPACE_ROUTE, put(put_space))
}

/// `GET /api/onboarding`: which steps are done.
async fn get_onboarding(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Json<OnboardingStatus> {
    Json(
        dashboard
            .onboarding
            .status(dashboard.offered_capacity.bytes()),
    )
}

/// `POST /api/onboarding/speed-test`: measures the node's speed against its
/// coordinator.
async fn post_speed_test(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<OnboardingStatus>, ApiFailure> {
    let onboarding = &dashboard.onboarding;
    let speed = onboarding.coordinator()?.speed.measure().await?;
    onboarding.state.record_speed_test(speed)?;
    Ok(Json(onboarding.status(dashboard.offered_capacity.bytes())))
}

/// What `GET /api/onboarding/estimate` may ask.
#[derive(Deserialize)]
struct EstimateQuery {
    /// The space to estimate for, instead of the one the node offers.
    capacity_bytes: Option<u64>,
}

/// `GET /api/onboarding/estimate`: the class the node would likely reach and
/// what its space would earn.
async fn get_estimate(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
    Query(query): Query<EstimateQuery>,
) -> Result<Json<OnboardingEstimate>, ApiFailure> {
    let onboarding = &dashboard.onboarding;
    let speed_test = onboarding.passed_speed_test()?;
    let coordinator = onboarding.coordinator()?;
    // A speed test that passed has an upload speed.
    let upload_bits_per_second = speed_test.upload_bits_per_second.unwrap_or(0);
    let Some(table) = coordinator.price.price_table().await else {
        return Err(ApiFailure::new(
            StatusCode::BAD_GATEWAY,
            "the coordinator's prices could not be had",
        ));
    };
    let offered_bytes = query
        .capacity_bytes
        .or_else(|| dashboard.offered_capacity.bytes());
    let Some(rule) = class_by_speed(&table, upload_bits_per_second) else {
        return Ok(Json(OnboardingEstimate {
            upload_bits_per_second,
            class: None,
            required_uptime_permille: None,
            tokens_per_tb_month: None,
            offered_bytes,
            estimated_microtokens_per_month_if_full: None,
            assumptions: "The coordinator's price table has no class for this speed, so the \
                          node would earn nothing as it is."
                .to_string(),
            note: ESTIMATE_NOTE.to_string(),
        }));
    };
    let tokens_per_tb_month = table.price_of(rule.class);
    Ok(Json(OnboardingEstimate {
        upload_bits_per_second,
        class: Some(rule.class),
        required_uptime_permille: Some(rule.min_uptime_permille),
        tokens_per_tb_month,
        offered_bytes,
        estimated_microtokens_per_month_if_full: tokens_per_tb_month
            .zip(offered_bytes)
            .map(|(price, bytes)| microtokens_per_month(price, bytes)),
        assumptions: assumptions_of(rule.class, rule.min_uptime_permille),
        note: ESTIMATE_NOTE.to_string(),
    }))
}

/// `POST /api/onboarding/account`: opens the operator's account, links the
/// node to it and keeps the account's key.
async fn post_account(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
    Json(request): Json<AccountSignIn>,
) -> Result<Json<OnboardingStatus>, ApiFailure> {
    let onboarding = &dashboard.onboarding;
    let coordinator = onboarding.coordinator()?;
    onboarding.passed_speed_test()?;
    let email = normalize_email(&request.email);
    if email.is_empty() || request.password.is_empty() {
        return Err(ApiFailure::new(
            StatusCode::BAD_REQUEST,
            "enter the email and password of your NeoWorks account",
        ));
    }
    let _signing_in = onboarding.signing_in.lock().await;
    let account = operator_sign_in::sign_in(
        &coordinator.http,
        &coordinator.url,
        &email,
        request.password,
        onboarding.settings.account_kdf,
    )
    .await?;
    // The coordinator is told before anything is kept here, so a coordinator
    // that refuses the link leaves the node as it was, and signing in again
    // is all the operator has to do.
    claim_operator(
        &coordinator.http,
        &coordinator.key,
        &coordinator.url,
        &email,
    )
    .await?;
    operator_account_key::write(&onboarding.data_directory, &account).map_err(storage_failure)?;
    onboarding
        .operator_email
        .set(&email)
        .map_err(storage_failure)?;
    // The sync status shows the new account without waiting for the next
    // read.
    dashboard.account_sync.read_soon();
    Ok(Json(onboarding.status(dashboard.offered_capacity.bytes())))
}

/// `PUT /api/onboarding/space`: offers the space the request names and marks
/// the step done.
async fn put_space(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
    Json(update): Json<SettingsUpdate>,
) -> Result<Json<OnboardingStatus>, ApiFailure> {
    let onboarding = &dashboard.onboarding;
    onboarding.coordinator()?;
    onboarding.passed_speed_test()?;
    change_capacity(&dashboard, update.capacity_bytes).await?;
    onboarding.state.record_space_chosen()?;
    Ok(Json(onboarding.status(dashboard.offered_capacity.bytes())))
}

/// What the speed test's upload means, in words for the operator.
fn speed_test_message(upload_bits_per_second: Option<u64>, minimum_bits_per_second: u64) -> String {
    let Some(upload) = upload_bits_per_second else {
        return "The coordinator could not time your node's speed test. It has to reach the node \
                at the address the node registered, so check that the port is open from the \
                internet and that the public URL is right, then try again."
            .to_string();
    };
    let minimum = minimum_bits_per_second as f64 / 1_000_000.0;
    let measured = upload as f64 / 1_000_000.0;
    if upload >= minimum_bits_per_second {
        return format!(
            "Your connection sends at {measured:.1} Mbit/s, which is enough: a node needs at \
             least {minimum} Mbit/s."
        );
    }
    format!(
        "Your connection sends at {measured:.1} Mbit/s, but a node needs at least {minimum} \
         Mbit/s. A piece of up to 9 MiB would take too long to send, the node would land in no \
         price class and earn nothing, and it would slow down everyone who reads from it. \
         Setting up stops here; try again from a faster connection."
    )
}

/// What a class asks of a node besides speed, in words.
fn assumptions_of(class: NodeClass, min_uptime_permille: u16) -> String {
    let name = match class {
        NodeClass::Archive => "Archive",
        NodeClass::Standard => "Standard",
        NodeClass::Fast => "Fast",
    };
    let uptime = f64::from(min_uptime_permille) / 10.0;
    format!(
        "This is the best class your speed allows. The {name} class also asks the node to be \
         up at least {uptime}% of the time and to pass the coordinator's audits. A new node \
         has no record of either yet, so the estimate assumes both hold."
    )
}

/// A failure to keep what the node needs, which the operator cannot fix from
/// the dashboard. What went wrong is for the node's log.
fn storage_failure(error: std::io::Error) -> ApiFailure {
    eprintln!("dashboard onboarding: {error}");
    ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed")
}

impl From<SpeedTestError> for ApiFailure {
    fn from(error: SpeedTestError) -> Self {
        match error {
            SpeedTestError::NotRegistered => ApiFailure::new(
                StatusCode::CONFLICT,
                "the node is not registered with its coordinator yet; wait a moment after \
                 starting it and try again",
            ),
            SpeedTestError::TooSoon {
                retry_after_seconds,
            } => ApiFailure::too_many_requests(
                "the node measured its speed a moment ago; wait before measuring again",
                retry_after_seconds,
            ),
            error => ApiFailure::new(StatusCode::BAD_GATEWAY, &error.to_string()),
        }
    }
}

impl From<OnboardingStateError> for ApiFailure {
    fn from(error: OnboardingStateError) -> Self {
        eprintln!("dashboard onboarding: {error}");
        ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed")
    }
}

impl From<OperatorSignInError> for ApiFailure {
    fn from(error: OperatorSignInError) -> Self {
        match error {
            OperatorSignInError::WrongPassword => {
                ApiFailure::new(StatusCode::UNAUTHORIZED, "wrong email or password")
            }
            OperatorSignInError::NodeList => ApiFailure::new(
                StatusCode::BAD_GATEWAY,
                "the coordinator's list of nodes could not be had, so the account could not be \
                 looked up",
            ),
            OperatorSignInError::Mesh(error) => {
                eprintln!("dashboard sign-in: {error}");
                ApiFailure::new(
                    StatusCode::BAD_GATEWAY,
                    "the account could not be read from the mesh; try again in a moment",
                )
            }
            OperatorSignInError::Failed(reason) => {
                eprintln!("dashboard sign-in: {reason}");
                ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed")
            }
        }
    }
}

impl From<RegistrationError> for ApiFailure {
    fn from(error: RegistrationError) -> Self {
        eprintln!("dashboard sign-in: linking the node: {error}");
        ApiFailure::new(
            StatusCode::BAD_GATEWAY,
            "the account was found, but the coordinator did not take the link to this node",
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slow_upload_says_why_onboarding_stops() {
        let message = speed_test_message(Some(10_000_000), MINIMUM_UPLOAD_BITS_PER_SECOND);

        assert!(message.contains("10.0 Mbit/s"));
        assert!(message.contains("at least 25 Mbit/s"));
        assert!(message.contains("no price class"));
        assert!(message.contains("stops here"));
    }

    #[test]
    fn a_fast_enough_upload_is_told_so() {
        let message = speed_test_message(Some(30_000_000), MINIMUM_UPLOAD_BITS_PER_SECOND);

        assert!(message.contains("30.0 Mbit/s"));
        assert!(message.contains("enough"));
    }

    #[test]
    fn an_upload_that_could_not_be_timed_points_at_the_address() {
        let message = speed_test_message(None, MINIMUM_UPLOAD_BITS_PER_SECOND);

        assert!(message.contains("public URL"));
    }

    #[test]
    fn a_class_names_the_uptime_it_asks() {
        assert!(assumptions_of(NodeClass::Standard, 990).contains("at least 99% of the time"));
        assert!(assumptions_of(NodeClass::Fast, 999).contains("at least 99.9% of the time"));
    }
}
