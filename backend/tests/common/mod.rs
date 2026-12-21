//! Helpers shared by the integration test files.
//!
//! Each file in `tests/` is compiled as its own test program and pulls this in with
//! `mod common;`. Not every file uses every helper, hence `allow(dead_code)`.
//! (A folder with `mod.rs` rather than `tests/common.rs`, so Cargo doesn't treat
//! it as a test file of its own.)

#![allow(dead_code)]

use std::{net::SocketAddr, time::Duration};

use axum::{
    Router,
    body::Body,
    extract::ConnectInfo,
    http::{Method, Request, StatusCode, header},
};
use charitynest_api::{app, email::Email, state::AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::{PgPool, postgres::PgPoolOptions};
use tower::ServiceExt; // brings `oneshot` into scope

pub const PASSWORD: &str = "correct horse battery";

/// The IP that test requests come from, unless a test picks another with `send_from`.
pub const TEST_IP: &str = "203.0.113.10";

/// The app on a real (per-test) database from `#[sqlx::test]`.
pub fn api(pool: PgPool) -> Router {
    app(AppState::for_tests(pool))
}

/// Like [`api`], but also returns the state, e.g. to read emails with `state.mailer.sent()`.
pub fn api_with_state(pool: PgPool) -> (Router, AppState) {
    let state = AppState::for_tests(pool);
    (app(state.clone()), state)
}

/// The app with a pool that never connects: for routes that don't touch Postgres.
pub fn api_without_db() -> Router {
    let db = PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@localhost:1/unused")
        .expect("lazy pool");
    app(AppState::for_tests(db))
}

/// Sends one request in memory and returns the status and JSON body (Null if empty).
pub async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send_from(app, TEST_IP, method, uri, token, body).await
}

/// Like [`send`], but as if the client's IP were `ip`.
pub async fn send_from(
    app: &Router,
    ip: &str,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
    // What `into_make_service_with_connect_info` provides for real connections.
    let addr: SocketAddr = format!("{ip}:40000").parse().expect("test IP");
    req = req.extension(ConnectInfo(addr));
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    let req = match body {
        Some(body) => req
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string())),
        None => req.body(Body::empty()),
    }
    .unwrap();

    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or(Value::Null)
    };
    (status, json)
}

pub async fn get(app: &Router, uri: &str, token: Option<&str>) -> (StatusCode, Value) {
    send(app, Method::GET, uri, token, None).await
}

pub async fn post(
    app: &Router,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    send(app, Method::POST, uri, token, body).await
}

/// Registers a user and returns their session token.
pub async fn register(app: &Router, email: &str) -> String {
    let (status, body) = post(
        app,
        "/auth/register",
        None,
        Some(json!({ "name": "Test User", "email": email, "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["token"].as_str().unwrap().to_string()
}

/// Creates an organisation as `token` (who becomes its admin) and returns its id.
pub async fn create_org(app: &Router, token: &str, slug: &str) -> String {
    let (status, body) = post(
        app,
        "/orgs",
        Some(token),
        Some(json!({ "name": "Test Org", "slug": slug, "kind": "religious" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_string()
}

/// Sends a request with a raw body and optional content type, and returns the status,
/// the `Content-Type` header and the body as text. For malformed bodies and non-JSON pages.
pub async fn send_raw(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    content_type: Option<&str>,
    body: &str,
) -> (StatusCode, String, String) {
    let addr: SocketAddr = format!("{TEST_IP}:40000").parse().expect("test IP");
    let mut req = Request::builder()
        .method(method)
        .uri(uri)
        .extension(ConnectInfo(addr));
    if let Some(token) = token {
        req = req.header(header::AUTHORIZATION, format!("Bearer {token}"));
    }
    if let Some(content_type) = content_type {
        req = req.header(header::CONTENT_TYPE, content_type);
    }
    let req = req.body(Body::from(body.to_string())).unwrap();

    let res = app.clone().oneshot(req).await.unwrap();
    let status = res.status();
    let content_type = res
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    (
        status,
        content_type,
        String::from_utf8_lossy(&bytes).into_owned(),
    )
}

/// Emails are sent in the background, so wait (briefly) for the `n`th one.
pub async fn wait_for_email(state: &AppState, n: usize) -> Email {
    for _ in 0..100 {
        if let Some(email) = state.mailer.sent().get(n - 1) {
            return email.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("email #{n} was never sent");
}

/// The token from the link in an email body.
pub fn token_in(body: &str) -> String {
    let start = body.find("token=").expect("link with token") + "token=".len();
    body[start..].split_whitespace().next().unwrap().to_string()
}

/// Registers `email` and adds them to `org_id` with `role`, straight in the database
/// (joining through an invitation is covered by `tests/invitations.rs`).
/// Returns their session token and user id.
pub async fn add_member(
    app: &Router,
    pool: &PgPool,
    org_id: &str,
    email: &str,
    role: &str,
) -> (String, String) {
    let token = register(app, email).await;
    let (_, me) = get(app, "/auth/me", Some(&token)).await;
    let user_id = me["user"]["id"].as_str().unwrap().to_string();
    sqlx::query(
        "INSERT INTO memberships (tenant_id, user_id, role)
         VALUES ($1::uuid, $2::uuid, $3::tenant_role)",
    )
    .bind(org_id)
    .bind(&user_id)
    .bind(role)
    .execute(pool)
    .await
    .unwrap();
    (token, user_id)
}
