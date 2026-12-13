//! Signing up with a coordinator and proving an email and password to it.
//!
//! The password never leaves the device. Argon2id stretches it under the
//! account's salt into an auth key, which the coordinator checks before it
//! hands out tokens or takes a mailbox key. The coordinator keeps nothing
//! of the account's secret; `sign_in_bundle` keeps that in the mesh, where
//! a new device signs in from. `mesh_core::sign_in` describes the requests.

use argon2::{Algorithm, Argon2, Params, Version};
use mesh_core::sign_in::{
    ACCOUNTS_ROUTE, KdfParams, SALT_BYTES, SALT_ROUTE, SIGN_IN_ROUTE, SaltRequest, SaltResponse,
    SignInRequest, SignUpRequest,
};
use reqwest::StatusCode;
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::node_client::NodeClient;

/// Why signing up or in failed.
#[derive(Debug, thiserror::Error)]
pub enum SignInError {
    #[error("the coordinator could not be reached: {0}")]
    Unreachable(#[from] reqwest::Error),
    #[error("this email has an account already")]
    Taken,
    #[error("wrong email or password")]
    WrongPassword,
    #[error("the coordinator answered {status}: {message}")]
    Refused { status: StatusCode, message: String },
    #[error("the coordinator answered in a form this client does not understand")]
    UnexpectedAnswer,
    #[error("the coordinator asks for Argon2 settings this client cannot use")]
    BadKdf,
}

/// Creates an account for `email` on `coordinator`, which will check
/// `password` by its auth key, with Argon2 at `kdf`.
pub async fn sign_up(
    client: &NodeClient,
    coordinator: &str,
    email: &str,
    password: &str,
    kdf: KdfParams,
) -> Result<(), SignInError> {
    let mut salt = [0u8; SALT_BYTES];
    getrandom::fill(&mut salt).expect("the operating system's random source works");
    let request = SignUpRequest {
        email: email.to_string(),
        salt,
        kdf,
        auth_key: stretch(password, &salt, kdf)?,
    };
    let response = post(client, coordinator, ACCOUNTS_ROUTE, &request).await?;
    match response.status() {
        status if status.is_success() => Ok(()),
        StatusCode::CONFLICT => Err(SignInError::Taken),
        _ => Err(refused(response).await),
    }
}

/// Checks that `coordinator` accepts `email` with `password`, which it does
/// when they stretch into the account's auth key.
pub async fn check_password(
    client: &NodeClient,
    coordinator: &str,
    email: &str,
    password: &str,
) -> Result<(), SignInError> {
    let request = SignInRequest {
        email: email.to_string(),
        auth_key: auth_key(client, coordinator, email, password).await?,
    };
    let response = post(client, coordinator, SIGN_IN_ROUTE, &request).await?;
    match response.status() {
        status if status.is_success() => Ok(()),
        StatusCode::UNAUTHORIZED => Err(SignInError::WrongPassword),
        _ => Err(refused(response).await),
    }
}

/// The auth key of `email` with `password`, which other requests to the
/// coordinator, such as asking for tokens, prove the account with.
pub async fn auth_key(
    client: &NodeClient,
    coordinator: &str,
    email: &str,
    password: &str,
) -> Result<[u8; 32], SignInError> {
    let request = SaltRequest {
        email: email.to_string(),
    };
    let salt: SaltResponse = read(post(client, coordinator, SALT_ROUTE, &request).await?).await?;
    stretch(password, &salt.salt, salt.kdf)
}

/// The auth key `password` stretches into under `salt`.
fn stretch(
    password: &str,
    salt: &[u8; SALT_BYTES],
    kdf: KdfParams,
) -> Result<[u8; 32], SignInError> {
    // One lane: a phone has few cores to spare, and more lanes would only
    // help an attacker with many.
    let params = Params::new(kdf.memory_kib, kdf.iterations, 1, Some(32))
        .map_err(|_| SignInError::BadKdf)?;
    let mut auth_key = [0u8; 32];
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(password.as_bytes(), salt, &mut auth_key)
        .map_err(|_| SignInError::BadKdf)?;
    Ok(auth_key)
}

async fn post(
    client: &NodeClient,
    coordinator: &str,
    route: &str,
    request: &impl Serialize,
) -> Result<reqwest::Response, SignInError> {
    let url = format!("{}{route}", coordinator.trim_end_matches('/'));
    // The requests are plain strings and byte arrays, which always serialize.
    let body = serde_json::to_vec(request).expect("a sign-in request serializes");
    Ok(client
        .http()
        .post(url)
        .header("content-type", "application/json")
        .body(body)
        .send()
        .await?)
}

async fn read<T: DeserializeOwned>(response: reqwest::Response) -> Result<T, SignInError> {
    if !response.status().is_success() {
        return Err(refused(response).await);
    }
    let body = response.bytes().await?;
    serde_json::from_slice(&body).map_err(|_| SignInError::UnexpectedAnswer)
}

async fn refused(response: reqwest::Response) -> SignInError {
    let status = response.status();
    // The reason is for people reading the error; a body that can't be read
    // only loses that.
    let message = response.text().await.unwrap_or_default();
    SignInError::Refused { status, message }
}

#[cfg(test)]
mod tests {
    use super::*;

    const CHEAP: KdfParams = KdfParams {
        memory_kib: 8,
        iterations: 1,
    };

    #[test]
    fn the_same_password_and_salt_stretch_the_same_way() {
        let auth = stretch("correct horse", &[1; SALT_BYTES], CHEAP).unwrap();
        let auth_again = stretch("correct horse", &[1; SALT_BYTES], CHEAP).unwrap();

        assert_eq!(auth, auth_again);
    }

    #[test]
    fn another_password_or_salt_stretches_differently() {
        let auth = stretch("correct horse", &[1; SALT_BYTES], CHEAP).unwrap();
        let other_password = stretch("battery staple", &[1; SALT_BYTES], CHEAP).unwrap();
        let other_salt = stretch("correct horse", &[2; SALT_BYTES], CHEAP).unwrap();

        assert_ne!(auth, other_password);
        assert_ne!(auth, other_salt);
    }
}
