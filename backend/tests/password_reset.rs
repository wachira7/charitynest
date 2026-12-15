//! Password reset module: `POST /auth/password/forgot` and `/auth/password/reset`.
//! Run alone with `cargo test --test password_reset`. Needs Postgres.

mod common;

use std::time::Duration;

use axum::{Router, http::StatusCode};
use charitynest_api::state::AppState;
use common::{PASSWORD, api_with_state, get, post, register};
use serde_json::json;
use sqlx::PgPool;

const NEW_PASSWORD: &str = "a brand new passphrase";

async fn forgot(app: &Router, email: &str) -> StatusCode {
    post(
        app,
        "/auth/password/forgot",
        None,
        Some(json!({ "email": email })),
    )
    .await
    .0
}

async fn reset(app: &Router, token: &str, password: &str) -> StatusCode {
    let body = json!({ "token": token, "password": password });
    post(app, "/auth/password/reset", None, Some(body)).await.0
}

async fn login(app: &Router, password: &str) -> StatusCode {
    let body = json!({ "email": "alice@example.org", "password": password });
    post(app, "/auth/login", None, Some(body)).await.0
}

/// Emails are sent in the background, so wait (briefly) for the `n`th one.
async fn wait_for_email(state: &AppState, n: usize) -> charitynest_api::email::Email {
    for _ in 0..100 {
        if let Some(email) = state.mailer.sent().get(n - 1) {
            return email.clone();
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("email #{n} was never sent");
}

/// The token from the reset link in an email body.
fn token_in(body: &str) -> String {
    let start = body.find("token=").expect("link with token") + "token=".len();
    body[start..].split_whitespace().next().unwrap().to_string()
}

#[sqlx::test]
async fn full_reset_flow(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    let old_session = register(&app, "alice@example.org").await;

    assert_eq!(
        forgot(&app, "Alice@Example.org").await,
        StatusCode::ACCEPTED
    );
    let email = wait_for_email(&state, 1).await;
    assert_eq!(email.to, "alice@example.org");
    assert!(
        email.body.contains("http://app.test/reset-password?token="),
        "{}",
        email.body
    );
    let token = token_in(&email.body);

    assert_eq!(
        reset(&app, &token, NEW_PASSWORD).await,
        StatusCode::NO_CONTENT
    );

    // Old password and old sessions no longer work; the new password does.
    assert_eq!(login(&app, PASSWORD).await, StatusCode::UNAUTHORIZED);
    assert_eq!(login(&app, NEW_PASSWORD).await, StatusCode::OK);
    let (status, _) = get(&app, "/auth/me", Some(&old_session)).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);

    // The link works only once.
    assert_eq!(
        reset(&app, &token, "yet another passphrase").await,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test]
async fn unknown_email_gets_the_same_answer_and_no_email(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    register(&app, "alice@example.org").await;

    let (status, known) = post(
        &app,
        "/auth/password/forgot",
        None,
        Some(json!({ "email": "alice@example.org" })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    let (status, unknown) = post(
        &app,
        "/auth/password/forgot",
        None,
        Some(json!({ "email": "nobody@example.org" })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED);
    assert_eq!(
        known, unknown,
        "responses must not reveal whether an account exists"
    );

    wait_for_email(&state, 1).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert_eq!(
        state.mailer.sent().len(),
        1,
        "only the real account gets an email"
    );
}

#[sqlx::test]
async fn a_new_link_cancels_the_previous_one(pool: PgPool) {
    let (app, state) = api_with_state(pool);
    register(&app, "alice@example.org").await;

    forgot(&app, "alice@example.org").await;
    let first = token_in(&wait_for_email(&state, 1).await.body);
    forgot(&app, "alice@example.org").await;
    let second = token_in(&wait_for_email(&state, 2).await.body);

    assert_eq!(
        reset(&app, &first, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        reset(&app, &second, NEW_PASSWORD).await,
        StatusCode::NO_CONTENT
    );
}

#[sqlx::test]
async fn expired_links_and_bad_passwords_are_rejected(pool: PgPool) {
    let (app, state) = api_with_state(pool.clone());
    register(&app, "alice@example.org").await;
    forgot(&app, "alice@example.org").await;
    let token = token_in(&wait_for_email(&state, 1).await.body);

    // Too short: rejected, and the link is still usable afterwards.
    assert_eq!(reset(&app, &token, "short").await, StatusCode::BAD_REQUEST);

    sqlx::query("UPDATE password_resets SET expires_at = now() - interval '1 minute'")
        .execute(&pool)
        .await
        .unwrap();
    assert_eq!(
        reset(&app, &token, NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        reset(&app, "made-up-token", NEW_PASSWORD).await,
        StatusCode::BAD_REQUEST
    );
}

#[sqlx::test]
async fn reset_requests_are_limited_per_email(pool: PgPool) {
    let (app, _state) = api_with_state(pool);
    for _ in 0..3 {
        assert_eq!(
            forgot(&app, "alice@example.org").await,
            StatusCode::ACCEPTED
        );
    }
    assert_eq!(
        forgot(&app, "alice@example.org").await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // Other addresses are unaffected.
    assert_eq!(forgot(&app, "bob@example.org").await, StatusCode::ACCEPTED);
}
