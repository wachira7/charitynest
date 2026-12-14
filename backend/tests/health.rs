//! Health module: `GET /health`, `GET /health/ready`.
//! Run alone with `cargo test --test health`. No database needed.

mod common;

use axum::http::StatusCode;
use common::{api_without_db, get};

#[tokio::test]
async fn liveness_returns_ok() {
    let (status, body) = get(&api_without_db(), "/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body["status"], "ok");
}

#[tokio::test]
async fn unknown_route_returns_404() {
    let (status, _) = get(&api_without_db(), "/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}
