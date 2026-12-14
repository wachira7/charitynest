//! CharityNest API as a library: `main.rs` runs it, and the integration tests in
//! `tests/` build the same router without starting a real server.

pub mod config;
pub mod db;
pub mod error;
pub mod roles;
pub mod routes;
pub mod state;

use axum::Router;
use tower_http::trace::TraceLayer;

use state::AppState;

/// Builds the full application: all routes plus middleware, bound to `state`.
pub fn app(state: AppState) -> Router {
    routes::router()
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
