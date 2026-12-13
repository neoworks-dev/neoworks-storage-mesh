//! Token keys, issuing, spending and recording spends over HTTP;
//! `mesh_core::tokens` describes the requests. The issuer takes spends of its
//! own tokens ([`spend`]); the two other recorders of a token take them as
//! records ([`record`]).

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mesh_core::NodeId;
use mesh_core::signed::Signed;
use mesh_core::tokens::{
    ISSUE_ROUTE, IssueRequest, IssueResponse, MAX_ISSUE_PER_REQUEST, MICROTOKENS_PER_TOKEN,
    MONTH_SECONDS, MONTH_TOKEN_KEY_ROUTE, RECORD_ROUTE, SPEND_ROUTE, SpendRequest, SpendResponse,
    TOKEN_KEY_ROUTE, Token, TokenKey, TokenKind, month_of, spend_recorders,
};

use crate::clock::unix_now;
use crate::routes::Coordinator;
use crate::sign_in_routes::check_sign_in;
use crate::spend_records::Recorded;
use crate::token_issuer::{IssueError, Spent};

/// The token routes.
pub fn routes() -> Router<Coordinator> {
    Router::new()
        .route(TOKEN_KEY_ROUTE, get(current_key))
        .route(MONTH_TOKEN_KEY_ROUTE, get(month_key))
        .route(ISSUE_ROUTE, post(issue))
        .route(SPEND_ROUTE, post(spend))
        .route(RECORD_ROUTE, post(record))
}

/// `GET /tokens/key/{kind}`: this month's signed key of that kind.
async fn current_key(
    State(coordinator): State<Coordinator>,
    Path(kind): Path<TokenKind>,
) -> Response {
    signed_key(&coordinator, month_of(unix_now()), kind).await
}

/// `GET /tokens/key/{kind}/{month}`: that month's signed key of that kind,
/// while its tokens are valid.
async fn month_key(
    State(coordinator): State<Coordinator>,
    Path((kind, month)): Path<(TokenKind, u64)>,
) -> Response {
    let current = month_of(unix_now());
    // Only months whose tokens can be spent get a key; asking for others
    // would make the coordinator generate keys for any month anyone names.
    if month != current && month + 1 != current {
        return (StatusCode::NOT_FOUND, "no valid tokens for that month").into_response();
    }
    signed_key(&coordinator, month, kind).await
}

async fn signed_key(coordinator: &Coordinator, month: u64, kind: TokenKind) -> Response {
    match coordinator.tokens.public_key(month, kind).await {
        Ok(public_key) => {
            let key = TokenKey {
                month,
                kind,
                public_key,
            };
            Json(Signed::sign(&coordinator.key, key)).into_response()
        }
        Err(error) => internal_error(error),
    }
}

/// `POST /tokens/issue`: blind signatures for a signed-in account.
async fn issue(
    State(coordinator): State<Coordinator>,
    ConnectInfo(address): ConnectInfo<SocketAddr>,
    Json(request): Json<IssueRequest>,
) -> Response {
    if request.month != month_of(unix_now()) {
        return (
            StatusCode::BAD_REQUEST,
            "tokens are issued for the current month",
        )
            .into_response();
    }
    if request.blinded.len() > MAX_ISSUE_PER_REQUEST {
        let reason = format!("at most {MAX_ISSUE_PER_REQUEST} tokens per request");
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let checked = check_sign_in(
        &coordinator,
        address.ip(),
        &request.email,
        &request.auth_key,
    )
    .await;
    if let Err(refusal) = checked {
        return refusal.into_response();
    }
    let issued = coordinator
        .tokens
        .issue(
            &request.email,
            request.month,
            request.kind,
            &request.blinded,
            coordinator.monthly_allowance,
        )
        .await;
    match issued {
        Ok(blind_signatures) => Json(IssueResponse { blind_signatures }).into_response(),
        Err(error @ (IssueError::OverAllowance { .. } | IssueError::OverBalance { .. })) => {
            (StatusCode::FORBIDDEN, error.to_string()).into_response()
        }
        Err(error @ IssueError::BadBlindMessage) => {
            (StatusCode::BAD_REQUEST, error.to_string()).into_response()
        }
        Err(error) => internal_error(error),
    }
}

/// `POST /tokens/spend`: spends a token once, for the node that signed the
/// request. Only the token's issuer takes this; the other recorders have
/// [`record`].
async fn spend(
    State(coordinator): State<Coordinator>,
    Json(request): Json<Signed<SpendRequest>>,
) -> Response {
    if let Err(refusal) = check_node_signature(&request) {
        return refusal.into_response();
    }
    let SpendRequest { node_id, token } = &request.body;
    // The allowance is storage on the coordinator's own nodes; other nodes
    // must not be able to collect it.
    if token.kind == TokenKind::Allowance && !coordinator.own_nodes.contains(node_id) {
        let reason = "allowance tokens are only taken by the coordinator's own nodes";
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    let now = unix_now();
    match coordinator
        .tokens
        .spend(token, node_id, month_of(now))
        .await
    {
        Ok(Spent::Now) => {
            // A paid token's value goes to the node's operator over the month
            // the tab lasts; allowance tokens are taken only by the
            // coordinator's own nodes, which earn nothing from them.
            if token.kind == TokenKind::Paid {
                let held = coordinator
                    .earnings
                    .hold(node_id, MICROTOKENS_PER_TOKEN, now, now + MONTH_SECONDS)
                    .await;
                // The token is spent either way; failing here only loses
                // the operator's share, so it is logged, not refused.
                if let Err(error) = held {
                    eprintln!("earnings: holding a token for node {node_id}: {error}");
                }
            }
            Json(SpendResponse { spent_now: true }).into_response()
        }
        // The node's earlier request was credited then.
        Ok(Spent::Again) => Json(SpendResponse { spent_now: true }).into_response(),
        Ok(Spent::Before) => Json(SpendResponse { spent_now: false }).into_response(),
        Ok(Spent::Invalid) => (StatusCode::BAD_REQUEST, "not a valid token").into_response(),
        Err(error) => internal_error(error),
    }
}

/// `POST /tokens/record`: records a spend of a token that another
/// coordinator issued, for the node that signed the request, when this
/// coordinator is one of the token's recorders.
///
/// Nothing is credited here; only the issuer pays the node's operator.
async fn record(
    State(coordinator): State<Coordinator>,
    Json(request): Json<Signed<SpendRequest>>,
) -> Response {
    if let Err(refusal) = check_node_signature(&request) {
        return refusal.into_response();
    }
    let token = &request.body.token;
    if let Err(refusal) = check_is_recorder(&coordinator, token) {
        return refusal.into_response();
    }
    let now = unix_now();
    if let Err(refusal) = check_token(&coordinator, token, now).await {
        return refusal.into_response();
    }
    match coordinator.spend_records.record(&request, now).await {
        Ok(Recorded::Now | Recorded::Again) => {
            Json(SpendResponse { spent_now: true }).into_response()
        }
        Ok(Recorded::Before) => Json(SpendResponse { spent_now: false }).into_response(),
        Err(error) => {
            eprintln!("spend records: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A refusal: the status and the reason sent with it.
type Refusal = (StatusCode, &'static str);

/// Checks that `request` is signed by the node it names.
///
/// Without the node's signature, anyone holding a token could spend it in a
/// node's name, and allowance tokens would reach other nodes.
fn check_node_signature(request: &Signed<SpendRequest>) -> Result<(), Refusal> {
    if request.verify().is_err() || NodeId::of(&request.signer) != request.body.node_id {
        let reason = "the request is not signed by the node it names";
        return Err((StatusCode::BAD_REQUEST, reason));
    }
    Ok(())
}

/// Checks that this coordinator is one of the recorders of `token` other
/// than its issuer, by the coordinator list it was started with.
///
/// Without this, any coordinator could be made to keep spends nobody else
/// looks at, and a token could be recorded at three places of the spender's
/// choosing instead of the three the list names.
fn check_is_recorder(coordinator: &Coordinator, token: &Token) -> Result<(), Refusal> {
    let own_key = coordinator.own_key();
    if token.issuer == own_key {
        let reason = "this coordinator issued the token; spend it at /tokens/spend";
        return Err((StatusCode::BAD_REQUEST, reason));
    }
    let Some(coordinators) = &coordinator.coordinators else {
        let reason = "this coordinator knows of no others to record spends for";
        return Err((StatusCode::FORBIDDEN, reason));
    };
    let is_recorder = spend_recorders(token, coordinators)
        .iter()
        .any(|recorder| recorder.key == own_key);
    if !is_recorder {
        let reason = "this coordinator is not one of the token's recorders";
        return Err((StatusCode::FORBIDDEN, reason));
    }
    Ok(())
}

/// Checks that `token` is of a month that can still be spent at `now` and
/// carries its issuer's signature, by the issuer's key from the mesh.
async fn check_token(coordinator: &Coordinator, token: &Token, now: u64) -> Result<(), Refusal> {
    let current_month = month_of(now);
    // A token is valid in its month and the next.
    if token.month != current_month && token.month + 1 != current_month {
        return Err((StatusCode::BAD_REQUEST, "not a valid token"));
    }
    let public_key = coordinator
        .issuer_keys
        .public_key(&token.issuer, token.month, token.kind)
        .await;
    // Not finding the key says nothing against the token: the issuer may not
    // have filed it yet, or its nodes may be out of reach. The node counts
    // this recorder as not answering and may ask again later.
    let Some(public_key) = public_key else {
        let reason = "the issuer's token key could not be read from the mesh";
        return Err((StatusCode::SERVICE_UNAVAILABLE, reason));
    };
    if !token.is_signed_by(&public_key) {
        return Err((StatusCode::BAD_REQUEST, "not a valid token"));
    }
    Ok(())
}

/// A key or database error: logged on the coordinator, answered without
/// detail.
fn internal_error(error: IssueError) -> Response {
    eprintln!("tokens: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
