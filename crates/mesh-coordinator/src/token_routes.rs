//! Token keys, issuing, spending and recording spends over HTTP;
//! `mesh_core::tokens` describes the requests. The issuer takes spends of its
//! own tokens ([`spend`]); the two other recorders of a token take them as
//! records ([`record`]) and hand them back to the issuer when it asks
//! ([`recorded`]).

use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mesh_core::node_list::{CoordinatorKey, CoordinatorList};
use mesh_core::signed::Signed;
use mesh_core::tokens::{
    ISSUE_ROUTE, IssueRequest, IssueResponse, MAX_ISSUE_PER_REQUEST, MAX_RECORDED_SPENDS_PER_PAGE,
    MICROTOKENS_PER_TOKEN, MONTH_SECONDS, MONTH_TOKEN_KEY_ROUTE, RECORD_ROUTE,
    RECORDED_SPENDS_ROUTE, RecordedSpendsQuery, SPEND_ROUTE, SpendRequest, SpendResponse,
    TOKEN_KEY_ROUTE, Token, TokenKey, TokenKind, is_signed_by_named_node, majority_of, month_of,
    spend_recorders,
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
        .route(RECORDED_SPENDS_ROUTE, post(recorded))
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
    // While spends that other recorders took are not taken in yet, this
    // coordinator could say "spent now" for a token another node already
    // spent, and the node asking would count it toward its majority.
    // Allowance tokens are recorded nowhere else, so there is nothing to
    // wait for.
    if token.kind == TokenKind::Paid && !coordinator.catch_up.is_open() {
        let reason = "this coordinator is taking in the spends recorded while it was away";
        return (StatusCode::SERVICE_UNAVAILABLE, reason).into_response();
    }
    // The allowance is storage on the coordinator's own nodes; other nodes
    // must not be able to collect it.
    if token.kind == TokenKind::Allowance && !coordinator.own_nodes.contains(node_id) {
        let reason = "allowance tokens are only taken by the coordinator's own nodes";
        return (StatusCode::FORBIDDEN, reason).into_response();
    }
    let now = unix_now();
    let credit_at_once = !needs_a_recorder_to_confirm(&coordinator, token);
    match coordinator
        .tokens
        .spend(token, node_id, month_of(now), credit_at_once)
        .await
    {
        // The operator is credited once a recorder shows the node got its
        // majority, which the catch-up passes look for.
        Ok(Spent::NowAwaitingRecorder) => Json(SpendResponse { spent_now: true }).into_response(),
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

/// Whether the earnings of a spend of `token` here wait until another
/// recorder holds the spend too.
///
/// A node takes a token once a majority of its recorders say "spent now", and
/// this coordinator saying so is one of them. When the majority is more than
/// that, the node may not have got the rest, and has then not accepted the
/// token: its operator is owed nothing for it. Allowance tokens earn nothing,
/// and a token with no other recorder needs no confirmation.
fn needs_a_recorder_to_confirm(coordinator: &Coordinator, token: &Token) -> bool {
    if token.kind != TokenKind::Paid {
        return false;
    }
    let Some(coordinators) = &coordinator.coordinators else {
        return false;
    };
    majority_of(spend_recorders(token, coordinators).len()) > 1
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

/// `POST /tokens/recorded`: the spends this coordinator recorded for the
/// tokens of the coordinator that signed the request, a page at a time.
async fn recorded(
    State(coordinator): State<Coordinator>,
    Json(query): Json<Signed<RecordedSpendsQuery>>,
) -> Response {
    let checked = check_recorded_query(
        coordinator.own_key(),
        coordinator.coordinators.as_deref(),
        coordinator.max_record_age_seconds,
        &query,
        unix_now(),
    );
    if let Err(refusal) = checked {
        return refusal.into_response();
    }
    let page = coordinator
        .spend_records
        .recorded_for(
            &CoordinatorKey(query.signer),
            query.body.since,
            query.body.after,
            MAX_RECORDED_SPENDS_PER_PAGE,
        )
        .await;
    match page {
        Ok(page) => Json(page).into_response(),
        Err(error) => {
            eprintln!("spend records: {error}");
            StatusCode::INTERNAL_SERVER_ERROR.into_response()
        }
    }
}

/// A refusal: the status and the reason sent with it.
type Refusal = (StatusCode, &'static str);

/// Checks that `request` is signed by the node it names.
fn check_node_signature(request: &Signed<SpendRequest>) -> Result<(), Refusal> {
    if !is_signed_by_named_node(request) {
        let reason = "the request is not signed by the node it names";
        return Err((StatusCode::BAD_REQUEST, reason));
    }
    Ok(())
}

/// Checks that `query` was signed by a coordinator on this one's list, for
/// this coordinator, and just now.
///
/// Recorded spends say which node was paid by which token, which only the
/// issuer has a use for, so anyone else is refused. The recorder's name and
/// the time keep a copy of a request, which anyone on the path could make,
/// from being replayed at another coordinator or much later.
fn check_recorded_query(
    own_key: CoordinatorKey,
    coordinators: Option<&CoordinatorList>,
    max_age_seconds: u64,
    query: &Signed<RecordedSpendsQuery>,
    now: u64,
) -> Result<(), Refusal> {
    if query.verify().is_err() {
        return Err((StatusCode::BAD_REQUEST, "the request is not signed"));
    }
    if query.body.recorder != own_key {
        let reason = "the request is for another coordinator";
        return Err((StatusCode::BAD_REQUEST, reason));
    }
    if now.abs_diff(query.body.signed_at) > max_age_seconds {
        let reason = "the request was signed too long ago or ahead of time";
        return Err((StatusCode::BAD_REQUEST, reason));
    }
    let is_listed = coordinators.is_some_and(|list| list.contains(&CoordinatorKey(query.signer)));
    if !is_listed {
        let reason = "the request is not signed by a coordinator on the list";
        return Err((StatusCode::FORBIDDEN, reason));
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

#[cfg(test)]
mod tests {
    use mesh_core::node_list::ListedCoordinator;
    use mesh_core::signed::SigningKey;

    use super::*;

    const NOW: u64 = 1_000_000;
    const MAX_AGE: u64 = 600;

    fn key_of(seed: u8) -> SigningKey {
        SigningKey::from_bytes(&[seed; 32])
    }

    fn coordinator_key(seed: u8) -> CoordinatorKey {
        CoordinatorKey(key_of(seed).verifying_key().to_bytes())
    }

    /// Coordinators 1, 2 and 3 are listed; this one is 2.
    fn list() -> CoordinatorList {
        CoordinatorList {
            version: 1,
            coordinators: (1..=3)
                .map(|seed| ListedCoordinator {
                    key: coordinator_key(seed),
                    url: format!("http://127.0.0.1:{seed}"),
                })
                .collect(),
        }
    }

    fn query_by(signer: u8, recorder: u8, signed_at: u64) -> Signed<RecordedSpendsQuery> {
        let body = RecordedSpendsQuery {
            recorder: coordinator_key(recorder),
            since: 0,
            after: 0,
            signed_at,
        };
        Signed::sign(&key_of(signer), body)
    }

    fn check(query: &Signed<RecordedSpendsQuery>, now: u64) -> Result<(), StatusCode> {
        let list = list();
        check_recorded_query(coordinator_key(2), Some(&list), MAX_AGE, query, now)
            .map_err(|(status, _)| status)
    }

    #[test]
    fn a_listed_coordinator_may_ask_for_what_was_recorded_for_it() {
        assert_eq!(check(&query_by(1, 2, NOW), NOW), Ok(()));
        // A clock a little off is allowed, either way.
        assert_eq!(check(&query_by(1, 2, NOW - MAX_AGE), NOW), Ok(()));
        assert_eq!(check(&query_by(1, 2, NOW + MAX_AGE), NOW), Ok(()));
    }

    #[test]
    fn nobody_else_may_ask() {
        // Signed by a key that is not a listed coordinator, such as a node's.
        let stranger = query_by(9, 2, NOW);
        assert_eq!(check(&stranger, NOW), Err(StatusCode::FORBIDDEN));

        // With no list, no one is a coordinator.
        let alone =
            check_recorded_query(coordinator_key(2), None, MAX_AGE, &query_by(1, 2, NOW), NOW);
        assert_eq!(
            alone.map_err(|(status, _)| status),
            Err(StatusCode::FORBIDDEN)
        );
    }

    #[test]
    fn a_request_changed_after_signing_is_refused() {
        let mut changed = query_by(1, 2, NOW);
        changed.body.since = 1;

        assert_eq!(check(&changed, NOW), Err(StatusCode::BAD_REQUEST));
    }

    #[test]
    fn a_copy_cannot_be_replayed_at_another_coordinator_or_later() {
        let for_the_third = query_by(1, 3, NOW);
        let old = query_by(1, 2, NOW);
        let from_the_future = query_by(1, 2, NOW + MAX_AGE + 1);

        assert_eq!(check(&for_the_third, NOW), Err(StatusCode::BAD_REQUEST));
        assert_eq!(check(&old, NOW + MAX_AGE + 1), Err(StatusCode::BAD_REQUEST));
        assert_eq!(check(&from_the_future, NOW), Err(StatusCode::BAD_REQUEST));
    }
}
