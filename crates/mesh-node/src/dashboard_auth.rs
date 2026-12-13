//! Who may use the dashboard: setting the password with the setup code,
//! signing in with it, and the sessions that follow.
//!
//! [`DashboardAuth`] ties together the credentials
//! ([`dashboard_credentials`](crate::dashboard_credentials)), the limit on
//! failed attempts ([`dashboard_throttle`](crate::dashboard_throttle)) and
//! the sessions ([`dashboard_sessions`](crate::dashboard_sessions)); the
//! routes in [`dashboard`](crate::dashboard) call it.

use std::path::Path;

use mesh_core::sign_in::KdfParams;
use tokio::sync::Mutex;

use crate::dashboard_api::{MAX_PASSWORD_BYTES, MIN_PASSWORD_CHARS};
use crate::dashboard_credentials::{Credentials, CredentialsError, PasswordRecord};
use crate::dashboard_sessions::Sessions;
use crate::dashboard_throttle::Throttle;

/// Why setting the password or signing in did not work.
#[derive(Debug, thiserror::Error)]
pub(crate) enum AuthError {
    #[error("too many wrong attempts, try again in {retry_after_seconds} seconds")]
    Throttled { retry_after_seconds: u64 },
    #[error("wrong setup code")]
    WrongSetupCode,
    #[error("wrong password")]
    WrongPassword,
    #[error("the node is set up already")]
    AlreadySetUp,
    #[error("the node has no password yet; use the setup code from its log")]
    NotSetUp,
    #[error("the password must have at least {MIN_PASSWORD_CHARS} characters")]
    PasswordTooShort,
    #[error("the password may have at most {MAX_PASSWORD_BYTES} bytes")]
    PasswordTooLong,
    #[error("{0}")]
    Credentials(#[from] CredentialsError),
    #[error("hashing the password failed")]
    HashingFailed,
}

/// Everything that decides who is signed in.
pub(crate) struct DashboardAuth {
    /// Setup and sign-in attempts go through this lock one at a time, which
    /// matters in two ways. A flood of guesses can't all pass the throttle
    /// before the first of them is counted, and the node never runs more
    /// than one Argon2 hash of tens of megabytes at once.
    attempts: Mutex<Attempts>,
    sessions: Sessions,
    /// How hard the password is stretched when it is set.
    password_kdf: KdfParams,
}

struct Attempts {
    credentials: Credentials,
    throttle: Throttle,
}

impl DashboardAuth {
    /// Opens the credentials in `directory`, creating a setup code when the
    /// node has no password yet.
    pub(crate) fn open(
        directory: &Path,
        password_kdf: KdfParams,
    ) -> Result<Self, CredentialsError> {
        Ok(DashboardAuth {
            attempts: Mutex::new(Attempts {
                credentials: Credentials::open(directory)?,
                throttle: Throttle::default(),
            }),
            sessions: Sessions::default(),
            password_kdf,
        })
    }

    /// The setup code, while the node waits for it.
    pub(crate) async fn setup_code(&self) -> Option<String> {
        let attempts = self.attempts.lock().await;
        attempts.credentials.setup_code().map(str::to_string)
    }

    /// Whether the setup code has been exchanged for a password.
    pub(crate) async fn is_set_up(&self) -> bool {
        self.attempts.lock().await.credentials.password().is_some()
    }

    /// Exchanges `setup_code` for `password` and returns the id of a new
    /// session. The code works once.
    pub(crate) async fn set_up(
        &self,
        setup_code: &str,
        password: String,
        now: u64,
    ) -> Result<String, AuthError> {
        check_password_shape(&password)?;
        let mut attempts = self.attempts.lock().await;
        if attempts.credentials.password().is_some() {
            return Err(AuthError::AlreadySetUp);
        }
        if let Some(retry_after_seconds) = attempts.throttle.wait(now) {
            return Err(AuthError::Throttled {
                retry_after_seconds,
            });
        }
        if !attempts.credentials.setup_code_matches(setup_code) {
            attempts.throttle.record_failure(now);
            return Err(AuthError::WrongSetupCode);
        }
        let kdf = self.password_kdf;
        let record = on_blocking_thread(move || PasswordRecord::new(&password, kdf)).await?;
        attempts.credentials.finish_setup(record)?;
        attempts.throttle.record_success();
        Ok(self.sessions.start(now))
    }

    /// Checks `password` and returns the id of a new session.
    pub(crate) async fn sign_in(&self, password: String, now: u64) -> Result<String, AuthError> {
        let mut attempts = self.attempts.lock().await;
        let Some(record) = attempts.credentials.password().cloned() else {
            return Err(AuthError::NotSetUp);
        };
        if let Some(retry_after_seconds) = attempts.throttle.wait(now) {
            return Err(AuthError::Throttled {
                retry_after_seconds,
            });
        }
        let is_right = on_blocking_thread(move || record.matches(&password)).await?;
        if !is_right {
            attempts.throttle.record_failure(now);
            return Err(AuthError::WrongPassword);
        }
        attempts.throttle.record_success();
        Ok(self.sessions.start(now))
    }

    /// Whether `session_id` is a session that is still valid at `now`.
    pub(crate) fn is_signed_in(&self, session_id: &str, now: u64) -> bool {
        self.sessions.is_valid(session_id, now)
    }

    /// Ends the session `session_id`, if there is one.
    pub(crate) fn sign_out(&self, session_id: &str) {
        self.sessions.end(session_id);
    }
}

/// Refuses passwords that are too weak or too long to hash.
fn check_password_shape(password: &str) -> Result<(), AuthError> {
    if password.len() > MAX_PASSWORD_BYTES {
        return Err(AuthError::PasswordTooLong);
    }
    if password.chars().count() < MIN_PASSWORD_CHARS {
        return Err(AuthError::PasswordTooShort);
    }
    Ok(())
}

/// Runs `work`, an Argon2 hash that takes a good fraction of a second, away
/// from the tasks that answer requests.
async fn on_blocking_thread<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, CredentialsError> + Send + 'static,
) -> Result<T, AuthError> {
    match tokio::task::spawn_blocking(work).await {
        Ok(result) => Ok(result?),
        Err(_) => Err(AuthError::HashingFailed),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KDF: KdfParams = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };
    const PASSWORD: &str = "a long enough password";

    async fn auth() -> (tempfile::TempDir, DashboardAuth, String) {
        let directory = tempfile::tempdir().unwrap();
        let auth = DashboardAuth::open(directory.path(), TEST_KDF).unwrap();
        let setup_code = auth.setup_code().await.unwrap();
        (directory, auth, setup_code)
    }

    #[tokio::test]
    async fn the_setup_code_sets_the_password_once() {
        let (_directory, auth, setup_code) = auth().await;

        let session = auth.set_up(&setup_code, PASSWORD.into(), 0).await.unwrap();

        assert!(auth.is_signed_in(&session, 1));
        assert!(auth.is_set_up().await);
        let again = auth
            .set_up(&setup_code, "another password!".into(), 1)
            .await;
        assert!(matches!(again, Err(AuthError::AlreadySetUp)));
        assert!(auth.sign_in(PASSWORD.into(), 2).await.is_ok());
    }

    #[tokio::test]
    async fn a_password_that_is_too_short_does_not_use_up_the_code() {
        let (_directory, auth, setup_code) = auth().await;

        let short = auth.set_up(&setup_code, "short".into(), 0).await;
        let long = auth
            .set_up(&setup_code, "x".repeat(MAX_PASSWORD_BYTES + 1), 0)
            .await;

        assert!(matches!(short, Err(AuthError::PasswordTooShort)));
        assert!(matches!(long, Err(AuthError::PasswordTooLong)));
        assert!(auth.set_up(&setup_code, PASSWORD.into(), 0).await.is_ok());
    }

    #[tokio::test]
    async fn wrong_setup_codes_are_counted_and_end_in_a_wait() {
        let (_directory, auth, setup_code) = auth().await;

        for _ in 0..5 {
            let result = auth.set_up("aaaa-aaaa-aaaa-aaaa", PASSWORD.into(), 0).await;
            assert!(matches!(result, Err(AuthError::WrongSetupCode)));
        }

        // Even the right code waits out the lock.
        let result = auth.set_up(&setup_code, PASSWORD.into(), 1).await;
        assert!(matches!(result, Err(AuthError::Throttled { .. })));
        assert!(!auth.is_set_up().await);
    }

    #[tokio::test]
    async fn wrong_passwords_are_counted_and_end_in_a_wait() {
        let (_directory, auth, setup_code) = auth().await;
        auth.set_up(&setup_code, PASSWORD.into(), 0).await.unwrap();

        for _ in 0..5 {
            let result = auth.sign_in("not the password!".into(), 0).await;
            assert!(matches!(result, Err(AuthError::WrongPassword)));
        }

        let result = auth.sign_in(PASSWORD.into(), 1).await;
        assert!(matches!(result, Err(AuthError::Throttled { .. })));
        assert!(auth.sign_in(PASSWORD.into(), 61).await.is_ok());
    }

    #[tokio::test]
    async fn signing_in_before_setup_is_refused() {
        let (_directory, auth, _setup_code) = auth().await;

        let result = auth.sign_in(PASSWORD.into(), 0).await;

        assert!(matches!(result, Err(AuthError::NotSetUp)));
    }

    #[tokio::test]
    async fn a_session_works_until_it_signs_out() {
        let (_directory, auth, setup_code) = auth().await;
        auth.set_up(&setup_code, PASSWORD.into(), 0).await.unwrap();
        let session = auth.sign_in(PASSWORD.into(), 1).await.unwrap();
        assert!(auth.is_signed_in(&session, 2));

        auth.sign_out(&session);

        assert!(!auth.is_signed_in(&session, 3));
    }
}
