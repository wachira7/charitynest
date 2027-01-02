//! CharityNest API as a library: `main.rs` runs it, and the integration tests in
//! `tests/` build the same router without starting a real server.

pub mod anchoring;
pub mod audit;
pub mod auth;
pub mod config;
pub mod currency;
pub mod db;
pub mod email;
pub mod error;
pub mod json;
pub mod maintenance;
pub mod openapi;
pub mod query;
pub mod rate_limit;
pub mod roles;
pub mod routes;
pub mod state;
pub mod validate;

use axum::Router;
use tower_http::trace::TraceLayer;
use utoipa::OpenApi;
use utoipa_swagger_ui::{Config, SwaggerUi};

use state::AppState;

/// Builds the full application: all routes, API docs and middleware, bound to `state`.
pub fn app(state: AppState) -> Router {
    routes::router()
        .merge(
            SwaggerUi::new("/docs")
                .url("/openapi.json", openapi::ApiDoc::openapi())
                // Keep the token from "Authorize" across page reloads (browser localStorage).
                .config(Config::default().persist_authorization(true)),
        )
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}
