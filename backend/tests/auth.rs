//! Auth module: register, login, logout, `/auth/me`.
//! Run alone with `cargo test --test auth`. Needs Postgres (`docker compose up -d postgres`).

mod common;

use axum::http::StatusCode;
use common::{PASSWORD, api, get, post, register};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test]
async fn register_login_me_logout(pool: PgPool) {
    let app = api(pool);

    let token = register(&app, "Alice@Example.org").await;
    let (status, me) = get(&app, "/auth/me", Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        me["user"]["email"], "alice@example.org",
        "email is normalised"
    );
    assert_eq!(me["organisations"], json!([]));

    // Login works with any letter case and issues a fresh token.
    let (status, login) = post(
        &app,
        "/auth/login",
        None,
        Some(json!({ "email": "ALICE@example.org", "password": PASSWORD })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token2 = login["token"].as_str().unwrap();
    assert_ne!(token2, token);

    // Logging out ends that session only.
    let (status, _) = post(&app, "/auth/logout", Some(&token), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = get(&app, "/auth/me", Some(&token)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get(&app, "/auth/me", Some(token2)).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn register_rejects_duplicates_and_bad_input(pool: PgPool) {
    let app = api(pool);
    register(&app, "alice@example.org").await;

    for (email, password, expected) in [
        ("ALICE@example.org", PASSWORD, StatusCode::CONFLICT),
        ("bob@example.org", "short", StatusCode::BAD_REQUEST),
        ("not-an-email", PASSWORD, StatusCode::BAD_REQUEST),
    ] {
        let body = json!({ "name": "Someone", "email": email, "password": password });
        let (status, _) = post(&app, "/auth/register", None, Some(body)).await;
        assert_eq!(status, expected, "{email} / {password}");
    }
}

#[sqlx::test]
async fn login_rejects_wrong_password_and_unknown_email(pool: PgPool) {
    let app = api(pool);
    register(&app, "alice@example.org").await;

    for (email, password) in [
        ("alice@example.org", "wrong password here"),
        ("nobody@example.org", PASSWORD),
    ] {
        let body = json!({ "email": email, "password": password });
        let (status, body) = post(&app, "/auth/login", None, Some(body)).await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Same message either way: don't reveal which emails exist.
        assert_eq!(body["error"], "unauthorized");
    }
}

#[sqlx::test]
async fn missing_or_bogus_token_is_rejected(pool: PgPool) {
    let app = api(pool);
    let (status, _) = get(&app, "/auth/me", None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = get(&app, "/auth/me", Some("made-up-token")).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}
