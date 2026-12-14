//! End-to-end HTTP tests: real router, real Postgres (a fresh database per test),
//! requests sent in memory. Needs `docker compose up -d postgres`.

use axum::{
    Router,
    body::Body,
    http::{Method, Request, StatusCode, header},
};
use charitynest_api::{app, state::AppState};
use http_body_util::BodyExt;
use serde_json::{Value, json};
use sqlx::PgPool;
use tower::ServiceExt;

/// Sends one request and returns the status and the JSON body (Null if empty).
async fn send(
    app: &Router,
    method: Method,
    uri: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = Request::builder().method(method).uri(uri);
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

/// Registers a user and returns their token.
async fn register(app: &Router, email: &str) -> String {
    let (status, body) = send(
        app,
        Method::POST,
        "/auth/register",
        None,
        Some(json!({ "name": "Test User", "email": email, "password": "correct horse battery" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["token"].as_str().unwrap().to_string()
}

/// Creates an organisation as `token` and returns its id.
async fn create_org(app: &Router, token: &str, slug: &str) -> String {
    let (status, body) = send(
        app,
        Method::POST,
        "/orgs",
        Some(token),
        Some(json!({ "name": "Test Org", "slug": slug, "kind": "religious" })),
    )
    .await;
    assert_eq!(status, StatusCode::CREATED, "{body}");
    body["id"].as_str().unwrap().to_string()
}

#[sqlx::test]
async fn register_login_me_logout(pool: PgPool) {
    let app = app(AppState { db: pool });

    let token = register(&app, "Alice@Example.org").await;
    let (status, me) = send(&app, Method::GET, "/auth/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(
        me["user"]["email"], "alice@example.org",
        "email is normalised"
    );
    assert_eq!(me["organisations"], json!([]));

    // Login works with any letter case and issues a fresh token.
    let (status, login) = send(
        &app,
        Method::POST,
        "/auth/login",
        None,
        Some(json!({ "email": "ALICE@example.org", "password": "correct horse battery" })),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    let token2 = login["token"].as_str().unwrap();
    assert_ne!(token2, token);

    // Logging out ends that session only.
    let (status, _) = send(&app, Method::POST, "/auth/logout", Some(&token), None).await;
    assert_eq!(status, StatusCode::NO_CONTENT);
    let (status, _) = send(&app, Method::GET, "/auth/me", Some(&token), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&app, Method::GET, "/auth/me", Some(token2), None).await;
    assert_eq!(status, StatusCode::OK);
}

#[sqlx::test]
async fn register_rejects_duplicates_and_bad_input(pool: PgPool) {
    let app = app(AppState { db: pool });
    register(&app, "alice@example.org").await;

    let attempt = |email: &str, password: &str| json!({ "name": "Someone", "email": email, "password": password });
    let (status, _) = send(
        &app,
        Method::POST,
        "/auth/register",
        None,
        Some(attempt("ALICE@example.org", "correct horse battery")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);

    let (status, _) = send(
        &app,
        Method::POST,
        "/auth/register",
        None,
        Some(attempt("bob@example.org", "short")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);

    let (status, _) = send(
        &app,
        Method::POST,
        "/auth/register",
        None,
        Some(attempt("not-an-email", "correct horse battery")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
}

#[sqlx::test]
async fn login_rejects_wrong_password_and_unknown_email(pool: PgPool) {
    let app = app(AppState { db: pool });
    register(&app, "alice@example.org").await;

    for (email, password) in [
        ("alice@example.org", "wrong password here"),
        ("nobody@example.org", "correct horse battery"),
    ] {
        let (status, body) = send(
            &app,
            Method::POST,
            "/auth/login",
            None,
            Some(json!({ "email": email, "password": password })),
        )
        .await;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        // Same message either way: don't reveal which emails exist.
        assert_eq!(body["error"], "unauthorized");
    }
}

#[sqlx::test]
async fn missing_or_bogus_token_is_rejected(pool: PgPool) {
    let app = app(AppState { db: pool });
    let (status, _) = send(&app, Method::GET, "/auth/me", None, None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _) = send(&app, Method::GET, "/auth/me", Some("made-up-token"), None).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn creator_becomes_admin_of_new_org(pool: PgPool) {
    let app = app(AppState { db: pool });
    let token = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &token, "st-mark-parish").await;

    let (status, org) = send(
        &app,
        Method::GET,
        &format!("/orgs/{org_id}"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(org["slug"], "st-mark-parish");
    assert_eq!(org["kind"], "religious");

    let (status, members) = send(
        &app,
        Method::GET,
        &format!("/orgs/{org_id}/members"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members.as_array().unwrap().len(), 1);
    assert_eq!(members[0]["email"], "alice@example.org");
    assert_eq!(members[0]["role"], "admin");

    let (_, me) = send(&app, Method::GET, "/auth/me", Some(&token), None).await;
    assert_eq!(me["organisations"][0]["id"], org_id.as_str());
    assert_eq!(me["organisations"][0]["role"], "admin");
}

#[sqlx::test]
async fn org_slugs_are_unique_and_validated(pool: PgPool) {
    let app = app(AppState { db: pool });
    let token = register(&app, "alice@example.org").await;
    create_org(&app, &token, "st-mark-parish").await;

    let org = |slug: &str| json!({ "name": "Another", "slug": slug, "kind": "ngo" });
    let (status, _) = send(
        &app,
        Method::POST,
        "/orgs",
        Some(&token),
        Some(org("st-mark-parish")),
    )
    .await;
    assert_eq!(status, StatusCode::CONFLICT);
    let (status, _) = send(
        &app,
        Method::POST,
        "/orgs",
        Some(&token),
        Some(org("Bad Slug!")),
    )
    .await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    let (status, _) = send(&app, Method::POST, "/orgs", None, Some(org("no-token"))).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
}

#[sqlx::test]
async fn non_members_get_404_for_someone_elses_org(pool: PgPool) {
    let app = app(AppState { db: pool });
    let alice = register(&app, "alice@example.org").await;
    let bob = register(&app, "bob@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    for path in [format!("/orgs/{org_id}"), format!("/orgs/{org_id}/members")] {
        let (status, _) = send(&app, Method::GET, &path, Some(&bob), None).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    // A malformed id is also just "not found".
    let (status, _) = send(&app, Method::GET, "/orgs/not-a-uuid", Some(&alice), None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn suspended_org_is_closed_to_members(pool: PgPool) {
    let app = app(AppState { db: pool.clone() });
    let token = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &token, "st-mark-parish").await;

    sqlx::query("UPDATE tenants SET suspended_at = now() WHERE id = $1::uuid")
        .bind(&org_id)
        .execute(&pool)
        .await
        .unwrap();

    let (status, _) = send(
        &app,
        Method::GET,
        &format!("/orgs/{org_id}"),
        Some(&token),
        None,
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, me) = send(&app, Method::GET, "/auth/me", Some(&token), None).await;
    assert_eq!(me["organisations"], json!([]));
}

#[sqlx::test]
async fn openapi_document_lists_the_endpoints(pool: PgPool) {
    let app = app(AppState { db: pool });
    let (status, doc) = send(&app, Method::GET, "/openapi.json", None, None).await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/auth/register",
        "/auth/login",
        "/orgs",
        "/orgs/{org_id}/members",
    ] {
        assert!(
            doc["paths"][path].is_object(),
            "missing {path} in OpenAPI doc"
        );
    }
    assert!(doc["components"]["securitySchemes"]["bearer"].is_object());
}
