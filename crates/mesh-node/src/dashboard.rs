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
//! describes. Everything in the API but signing in needs a session.

use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Instant;

use axum::extract::{DefaultBodyLimit, FromRequestParts, State};
use axum::http::request::Parts;
use axum::http::{HeaderMap, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get, post};
use axum::{Json, Router};
use mesh_core::sign_in::KdfParams;
use tokio::net::TcpListener;

use crate::clock::unix_now;
use crate::dashboard_api::{
    ApiError, LOGIN_ROUTE, LOGOUT_ROUTE, LoginRequest, NodeStatus, SESSION_COOKIE, SESSION_ROUTE,
    SETUP_ROUTE, STATUS_ROUTE, SessionStatus, SetupRequest,
};
use crate::dashboard_auth::{AuthError, DashboardAuth};
use crate::dashboard_files;
use crate::dashboard_sessions::SESSION_SECONDS;
use crate::piece_store::PieceStore;

/// The most bytes a request to the API may carry. Its largest body is a
/// password and a setup code, so a few kilobytes is generous.
const MAX_REQUEST_BYTES: usize = 16 * 1024;

/// How the dashboard runs.
#[derive(Clone, Debug)]
pub struct DashboardSettings {
    /// The node's data directory, where the setup code and the password's
    /// hash are kept.
    pub data_directory: PathBuf,
    /// The directory with the frontend's static build.
    pub files_directory: PathBuf,
    /// The bytes the operator offers to store, shown with how many are used.
    pub offered_bytes: Option<u64>,
    /// How hard the password is stretched when it is set.
    pub password_kdf: KdfParams,
}

impl DashboardSettings {
    /// Settings for a dashboard that keeps its credentials in
    /// `data_directory` and serves the files in `files_directory`, with the
    /// same Argon2 cost as account passwords.
    pub fn new(data_directory: PathBuf, files_directory: PathBuf) -> Self {
        DashboardSettings {
            data_directory,
            files_directory,
            offered_bytes: None,
            password_kdf: KdfParams::DEFAULT,
        }
    }
}

/// What every request handler of the dashboard needs.
#[derive(Clone)]
struct Dashboard {
    auth: Arc<DashboardAuth>,
    store: Arc<PieceStore>,
    offered_bytes: Option<u64>,
    started_at: Instant,
}

/// Serves the dashboard on `listener` until the task is dropped or the
/// server fails. While the node has no password yet, prints the setup code.
pub(crate) async fn serve(
    listener: TcpListener,
    store: Arc<PieceStore>,
    settings: DashboardSettings,
) -> io::Result<()> {
    let auth = DashboardAuth::open(&settings.data_directory, settings.password_kdf)
        .map_err(io::Error::other)?;
    if let Some(setup_code) = auth.setup_code().await {
        println!("dashboard setup code: {setup_code}");
    }
    let dashboard = Dashboard {
        auth: Arc::new(auth),
        store,
        offered_bytes: settings.offered_bytes,
        started_at: Instant::now(),
    };
    axum::serve(listener, router(dashboard, settings.files_directory)).await
}

fn router(dashboard: Dashboard, files_directory: PathBuf) -> Router {
    Router::new()
        .route(SESSION_ROUTE, get(get_session))
        .route(SETUP_ROUTE, post(post_setup))
        .route(LOGIN_ROUTE, post(post_login))
        .route(LOGOUT_ROUTE, post(post_logout))
        .route(STATUS_ROUTE, get(get_status))
        // Paths under `/api/` that are not routes above are errors, not pages
        // of the frontend, which a fetch would otherwise take for JSON.
        .route("/api", any(api_not_found))
        .route("/api/{*path}", any(api_not_found))
        .fallback_service(dashboard_files::router(files_directory))
        .layer(DefaultBodyLimit::max(MAX_REQUEST_BYTES))
        .with_state(dashboard)
}

/// A request that carries a valid session. Handlers that take it refuse
/// everyone else with `401 Unauthorized` before they run.
struct SignedIn;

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
    Ok(Json(NodeStatus {
        offered_bytes: dashboard.offered_bytes,
        used_bytes,
        free_bytes: dashboard
            .offered_bytes
            .map(|offered_bytes| offered_bytes.saturating_sub(used_bytes)),
        pieces_held,
        uptime_seconds: dashboard.started_at.elapsed().as_secs(),
    }))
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
struct ApiFailure {
    status: StatusCode,
    message: String,
    /// Seconds to wait, for `429 Too Many Requests`.
    retry_after_seconds: Option<u64>,
}

impl ApiFailure {
    fn new(status: StatusCode, message: &str) -> Self {
        ApiFailure {
            status,
            message: message.to_string(),
            retry_after_seconds: None,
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
