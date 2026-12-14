//! HTTP routes. Each feature gets its own module exposing a `router()` that is
//! merged in here, and its handlers are listed in `openapi.rs` for the docs.

pub mod auth;
pub mod health;
pub mod orgs;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(health::router())
        .merge(auth::router())
        .merge(orgs::router())
}
