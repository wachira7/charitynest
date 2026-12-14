//! Organisations module: `POST /orgs`, `GET /orgs/{org_id}`, `GET /orgs/{org_id}/members`.
//! Run alone with `cargo test --test orgs`. Needs Postgres (`docker compose up -d postgres`).

mod common;

use axum::http::StatusCode;
use common::{api, create_org, get, post, register};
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

    // A platform admin suspends the organisation (system context, straight to the DB).
    sqlx::query("UPDATE tenants SET suspended_at = now() WHERE id = $1::uuid")
        .bind(&org_id)
        .execute(&pool)
        .await
        .unwrap();

    let (status, _) = get(&app, &format!("/orgs/{org_id}"), Some(&token)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (_, me) = get(&app, "/auth/me", Some(&token)).await;
    assert_eq!(me["organisations"], json!([]));
}
