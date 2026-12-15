//! Auth module: register, login, logout, `/auth/me`, rate limiting, breached passwords.
//! Run alone with `cargo test --test auth`. Needs Postgres (`docker compose up -d postgres`).

mod common;

use axum::http::{Method, StatusCode};
use charitynest_api::{auth::pwned::PwnedPasswords, rate_limit, state::AppState};
use common::{PASSWORD, TEST_IP, api, get, post, register};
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

// ---------------------------------------------------------------------------
// Rate limiting
// ---------------------------------------------------------------------------

async fn login_attempt(app: &axum::Router, ip: &str, password: &str) -> StatusCode {
    let body = json!({ "email": "alice@example.org", "password": password });
    common::send_from(app, ip, Method::POST, "/auth/login", None, Some(body))
        .await
        .0
}

#[sqlx::test]
async fn login_locks_after_five_failures_for_that_account_and_ip(pool: PgPool) {
    let app = api(pool);
    register(&app, "alice@example.org").await;

    for _ in 0..5 {
        assert_eq!(
            login_attempt(&app, TEST_IP, "wrong password!").await,
            StatusCode::UNAUTHORIZED
        );
    }
    // Locked now, even with the right password.
    assert_eq!(
        login_attempt(&app, TEST_IP, PASSWORD).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    // The real owner, from another IP, is not locked out.
    assert_eq!(
        login_attempt(&app, "198.51.100.7", PASSWORD).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn successful_login_resets_the_failure_count(pool: PgPool) {
    let app = api(pool);
    register(&app, "alice@example.org").await;

    for _ in 0..4 {
        login_attempt(&app, TEST_IP, "wrong password!").await;
    }
    assert_eq!(login_attempt(&app, TEST_IP, PASSWORD).await, StatusCode::OK);
    for _ in 0..4 {
        assert_eq!(
            login_attempt(&app, TEST_IP, "wrong password!").await,
            StatusCode::UNAUTHORIZED
        );
    }
}

#[sqlx::test]
async fn too_many_failures_from_one_ip_blocks_that_ip(pool: PgPool) {
    let app = api(pool.clone());
    register(&app, "alice@example.org").await;
    // 50 failures against various accounts from one IP (password spraying).
    for _ in 0..rate_limit::LOGIN_FAILURES_PER_IP.max {
        rate_limit::record(&pool, &rate_limit::LOGIN_FAILURES_PER_IP, TEST_IP)
            .await
            .unwrap();
    }
    assert_eq!(
        login_attempt(&app, TEST_IP, PASSWORD).await,
        StatusCode::TOO_MANY_REQUESTS
    );
    assert_eq!(
        login_attempt(&app, "198.51.100.7", PASSWORD).await,
        StatusCode::OK
    );
}

#[sqlx::test]
async fn registrations_are_limited_per_ip(pool: PgPool) {
    let app = api(pool.clone());
    for _ in 0..rate_limit::REGISTRATIONS_PER_IP.max {
        rate_limit::record(&pool, &rate_limit::REGISTRATIONS_PER_IP, TEST_IP)
            .await
            .unwrap();
    }
    let body = json!({ "name": "Spammer", "email": "s@example.org", "password": PASSWORD });
    let (status, err) = post(&app, "/auth/register", None, Some(body)).await;
    assert_eq!(status, StatusCode::TOO_MANY_REQUESTS);
    assert_eq!(err["error"], "too many attempts; try again later");
}

// ---------------------------------------------------------------------------
// Breached-password check (against a fake Have I Been Pwned server)
// ---------------------------------------------------------------------------

/// Starts a local HTTP server that answers like the Pwned Passwords range API and
/// lists `breached` as seen 12345 times. Returns its base URL.
async fn fake_pwned_api(breached: &str) -> String {
    use sha1::{Digest, Sha1};
    let hash: String = Sha1::digest(breached.as_bytes())
        .iter()
        .map(|b| format!("{b:02X}"))
        .collect();
    let (prefix, suffix) = hash.split_at(5);
    let (prefix, suffix) = (prefix.to_string(), suffix.to_string());

    let router = axum::Router::new().route(
        "/range/{prefix}",
        axum::routing::get(
            move |axum::extract::Path(asked): axum::extract::Path<String>| {
                let body = if asked == prefix {
                    format!("0000000000000000000000000000000000A:0\r\n{suffix}:12345\r\n")
                } else {
                    "0000000000000000000000000000000000A:0\r\n".to_string()
                };
                async move { body }
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    url
}

fn app_with_pwned(pool: PgPool, url: &str) -> axum::Router {
    let mut state = AppState::for_tests(pool);
    state.pwned = PwnedPasswords::api(url).unwrap();
    charitynest_api::app(state)
}

#[sqlx::test]
async fn breached_passwords_are_rejected_at_registration(pool: PgPool) {
    let app = app_with_pwned(pool, &fake_pwned_api("password12345").await);

    let body =
        json!({ "name": "Alice", "email": "alice@example.org", "password": "password12345" });
    let (status, err) = post(&app, "/auth/register", None, Some(body)).await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert!(
        err["error"].as_str().unwrap().contains("data breach"),
        "{err}"
    );

    // A password that isn't listed is accepted.
    let body = json!({ "name": "Alice", "email": "alice@example.org", "password": PASSWORD });
    let (status, _) = post(&app, "/auth/register", None, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
}

#[sqlx::test]
async fn breach_check_outage_does_not_block_sign_up(pool: PgPool) {
    // Nothing listens on port 1: the check fails, and sign-up still works.
    let app = app_with_pwned(pool, "http://127.0.0.1:1");
    let body = json!({ "name": "Alice", "email": "alice@example.org", "password": PASSWORD });
    let (status, _) = post(&app, "/auth/register", None, Some(body)).await;
    assert_eq!(status, StatusCode::CREATED);
}
