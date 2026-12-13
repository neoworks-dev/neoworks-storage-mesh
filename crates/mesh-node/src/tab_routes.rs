//! Paying for storage with tabs over HTTP; `mesh_core::tabs` describes the
//! requests.
//!
//! The node takes tokens on trust only after spending them at the
//! coordinators that record them, at the URLs the node's coordinator list
//! gives: the issuer and the two others that rank highest for the token
//! (`mesh_core::tokens::spend_recorders`). A token that was forged, is from an
//! ended month or was spent before comes back refused, so the node needs no
//! token keys itself. It takes the token once a majority of the recorders say
//! it was spent now, so it is still taken while its issuer is offline. It
//! signs each spend with its key, so the coordinators know which node took
//! the token.
//!
//! Each token adds its value to the tab. A piece stored against the tab costs
//! its size at the node's published price until the tab ends.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::post;
use axum::{Json, Router};
use futures::future::join_all;
use mesh_core::node_list::{CoordinatorList, ListedCoordinator};
use mesh_core::protocol::{BatchRenewRequest, BatchRenewResponse, MAX_BATCH_PIECES};
use mesh_core::signed::Signed;
use mesh_core::tabs::{
    MAX_TOKENS_PER_REQUEST, OpenTabRequest, TAB_PIECES_ROUTE, TAB_ROUTE, is_tab_name, storage_cost,
};
use mesh_core::tokens::{
    MICROTOKENS_PER_TOKEN, MONTH_SECONDS, RECORD_ROUTE, SPEND_ROUTE, SpendRequest, SpendResponse,
    Token, majority_of, spend_recorders,
};

use crate::clock::unix_now;
use crate::routes::{Node, internal_error};
use crate::tab_book::ChargeRefused;

/// How many tokens of one request are spent at once. Each is asked of up to
/// three coordinators, so this keeps a request of a thousand tokens from
/// opening thousands of connections.
const TOKENS_TAKEN_AT_ONCE: usize = 8;

/// The tab routes.
pub(crate) fn routes() -> Router<Node> {
    Router::new()
        .route(TAB_ROUTE, post(pay_tab))
        .route(TAB_PIECES_ROUTE, post(move_into_tab))
}

/// `POST /tabs/{name}`: spends the tokens in the body and adds them to the
/// tab.
async fn pay_tab(
    State(node): State<Node>,
    Path(name): Path<String>,
    Json(request): Json<OpenTabRequest>,
) -> Response {
    if !is_tab_name(&name) {
        return (
            StatusCode::BAD_REQUEST,
            "a tab name is 32 lowercase hex digits",
        )
            .into_response();
    }
    if request.tokens.len() > MAX_TOKENS_PER_REQUEST {
        let reason = format!("at most {MAX_TOKENS_PER_REQUEST} tokens per request");
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let Some(coordinators) = &node.token_coordinators else {
        return (StatusCode::NOT_FOUND, "this node takes no tokens").into_response();
    };
    // A few at a time, so that a coordinator that does not answer holds up
    // each token for the timeout only once per batch, not once per token.
    let mut paid = 0;
    for batch in request.tokens.chunks(TOKENS_TAKEN_AT_ONCE) {
        let taken = join_all(
            batch
                .iter()
                .map(|token| take_token(&node, coordinators, token)),
        )
        .await;
        paid += taken.into_iter().filter(|&was_taken| was_taken).count() as u64;
    }
    if paid == 0 {
        return (
            StatusCode::PAYMENT_REQUIRED,
            "no token was valid and unspent",
        )
            .into_response();
    }
    let now = unix_now();
    match node
        .tabs
        .pay(
            &name,
            paid * MICROTOKENS_PER_TOKEN,
            now + MONTH_SECONDS,
            now,
        )
        .await
    {
        Ok(tab) => Json(tab).into_response(),
        Err(error) => {
            eprintln!("tab {name}: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// Whether `token` is valid, unspent and now this node's, and so adds its
/// value to a tab. A token that could not be taken counts as unpaid; the
/// client keeps it and may try again.
async fn take_token(node: &Node, coordinators: &CoordinatorList, token: &Token) -> bool {
    // Coordinators answer "spent now" to a node that asks again about a token
    // it spent, so that a lost answer can be retried. That is also what a
    // client replaying a token it already paid this node with would get, so
    // the node refuses those itself.
    match node.tabs.claim_token(token).await {
        Ok(true) => {}
        Ok(false) => return false,
        Err(error) => {
            eprintln!("tabs: claiming a token: {error}");
            return false;
        }
    }
    if spend(node, coordinators, token).await {
        return true;
    }
    // Not taken, so the client may offer it again, here or elsewhere.
    if let Err(error) = node.tabs.release_token(token).await {
        eprintln!("tabs: releasing a token: {error}");
    }
    false
}

/// Whether a majority of the coordinators that record `token`'s spend say it
/// was spent now, for this node.
///
/// The issuer is asked at the route that credits earnings, the others at the
/// route that only records. Every recorder is asked at once; one that does
/// not answer in time counts as saying no, so a token is lost to no one
/// while enough coordinators are down for a majority to be out of reach, and
/// is taken once they are back.
async fn spend(node: &Node, coordinators: &CoordinatorList, token: &Token) -> bool {
    // A coordinator off the list could sign tokens for itself and spend them
    // at itself, so the node would store for nothing: a token of an issuer
    // that is not listed has no recorders.
    let recorders = spend_recorders(token, coordinators);
    if recorders.is_empty() {
        return false;
    }
    let request = SpendRequest {
        node_id: node.identity.node_id,
        token: token.clone(),
    };
    // A request is plain integers and bytes, which always serialize.
    let body =
        serde_json::to_vec(&Signed::sign(&node.key, request)).expect("a spend request serializes");
    let answers = join_all(
        recorders
            .iter()
            .map(|recorder| ask_recorder(node, recorder, token, &body)),
    )
    .await;
    let spent_now = answers.into_iter().filter(|&spent_now| spent_now).count();
    spent_now >= majority_of(recorders.len())
}

/// Whether `recorder` answered that the spend in `body` was spent now.
async fn ask_recorder(
    node: &Node,
    recorder: &ListedCoordinator,
    token: &Token,
    body: &[u8],
) -> bool {
    let route = if recorder.key == token.issuer {
        SPEND_ROUTE
    } else {
        RECORD_ROUTE
    };
    let url = format!("{}{route}", recorder.url.trim_end_matches('/'));
    let Ok(response) = node
        .http
        .post(url)
        .header("content-type", "application/json")
        .body(body.to_vec())
        .send()
        .await
    else {
        return false;
    };
    let Ok(answer) = response.bytes().await else {
        return false;
    };
    serde_json::from_slice::<SpendResponse>(&answer).is_ok_and(|answer| answer.spent_now)
}

/// `POST /tabs/{name}/pieces`: moves the pieces in the body into the tab,
/// which is how pieces are renewed on a node that requires tokens.
async fn move_into_tab(
    State(node): State<Node>,
    Path(name): Path<String>,
    Json(request): Json<BatchRenewRequest>,
) -> Response {
    if request.pieces.len() > MAX_BATCH_PIECES {
        let reason = format!("a batch moves at most {MAX_BATCH_PIECES} pieces");
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let now = unix_now();
    let mut lease_ends = Vec::with_capacity(request.pieces.len());
    for id in &request.pieces {
        let len = match node.store.len_of(id, now).await {
            Ok(Some(len)) => len,
            Ok(None) => {
                lease_ends.push(None);
                continue;
            }
            Err(error) => return internal_error(id, error),
        };
        let expires_at = match charge(&node, &name, len).await {
            Ok(expires_at) => expires_at,
            Err(refusal) => return refusal.into_response(),
        };
        match node.store.renew(id, expires_at, now).await {
            Ok(lease_end) => lease_ends.push(lease_end),
            Err(error) => return internal_error(id, error),
        }
    }
    Json(BatchRenewResponse { lease_ends }).into_response()
}

/// Charges keeping `len` bytes until the tab `name` ends to the tab, at the
/// node's price, and returns when it ends; or the status and reason that
/// refuse the charge.
pub(crate) async fn charge(node: &Node, name: &str, len: u64) -> Result<u64, (StatusCode, String)> {
    let refused = |status, reason: &str| Err((status, reason.to_string()));
    let Some(price) = own_price(node).await else {
        let reason = "the coordinator lists no price for this node yet";
        return refused(StatusCode::SERVICE_UNAVAILABLE, reason);
    };
    let now = unix_now();
    let expires_at = match node.tabs.end_of(name, now).await {
        Ok(Some(expires_at)) => expires_at,
        Ok(None) => return refused(StatusCode::PAYMENT_REQUIRED, "no open tab of that name"),
        Err(error) => return database_error(name, error),
    };
    let cost = storage_cost(len, price, expires_at - now);
    match node.tabs.charge(name, cost, now).await {
        Ok(Ok(expires_at)) => Ok(expires_at),
        // The tab ended between looking up its end and charging it.
        Ok(Err(ChargeRefused::NoTab)) => {
            refused(StatusCode::PAYMENT_REQUIRED, "no open tab of that name")
        }
        Ok(Err(ChargeRefused::Empty)) => refused(
            StatusCode::INSUFFICIENT_STORAGE,
            "the tab's balance does not cover the piece",
        ),
        Err(error) => database_error(name, error),
    }
}

/// The node's price, when it takes tokens and the coordinator lists one.
async fn own_price(node: &Node) -> Option<u64> {
    node.price.as_ref()?.tokens_per_tb_month().await
}

/// A tab book error: logged on the node, answered without detail.
fn database_error<T>(name: &str, error: rusqlite::Error) -> Result<T, (StatusCode, String)> {
    eprintln!("tab {name}: {error}");
    Err((StatusCode::INTERNAL_SERVER_ERROR, String::new()))
}
