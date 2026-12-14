//! HTTP routes. Each feature (tenants, funders, funds, ...) gets its own module
//! exposing a `router()` that is merged in here.

mod health;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new().merge(health::router())
}
