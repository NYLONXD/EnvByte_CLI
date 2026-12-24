//! Encrypted environment files: push, pull, history and rollback.
//!
//! The server treats every payload as opaque bytes. Its only guarantees are
//! that the caller may write, that the payload is bounded, that it was
//! encrypted under the project's current key, and that it was edited from the
//! file's current version.

pub mod dto;
pub mod handlers;
pub mod quota;
pub mod service;

use axum::{
    extract::DefaultBodyLimit,
    routing::{get, post},
    Router,
};

use crate::state::AppState;

pub fn routes() -> Router<AppState> {
    Router::new()
        .route(
            "/users/me/env",
            post(handlers::push)
                .layer(DefaultBodyLimit::max(service::MAX_PUSH_BODY))
                .get(handlers::pull),
        )
        .route("/projects/{project_id}/commits", get(handlers::history))
        .route(
            "/projects/{project_id}/commits/{commit_id}",
            get(handlers::commit),
        )
}
