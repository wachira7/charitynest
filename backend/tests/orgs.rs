//! Organisations module: `POST /orgs`, `GET /orgs/{org_id}`, `GET /orgs/{org_id}/members`.
//! Run alone with `cargo test --test orgs`. Needs Postgres (`docker compose up -d postgres`).

mod common;

use axum::http::{Method, StatusCode};
use common::{api, create_org, get, post, register, send_raw};
use serde_json::json;
use sqlx::PgPool;

#[sqlx::test]
async fn creator_becomes_admin_of_new_org(pool: PgPool) {
    let app = api(pool);
    let token = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &token, "st-mark-parish").await;

    let (status, org) = get(&app, &format!("/orgs/{org_id}"), Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(org["slug"], "st-mark-parish");
    assert_eq!(org["kind"], "religious");

    let (status, members) = get(&app, &format!("/orgs/{org_id}/members"), Some(&token)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(members.as_array().unwrap().len(), 1);
    assert_eq!(members[0]["email"], "alice@example.org");
    assert_eq!(members[0]["role"], "admin");

    let (_, me) = get(&app, "/auth/me", Some(&token)).await;
    assert_eq!(me["organisations"][0]["id"], org_id.as_str());
    assert_eq!(me["organisations"][0]["role"], "admin");
}

#[sqlx::test]
async fn org_slugs_are_unique_and_validated(pool: PgPool) {
    let app = api(pool);
    let token = register(&app, "alice@example.org").await;
    create_org(&app, &token, "st-mark-parish").await;

    for (token, slug, expected) in [
        (Some(token.as_str()), "st-mark-parish", StatusCode::CONFLICT),
        (Some(token.as_str()), "Bad Slug!", StatusCode::BAD_REQUEST),
        (None, "no-token", StatusCode::UNAUTHORIZED),
    ] {
        let body = json!({ "name": "Another", "slug": slug, "kind": "ngo" });
        let (status, _) = post(&app, "/orgs", token, Some(body)).await;
        assert_eq!(status, expected, "{slug}");
    }
}

#[sqlx::test]
async fn non_members_get_404_for_someone_elses_org(pool: PgPool) {
    let app = api(pool);
    let alice = register(&app, "alice@example.org").await;
    let bob = register(&app, "bob@example.org").await;
    let org_id = create_org(&app, &alice, "st-mark-parish").await;

    for path in [format!("/orgs/{org_id}"), format!("/orgs/{org_id}/members")] {
        let (status, _) = get(&app, &path, Some(&bob)).await;
        assert_eq!(status, StatusCode::NOT_FOUND, "{path}");
    }
    // A malformed id is also just "not found".
    let (status, _) = get(&app, "/orgs/not-a-uuid", Some(&alice)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn suspended_org_is_closed_to_members(pool: PgPool) {
    let app = api(pool.clone());
    let token = register(&app, "alice@example.org").await;
    let org_id = create_org(&app, &token, "st-mark-parish").await;

    // Suspended straight in the database (tests/platform.rs does it through the API).
    sqlx::query(
        "UPDATE tenants SET suspended_at = now(), suspension_reason = 'Under review'
         WHERE id = $1::uuid",
    )
    .bind(&org_id)
    .execute(&pool)
    .await
    .unwrap();

    // Members are told why; the organisation is still listed for them, marked.
    let (status, body) = get(&app, &format!("/orgs/{org_id}"), Some(&token)).await;
    assert_eq!(status, StatusCode::FORBIDDEN);
    assert_eq!(
        body["error"],
        "Test Org is suspended: Under review. Contact CharityNest support"
    );
    let (_, me) = get(&app, "/auth/me", Some(&token)).await;
    assert_eq!(me["organisations"][0]["suspended"], true);

    // Outsiders still can't tell it exists.
    let bob = register(&app, "bob@example.org").await;
    let (status, _) = get(&app, &format!("/orgs/{org_id}"), Some(&bob)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
}

#[sqlx::test]
async fn every_org_kind_can_be_used(pool: PgPool) {
    let app = api(pool);
    let token = register(&app, "alice@example.org").await;

    for kind in [
        "religious",
        "ngo",
        "community",
        "foundation",
        "education",
        "health",
        "social_enterprise",
        "other",
    ] {
        let slug = format!("org-{}", kind.replace('_', "-"));
        let body = json!({ "name": "Some Org", "slug": slug, "kind": kind });
        let (status, org) = post(&app, "/orgs", Some(&token), Some(body)).await;
        assert_eq!(status, StatusCode::CREATED, "{kind}: {org}");
        assert_eq!(org["kind"], kind);

        let (_, fetched) = get(
            &app,
            &format!("/orgs/{}", org["id"].as_str().unwrap()),
            Some(&token),
        )
        .await;
        assert_eq!(fetched["kind"], kind, "read back from Postgres");
    }
}

#[sqlx::test]
async fn bad_request_bodies_get_json_errors(pool: PgPool) {
    let app = api(pool);
    let token = register(&app, "alice@example.org").await;
    let json = Some("application/json");

    for (content_type, body, expected, mentions) in [
        // The body from the Swagger screenshot: a kind that doesn't exist.
        (
            json,
            r#"{"name":"GloAdvocates","slug":"glo-advocates","kind":"Legal"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
            "unknown variant `Legal`",
        ),
        (
            json,
            r#"{"name":"GloAdvocates","slug":"glo-advocates"}"#,
            StatusCode::UNPROCESSABLE_ENTITY,
            "missing field `kind`",
        ),
        (json, r#"{"name": "#, StatusCode::BAD_REQUEST, "JSON"),
        (
            None,
            r#"{"name":"GloAdvocates","slug":"glo-advocates","kind":"ngo"}"#,
            StatusCode::UNSUPPORTED_MEDIA_TYPE,
            "Content-Type",
        ),
    ] {
        let (status, response_type, text) = send_raw(
            &app,
            Method::POST,
            "/orgs",
            Some(&token),
            content_type,
            body,
        )
        .await;
        assert_eq!(status, expected, "{body}");
        assert!(
            response_type.starts_with("application/json"),
            "{body}: {response_type}"
        );
        let error: serde_json::Value = serde_json::from_str(&text).unwrap();
        let message = error["error"].as_str().unwrap();
        assert!(message.contains(mentions), "{body}: {message}");
    }
}
