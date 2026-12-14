//! Integration tests: they build the real router and send requests to it in memory,
//! without opening a port. `connect_lazy` creates a pool that only connects on first
//! use, so routes that don't touch Postgres can be tested without a database.

use axum::{
    body::Body,
    http::{Request, StatusCode},
};
use charitynest_api::{app, state::AppState};
use http_body_util::BodyExt;
use sqlx::postgres::PgPoolOptions;
use tower::ServiceExt; // brings `oneshot` into scope

fn test_app() -> axum::Router {
    let db = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@localhost:1/unused")
        .expect("lazy pool");
    app(AppState { db })
}

#[tokio::test]
async fn liveness_returns_ok() {
    let res = test_app()
        .oneshot(Request::get("/health").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(res.status(), StatusCode::OK);
    let body = res.into_body().collect().await.unwrap().to_bytes();
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(json["status"], "ok");
}

#[tokio::test]
async fn unknown_route_returns_404() {
    let res = test_app()
        .oneshot(Request::get("/nope").body(Body::empty()).unwrap())
        .await
        .unwrap();

    assert_eq!(res.status(), StatusCode::NOT_FOUND);
}
