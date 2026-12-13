//! The node's local dashboard: a web server on a port of its own, which the
//! node's operator opens in a browser.
//!
//! It is not the public port that clients store pieces on. That one faces the
//! internet and serves no dashboard; this one is meant to be reached from the
//! operator's own machine or network only, so operators map it to their own
//! machine and nowhere else. Anyone who can reach it can try to sign in, so
//! sign-in is limited like any other password prompt
//! ([`dashboard_auth`](crate::dashboard_auth)).
//!
//! The frontend's files are served as they are
//! ([`dashboard_files`](crate::dashboard_files)), and the data it shows comes
//! from the JSON API under `/api/` that [`dashboard_api`](crate::dashboard_api)
//! describes. Everything in the API but signing in needs a session, and every
//! request needs a `Host` the dashboard answers to
//! ([`dashboard_hosts`](crate::dashboard_hosts)).
//!
//! What the node earned and what it would earn are the coordinator's to say,
//! so the dashboard asks it ([`own_earnings`](crate::own_earnings),
//! [`own_price`](crate::own_price)) and keeps its answers for a while.
//!
//! What the node did lately comes from the counts its piece store keeps
//! ([`activity_log`](crate::activity_log)), and the sync status of the
//! operator's own account from a background read of the account's index
//! ([`account_sync`](crate::account_sync)), so a page load asks the mesh for
//! nothing.
//!
//! Setting a node up, from its speed test to the operator's account and the
//! space it offers, is [`dashboard_onboarding`](crate::dashboard_onboarding).

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::{DefaultBodyLimit, FromRequestParts, Request, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use mesh_core::NodeId;
use mesh_core::sign_in::KdfParams;
use mesh_core::signed::SigningKey;
use tokio::net::TcpListener;

use crate::account_sync::{DEFAULT_READ_INTERVAL, OperatorAccountSync};
use crate::clock::unix_now;
use crate::dashboard_api::{
    ACCOUNT_SYNC_ROUTE, ACTIVITY_ROUTE, AccountSync, ApiError, EARNINGS_ROUTE, ESTIMATE_NOTE,
    EstimatedReturns, LOGIN_ROUTE, LOGOUT_ROUTE, LoginRequest, NodeActivity, NodeStatus,
    OperatorSettings, RETURNS_ROUTE, SESSION_COOKIE, SESSION_ROUTE, SETTINGS_ROUTE, SETUP_ROUTE,
    STATUS_ROUTE, SessionStatus, SettingsUpdate, SetupRequest, TokenEarnings,
};
use crate::dashboard_auth::{AuthError, DashboardAuth};
use crate::dashboard_files;
use crate::dashboard_hosts::AllowedHosts;
use crate::dashboard_onboarding::{self, CoordinatorLink, Onboarding, OnboardingSettings};
use crate::dashboard_sessions::SESSION_SECONDS;
use crate::offered_capacity::OfferedCapacity;
use crate::operator_email::OperatorEmail;
use crate::own_earnings::{EarningsError, OwnEarnings};
use crate::own_price::OwnPrice;
use crate::piece_store::PieceStore;
use crate::returns_estimate::microtokens_per_month;

/// The most bytes a request to the API may carry. Its largest body is a
/// password and a setup code, so a few kilobytes is generous.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// How long the dashboard waits for the coordinator to answer.
const COORDINATOR_TIMEOUT: Duration = Duration::from_secs(10);

/// How the dashboard runs.
#[derive(Clone, Debug)]
pub struct DashboardSettings {
    /// The node's data directory, where the setup code and the password's
    /// hash are kept.
    pub data_directory: PathBuf,
    /// The directory with the frontend's static build.
    pub files_directory: PathBuf,
    /// The space the operator offers, which the dashboard shows and changes.
    /// Registration with the coordinator shares it.
    pub offered_capacity: Arc<OfferedCapacity>,
    /// The coordinator the node is registered with, which tells the
    /// dashboard what the node earned and what its price is. Without one the
    /// dashboard shows neither.
    pub coordinator: Option<String>,
    /// Names besides `localhost` and IP addresses that the dashboard answers
    /// to, such as `nas.local` for a node opened by a name on the home
    /// network.
    pub allowed_hosts: Vec<String>,
    /// How hard the password is stretched when it is set.
    pub password_kdf: KdfParams,
    /// The email of the account the node's earnings go to, shared with the
    /// node's registration so that signing in on the dashboard changes the
    /// account the node registers for. Without one the dashboard keeps its
    /// own in the data directory, which registration does not see.
    pub operator_email: Option<Arc<OperatorEmail>>,
    /// What onboarding asks of the node, and how.
    pub onboarding: OnboardingSettings,
    /// How often the node reads the operator's account from the mesh, to show
    /// its sync status.
    pub account_read_interval: Duration,
}

impl DashboardSettings {
    /// Settings for a dashboard that keeps its credentials in
    /// `data_directory`, serves the files in `files_directory`, offers
    /// `offered_capacity` and has no coordinator, with the same Argon2 cost
    /// as account passwords.
    pub fn new(
        data_directory: PathBuf,
        files_directory: PathBuf,
        offered_capacity: Arc<OfferedCapacity>,
    ) -> Self {
        DashboardSettings {
            data_directory,
            files_directory,
            offered_capacity,
            coordinator: None,
            allowed_hosts: Vec::new(),
            password_kdf: KdfParams::DEFAULT,
            operator_email: None,
            onboarding: OnboardingSettings::default(),
            account_read_interval: DEFAULT_READ_INTERVAL,
        }
    }
}

/// What every request handler of the dashboard needs.
#[derive(Clone)]
pub(crate) struct Dashboard {
    auth: Arc<DashboardAuth>,
    pub(crate) store: Arc<PieceStore>,
    pub(crate) offered_capacity: Arc<OfferedCapacity>,
    allowed_hosts: Arc<AllowedHosts>,
    /// The node's price at its coordinator, when it has one.
    price: Option<Arc<OwnPrice>>,
    /// The node's earnings at its coordinator, when it has one.
    earnings: Option<Arc<OwnEarnings>>,
    /// How far the operator got with setting the node up.
    pub(crate) onboarding: Arc<Onboarding>,
    /// What the node last read of the operator's own account.
    pub(crate) account_sync: Arc<OperatorAccountSync>,
    started_at: Instant,
}

/// Serves the dashboard on `listener` until the task is dropped or the
/// server fails. While the node has no password yet, prints the setup code.
/// `key` is the node's, which signs its questions to the coordinator.
pub(crate) async fn serve(
    listener: TcpListener,
    store: Arc<PieceStore>,
    key: SigningKey,
    settings: DashboardSettings,
) -> io::Result<()> {
    let auth = DashboardAuth::open(&settings.data_directory, settings.password_kdf)
        .map_err(io::Error::other)?;
    if let Some(setup_code) = auth.setup_code().await {
        println!("dashboard setup code: {setup_code}");
    }
    let http = reqwest::Client::builder()
        .timeout(COORDINATOR_TIMEOUT)
        .build()
        .map_err(io::Error::other)?;
    let node_id = NodeId::of(&key.verifying_key().to_bytes());
    let operator_email = match settings.operator_email {
        Some(operator_email) => operator_email,
        None => Arc::new(OperatorEmail::open(&settings.data_directory, None)?),
    };
    let account_sync = Arc::new(OperatorAccountSync::new(
        settings.data_directory.clone(),
        settings.coordinator.clone(),
        operator_email.clone(),
        http.clone(),
        settings.account_read_interval,
    ));
    let (price, earnings, coordinator_link) = match settings.coordinator {
        Some(coordinator) => {
            let price = Arc::new(OwnPrice::new(coordinator.clone(), node_id, http.clone()));
            let link = CoordinatorLink::new(
                coordinator.clone(),
                key.clone(),
                price.clone(),
                http.clone(),
            );
            (
                Some(price),
                Some(Arc::new(OwnEarnings::new(coordinator, key, http))),
                Some(link),
            )
        }
        None => (None, None, None),
    };
    let onboarding = Onboarding::open(
        &settings.data_directory,
        settings.onboarding,
        operator_email,
        coordinator_link,
    )
    .map_err(io::Error::other)?;
    let dashboard = Dashboard {
        auth: Arc::new(auth),
        store,
        offered_capacity: settings.offered_capacity,
        allowed_hosts: Arc::new(AllowedHosts::new(&settings.allowed_hosts)),
        price,
        earnings,
        onboarding: Arc::new(onboarding),
        account_sync: account_sync.clone(),
        started_at: Instant::now(),
    };
    // Both run on this task, so stopping the dashboard stops the reads too.
    tokio::select! {
        result = axum::serve(listener, router(dashboard, settings.files_directory)) => result,
        () = account_sync.read_forever() => Ok(()),
    }
}

fn router(dashboard: Dashboard, files_directory: PathBuf) -> Router {
    Router::new()
        .route(SESSION_ROUTE, get(get_session))
        .route(SETUP_ROUTE, post(post_setup))
        .route(LOGIN_ROUTE, post(post_login))
        .route(LOGOUT_ROUTE, post(post_logout))
        .route(STATUS_ROUTE, get(get_status))
        .route(SETTINGS_ROUTE, get(get_settings).put(put_settings))
        .route(EARNINGS_ROUTE, get(get_earnings))
        .route(RETURNS_ROUTE, get(get_returns))
        .route(ACTIVITY_ROUTE, get(get_activity))
        .route(ACCOUNT_SYNC_ROUTE, get(get_account_sync))
        .merge(dashboard_onboarding::routes())
        // Paths under `/api/` that are not routes above are errors, not pages
        // of the frontend, which a fetch would otherwise take for JSON.
        .route("/api", any(api_not_found))
        .route("/api/{*path}", any(api_not_found))
        .fallback_service(dashboard_files::router(files_directory))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        // Outermost, so no request reaches anything under a name that is not
        // the dashboard's, the frontend's files included.
        .layer(middleware::from_fn_with_state(
            dashboard.clone(),
            require_known_host,
        ))
        .with_state(dashboard)
}

/// Refuses requests whose `Host` is not one the dashboard answers to, which
/// is how a web page on another site, reaching the dashboard through DNS
/// rebinding, is told apart from the operator.
async fn require_known_host(
    State(dashboard): State<Dashboard>,
    request: Request,
    next: Next,
) -> Response {
    // HTTP/2 has no `Host` header, only the authority in the request's URI.
    let host = match request.headers().get(header::HOST) {
        Some(host) => host.to_str().ok(),
        None => request
            .uri()
            .authority()
            .map(|authority| authority.as_str()),
    };
    if host.is_some_and(|host| dashboard.allowed_hosts.allows(host)) {
        return next.run(request).await;
    }
    ApiFailure::new(
        StatusCode::FORBIDDEN,
        "the dashboard does not answer to this name; open it by its IP address or localhost, \
         or start the node with --dashboard-allow-host and the name",
    )
    .into_response()
}

/// A request that carries a valid session. Handlers that take it refuse
/// everyone else with `401 Unauthorized` before they run.
pub(crate) struct SignedIn;

impl FromRequestParts<Dashboard> for SignedIn {
    type Rejection = ApiFailure;

    async fn from_request_parts(
        parts: &mut Parts,
        dashboard: &Dashboard,
    ) -> Result<Self, ApiFailure> {
        let signed_in = session_id(&parts.headers)
            .is_some_and(|session_id| dashboard.auth.is_signed_in(session_id, unix_now()));
        if signed_in {
            return Ok(SignedIn);
        }
        Err(ApiFailure::new(StatusCode::UNAUTHORIZED, "sign in first"))
    }
}

/// The session id in the request's cookies, if it has one.
fn session_id(headers: &HeaderMap) -> Option<&str> {
    for header in headers.get_all(header::COOKIE) {
        let Ok(cookies) = header.to_str() else {
            continue;
        };
        for cookie in cookies.split(';') {
            let Some((name, value)) = cookie.trim().split_once('=') else {
                continue;
            };
            if name == SESSION_COOKIE {
                return Some(value);
            }
        }
    }
    None
}

/// `GET /api/session`: whether setup is done and whether the request is
/// signed in.
async fn get_session(
    State(dashboard): State<Dashboard>,
    headers: HeaderMap,
) -> Json<SessionStatus> {
    let signed_in = session_id(&headers)
        .is_some_and(|session_id| dashboard.auth.is_signed_in(session_id, unix_now()));
    Json(SessionStatus {
        setup_done: dashboard.auth.is_set_up().await,
        signed_in,
    })
}

/// `POST /api/setup`: exchanges the setup code for a password and signs in.
async fn post_setup(
    State(dashboard): State<Dashboard>,
    Json(request): Json<SetupRequest>,
) -> Result<Response, ApiFailure> {
    let session_id = dashboard
        .auth
        .set_up(&request.setup_code, request.password, unix_now())
        .await?;
    Ok(signed_in_response(&session_id))
}

/// `POST /api/login`: signs in with the password.
async fn post_login(
    State(dashboard): State<Dashboard>,
    Json(request): Json<LoginRequest>,
) -> Result<Response, ApiFailure> {
    let session_id = dashboard.auth.sign_in(request.password, unix_now()).await?;
    Ok(signed_in_response(&session_id))
}

/// `POST /api/logout`: ends the request's session and clears its cookie.
async fn post_logout(State(dashboard): State<Dashboard>, headers: HeaderMap) -> Response {
    if let Some(session_id) = session_id(&headers) {
        dashboard.auth.sign_out(session_id);
    }
    (
        StatusCode::NO_CONTENT,
        [(header::SET_COOKIE, session_cookie("", 0))],
    )
        .into_response()
}

/// `GET /api/status`: what the node stores and how long it has been up.
async fn get_status(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<NodeStatus>, ApiFailure> {
    let used_bytes = dashboard.store.stored_bytes().await?;
    let pieces_held = dashboard.store.piece_count().await?;
    let offered_bytes = dashboard.offered_capacity.bytes();
    Ok(Json(NodeStatus {
        offered_bytes,
        used_bytes,
        free_bytes: offered_bytes.map(|offered_bytes| offered_bytes.saturating_sub(used_bytes)),
        pieces_held,
        uptime_seconds: dashboard.started_at.elapsed().as_secs(),
    }))
}

/// `GET /api/settings`: what the operator can change, and what limits it.
async fn get_settings(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<OperatorSettings>, ApiFailure> {
    let used_bytes = dashboard.store.stored_bytes().await?;
    Ok(Json(OperatorSettings {
        capacity_bytes: dashboard.offered_capacity.bytes(),
        used_bytes,
    }))
}

/// `PUT /api/settings`: offers the space the request names from now on. The
/// node registers with the new space at once.
async fn put_settings(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
    Json(update): Json<SettingsUpdate>,
) -> Result<Json<OperatorSettings>, ApiFailure> {
    Ok(Json(
        change_capacity(&dashboard, update.capacity_bytes).await?,
    ))
}

/// Offers `capacity_bytes` from now on, unless pieces already take more.
pub(crate) async fn change_capacity(
    dashboard: &Dashboard,
    capacity_bytes: u64,
) -> Result<OperatorSettings, ApiFailure> {
    let used_bytes = dashboard.store.stored_bytes().await?;
    // Pieces that are stored hold users' data until their leases end, so
    // offering less than they take would promise space the node has already
    // given away. Pieces may arrive between this check and the change; the
    // node enforces no limit on them either way.
    if capacity_bytes < used_bytes {
        return Err(ApiFailure::new(
            StatusCode::CONFLICT,
            &format!(
                "the node's pieces already take {used_bytes} bytes, so it cannot offer less than that"
            ),
        ));
    }
    dashboard.offered_capacity.set(capacity_bytes)?;
    Ok(OperatorSettings {
        capacity_bytes: Some(capacity_bytes),
        used_bytes,
    })
}

/// `GET /api/earnings`: what the coordinator says the node earned.
async fn get_earnings(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<TokenEarnings>, ApiFailure> {
    let Some(earnings) = &dashboard.earnings else {
        return Err(ApiFailure::new(
            StatusCode::CONFLICT,
            "the node has no coordinator, which is where its earnings are kept",
        ));
    };
    let earnings = earnings.get().await?;
    Ok(Json(TokenEarnings {
        held_microtokens: earnings.held_microtokens,
        released_microtokens: earnings.released_microtokens,
        spendable_microtokens: earnings.credited_microtokens,
        operator_email: earnings.operator_email,
    }))
}

/// `GET /api/returns`: the node's price class and what its space would earn
/// at the class's price.
async fn get_returns(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<EstimatedReturns>, ApiFailure> {
    let used_bytes = dashboard.store.stored_bytes().await?;
    let offered_bytes = dashboard.offered_capacity.bytes();
    let class_price = match &dashboard.price {
        Some(price) => price.class_price().await,
        None => None,
    };
    let tokens_per_tb_month = class_price
        .as_ref()
        .map(|class_price| class_price.tokens_per_tb_month);
    Ok(Json(EstimatedReturns {
        class: class_price.map(|class_price| class_price.class),
        tokens_per_tb_month,
        offered_bytes,
        used_bytes,
        estimated_microtokens_per_month_if_full: tokens_per_tb_month
            .zip(offered_bytes)
            .map(|(price, bytes)| microtokens_per_month(price, bytes)),
        estimated_microtokens_per_month_at_current_use: tokens_per_tb_month
            .map(|price| microtokens_per_month(price, used_bytes)),
        note: ESTIMATE_NOTE.to_string(),
    }))
}

/// `GET /api/activity`: what the node stored, renewed and answered.
async fn get_activity(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Result<Json<NodeActivity>, ApiFailure> {
    Ok(Json(dashboard.store.activity(unix_now()).await?))
}

/// `GET /api/account-sync`: what the node last read of the operator's own
/// account. It answers from what is kept and asks the mesh for nothing.
async fn get_account_sync(
    _signed_in: SignedIn,
    State(dashboard): State<Dashboard>,
) -> Json<AccountSync> {
    Json(dashboard.account_sync.status(unix_now()))
}

async fn api_not_found() -> ApiFailure {
    ApiFailure::new(StatusCode::NOT_FOUND, "no such route")
}

/// The answer to a setup or sign-in that worked: signed in, with the cookie
/// that keeps the browser so.
fn signed_in_response(session_id: &str) -> Response {
    let body = SessionStatus {
        setup_done: true,
        signed_in: true,
    };
    (
        [(
            header::SET_COOKIE,
            session_cookie(session_id, SESSION_SECONDS),
        )],
        Json(body),
    )
        .into_response()
}

/// A `Set-Cookie` value for the session `session_id` that the browser keeps
/// for `max_age_seconds`.
///
/// `HttpOnly` keeps the page's scripts from reading it, and `SameSite=Strict`
/// keeps browsers from sending it with requests that other sites cause, so
/// no other site can act as the operator. There is no `Secure`: operators
/// open the dashboard over plain `http://` on their own network, and a
/// browser would never send a `Secure` cookie back there.
fn session_cookie(session_id: &str, max_age_seconds: u64) -> String {
    format!(
        "{SESSION_COOKIE}={session_id}; HttpOnly; SameSite=Strict; Path=/; Max-Age={max_age_seconds}"
    )
}

/// A request the API refused, with a status code and words for the person at
/// the dashboard.
pub(crate) struct ApiFailure {
    status: StatusCode,
    message: String,
    /// Seconds to wait, for `429 Too Many Requests`.
    retry_after_seconds: Option<u64>,
}

impl ApiFailure {
    pub(crate) fn new(status: StatusCode, message: &str) -> Self {
        ApiFailure {
            status,
            message: message.to_string(),
            retry_after_seconds: None,
        }
    }

    /// A `429 Too Many Requests` that tells the page to wait.
    pub(crate) fn too_many_requests(message: &str, retry_after_seconds: u64) -> Self {
        ApiFailure {
            status: StatusCode::TOO_MANY_REQUESTS,
            message: message.to_string(),
            retry_after_seconds: Some(retry_after_seconds),
        }
    }
}

impl IntoResponse for ApiFailure {
    fn into_response(self) -> Response {
        let body = Json(ApiError {
            message: self.message,
        });
        let Some(retry_after_seconds) = self.retry_after_seconds else {
            return (self.status, body).into_response();
        };
        (
            self.status,
            [(header::RETRY_AFTER, retry_after_seconds.to_string())],
            body,
        )
            .into_response()
    }
}

impl From<AuthError> for ApiFailure {
    fn from(error: AuthError) -> Self {
        let status = match &error {
            AuthError::Throttled { .. } => StatusCode::TOO_MANY_REQUESTS,
            AuthError::WrongSetupCode | AuthError::WrongPassword => StatusCode::UNAUTHORIZED,
            AuthError::AlreadySetUp | AuthError::NotSetUp => StatusCode::CONFLICT,
            AuthError::PasswordTooShort | AuthError::PasswordTooLong => StatusCode::BAD_REQUEST,
            AuthError::Credentials(_) | AuthError::HashingFailed => {
                // What went wrong is for the operator's log, not for whoever
                // is at the browser.
                eprintln!("dashboard sign-in: {error}");
                return ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed");
            }
        };
        let retry_after_seconds = match &error {
            AuthError::Throttled {
                retry_after_seconds,
            } => Some(*retry_after_seconds),
            _ => None,
        };
        ApiFailure {
            status,
            message: error.to_string(),
            retry_after_seconds,
        }
    }
}

impl From<crate::piece_store::StoreError> for ApiFailure {
    fn from(error: crate::piece_store::StoreError) -> Self {
        eprintln!("dashboard status: {error}");
        ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed")
    }
}

impl From<crate::offered_capacity::CapacityError> for ApiFailure {
    fn from(error: crate::offered_capacity::CapacityError) -> Self {
        eprintln!("dashboard settings: {error}");
        ApiFailure::new(StatusCode::INTERNAL_SERVER_ERROR, "the node failed")
    }
}

impl From<EarningsError> for ApiFailure {
    fn from(error: EarningsError) -> Self {
        ApiFailure::new(StatusCode::BAD_GATEWAY, &error.to_string())
    }
}
