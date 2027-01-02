//! HTTP routes. Each feature gets its own module exposing a `router()` that is
//! merged in here, and its handlers are listed in `openapi.rs` for the docs.

pub mod anchors;
pub mod audit_log;
pub mod auth;
pub mod funders;
pub mod health;
pub mod invitations;
pub mod members;
pub mod orgs;
pub mod password_reset;
pub mod platform;
pub mod transactions;

use axum::Router;

use crate::state::AppState;

pub fn router() -> Router<AppState> {
    Router::new()
        .merge(health::router())
        .merge(auth::router())
        .merge(password_reset::router())
        .merge(orgs::router())
        .merge(invitations::router())
        .merge(members::router())
        .merge(audit_log::router())
        .merge(anchors::router())
        .merge(funders::router())
        .merge(transactions::router())
        .merge(platform::router())
}
