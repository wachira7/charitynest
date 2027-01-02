//! API docs module: `GET /openapi.json` and Swagger UI at `/docs`.
//! Run alone with `cargo test --test docs`. No database needed.

mod common;

use axum::http::{Method, StatusCode};
use common::{api_without_db, get, send_raw};

#[tokio::test]
async fn openapi_document_lists_the_endpoints() {
    let (status, doc) = get(&api_without_db(), "/openapi.json", None).await;
    assert_eq!(status, StatusCode::OK);
    for path in [
        "/health",
        "/auth/register",
        "/auth/login",
        "/auth/logout",
        "/auth/me",
        "/auth/password/forgot",
        "/auth/password/reset",
        "/orgs",
        "/orgs/{org_id}",
        "/orgs/{org_id}/members",
        "/orgs/{org_id}/approval-threshold",
        "/orgs/{org_id}/audit-log",
        "/currencies",
        "/orgs/{org_id}/funders",
        "/orgs/{org_id}/funders/{funder_id}",
        "/orgs/{org_id}/transactions",
        "/orgs/{org_id}/transactions/{transaction_id}",
        "/orgs/{org_id}/transactions/{transaction_id}/approve",
        "/orgs/{org_id}/transactions/{transaction_id}/reject",
        "/orgs/{org_id}/transactions/{transaction_id}/withdraw",
        "/orgs/{org_id}/transactions/{transaction_id}/reverse",
        "/orgs/{org_id}/summary",
        "/orgs/{org_id}/anchors",
        "/orgs/{org_id}/transactions/{transaction_id}/proof",
        "/platform/stats",
        "/platform/orgs",
        "/platform/orgs/{org_id}",
        "/platform/orgs/{org_id}/suspend",
        "/platform/orgs/{org_id}/restore",
        "/platform/staff",
        "/platform/staff/{user_id}",
        "/platform/audit-log",
        "/orgs/{org_id}/members/{user_id}",
        "/orgs/{org_id}/invitations",
        "/orgs/{org_id}/invitations/{invitation_id}",
        "/invitations/preview",
        "/invitations/accept",
    ] {
        assert!(
            doc["paths"][path].is_object(),
            "missing {path} in OpenAPI doc"
        );
    }
    assert!(doc["components"]["securitySchemes"]["bearer"].is_object());
}

#[tokio::test]
async fn swagger_ui_is_served() {
    // `get` parses JSON; Swagger UI is HTML, so only the status matters here.
    let (status, _) = get(&api_without_db(), "/docs/", None).await;
    assert_eq!(status, StatusCode::OK);
}

#[tokio::test]
async fn swagger_ui_remembers_the_token_across_reloads() {
    // Swagger UI reads its settings from this script; `persistAuthorization` keeps
    // the token entered under "Authorize" in the browser's localStorage.
    let (status, _, script) = send_raw(
        &api_without_db(),
        Method::GET,
        "/docs/swagger-initializer.js",
        None,
        None,
        "",
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert!(
        script.contains(r#""persistAuthorization": true"#),
        "{script}"
    );
    assert!(script.contains("/openapi.json"), "{script}");
}
