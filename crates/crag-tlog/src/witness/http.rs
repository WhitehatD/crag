//! The HTTP interface of a witness.

use super::{Error, Witness};
use axum::body::Bytes;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::header::CONTENT_TYPE;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::Router;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

/// The longest request, in bytes. One with 63 proof lines and the 16
/// signatures every reader must accept, each ML-DSA-44, takes half of it.
const MAX_REQUEST: usize = 128 * 1024;

/// Serves a witness: `POST /add-checkpoint`, and `GET /<origin hash>/checkpoint`
/// for monitors.
///
/// Nest it under a path to give it a prefix. It asks nobody who they are: a
/// checkpoint counts by its log's signature.
pub fn router(witness: Witness) -> Router {
    Router::new()
        .route("/add-checkpoint", post(add_checkpoint))
        .route("/:origin_hash/checkpoint", get(checkpoint))
        .layer(DefaultBodyLimit::max(MAX_REQUEST))
        .with_state(Arc::new(witness))
}

async fn add_checkpoint(State(witness): State<Arc<Witness>>, body: Bytes) -> Response {
    answer(move || {
        let now = SystemTime::now().duration_since(UNIX_EPOCH);
        let now = now.map_err(|_| Error::Clock)?.as_secs();
        witness.add_checkpoint(&body, now).map(Some)
    })
    .await
}

async fn checkpoint(State(witness): State<Arc<Witness>>, Path(hash): Path<String>) -> Response {
    answer(move || witness.checkpoint(&hash)).await
}

/// Runs `f` where it may wait for the disk.
async fn answer(f: impl FnOnce() -> Result<Option<String>, Error> + Send + 'static) -> Response {
    match tokio::task::spawn_blocking(f).await {
        Ok(Ok(Some(text))) => text.into_response(),
        Ok(Ok(None)) => StatusCode::NOT_FOUND.into_response(),
        // "The response MUST have a Content-Type of text/x.tlog.size."
        Ok(Err(Error::Conflict(size))) => (
            StatusCode::CONFLICT,
            [(CONTENT_TYPE, "text/x.tlog.size")],
            format!("{size}\n"),
        )
            .into_response(),
        Ok(Err(error)) => {
            let status = StatusCode::from_u16(error.status()).expect("a status of ours");
            (status, format!("{error}\n")).into_response()
        }
        // `f` panicked.
        Err(_) => StatusCode::INTERNAL_SERVER_ERROR.into_response(),
    }
}
