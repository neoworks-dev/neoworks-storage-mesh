//! Registering chunks for repair and looking up where their pieces are, over
//! HTTP; `mesh_core::chunk_registry` describes the requests.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use mesh_core::chunk_registry::{
    CHUNK_LOCATIONS_ROUTE, CHUNK_ROUTE, CHUNKS_ROUTE, ChunkLocations, ChunkRegistration,
    LocateChunks, LocateChunksResponse, MAX_CHUNKS_PER_REQUEST, RegisterChunks,
    RegisterChunksResponse, RegisteredPiece, chunk_id, chunk_keepers,
};
use mesh_core::signed::Signed;

use crate::chunk_book::Booked;
use crate::clock::unix_now;
use crate::routes::Coordinator;

/// The chunk routes.
pub fn routes() -> Router<Coordinator> {
    Router::new()
        .route(CHUNKS_ROUTE, post(register))
        .route(CHUNK_ROUTE, get(locations))
        .route(CHUNK_LOCATIONS_ROUTE, post(locations_of_many))
}

/// `POST /chunks`: keeps the chunks this coordinator is responsible for.
async fn register(
    State(coordinator): State<Coordinator>,
    Json(request): Json<RegisterChunks>,
) -> Response {
    if request.chunks.len() > MAX_CHUNKS_PER_REQUEST {
        let reason = format!("at most {MAX_CHUNKS_PER_REQUEST} chunks per request");
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let mut accepted = Vec::with_capacity(request.chunks.len());
    for registration in &request.chunks {
        if !is_responsible(&coordinator, registration) {
            accepted.push(false);
            continue;
        }
        match coordinator.chunks.register(registration).await {
            Ok(booked) => accepted.push(booked == Booked::Kept),
            Err(error) => return internal_error(error),
        }
    }
    Json(RegisterChunksResponse { accepted }).into_response()
}

/// Whether this coordinator is one of the two keepers of the chunk
/// `registration` names. Other coordinators' chunks are refused, so each
/// chunk is kept, and repaired, by its two keepers only.
fn is_responsible(coordinator: &Coordinator, registration: &ChunkRegistration) -> bool {
    let Some(coordinators) = &coordinator.chunk_owners else {
        return true;
    };
    let id = chunk_id(registration.pieces.iter().map(|piece| &piece.id));
    let own_key = coordinator.key.verifying_key().to_bytes();
    chunk_keepers(&id, coordinators)
        .iter()
        .any(|keeper| keeper.key.0 == own_key)
}

/// `GET /chunks/{id}`: where the chunk's pieces are now, or that this
/// coordinator doesn't keep it, signed either way.
async fn locations(State(coordinator): State<Coordinator>, Path(id): Path<String>) -> Response {
    let Some(chunk) = parse_chunk_id(&id) else {
        return not_a_chunk_id();
    };
    match coordinator.chunks.pieces(&chunk).await {
        Ok(pieces) => Json(signed_locations(&coordinator, chunk, pieces)).into_response(),
        Err(error) => internal_error(error),
    }
}

/// Where the pieces of `chunk` are, `None` when this coordinator doesn't
/// keep it, signed with the coordinator's key and dated now. The other
/// keeper only takes the answer for the chunk it asked about, and only while
/// it is recent.
fn signed_locations(
    coordinator: &Coordinator,
    chunk: [u8; 32],
    pieces: Option<Vec<RegisteredPiece>>,
) -> Signed<ChunkLocations> {
    let locations = ChunkLocations {
        chunk,
        signed_at: unix_now(),
        pieces,
    };
    Signed::sign(&coordinator.key, locations)
}

/// `POST /chunk-locations`: where the pieces of each chunk asked are now,
/// each signed, including the answer that this coordinator doesn't keep it.
async fn locations_of_many(
    State(coordinator): State<Coordinator>,
    Json(request): Json<LocateChunks>,
) -> Response {
    if request.chunks.len() > MAX_CHUNKS_PER_REQUEST {
        let reason = format!("at most {MAX_CHUNKS_PER_REQUEST} chunks per request");
        return (StatusCode::BAD_REQUEST, reason).into_response();
    }
    let mut locations = Vec::with_capacity(request.chunks.len());
    for id in &request.chunks {
        let Some(chunk) = parse_chunk_id(id) else {
            return not_a_chunk_id();
        };
        match coordinator.chunks.pieces(&chunk).await {
            Ok(pieces) => locations.push(signed_locations(&coordinator, chunk, pieces)),
            Err(error) => return internal_error(error),
        }
    }
    Json(LocateChunksResponse { locations }).into_response()
}

/// The chunk id written as 64 hex digits, if `text` is one.
fn parse_chunk_id(text: &str) -> Option<[u8; 32]> {
    let mut id = [0u8; 32];
    hex::decode_to_slice(text, &mut id).ok()?;
    Some(id)
}

fn not_a_chunk_id() -> Response {
    (StatusCode::BAD_REQUEST, "a chunk id is 64 hex digits").into_response()
}

/// A database error: logged on the coordinator, answered without detail.
fn internal_error(error: rusqlite::Error) -> Response {
    eprintln!("chunks: {error}");
    StatusCode::INTERNAL_SERVER_ERROR.into_response()
}
