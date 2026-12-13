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
//!
//! Setup and login answer `429 Too Many Requests` with a `Retry-After`
//! header in seconds after too many failed attempts in a row.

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

/// Why a request failed, in words for the person at the dashboard.
#[derive(Debug, Serialize, Deserialize)]
pub struct ApiError {
    pub message: String,
}
