//! API docs module: `GET /openapi.json` and Swagger UI at `/docs`.
//! Run alone with `cargo test --test docs`. No database needed.

mod common;

use axum::http::StatusCode;
use common::{api_without_db, get};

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
