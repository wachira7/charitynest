//! Health checks, used by Docker and later by the AWS load balancer.
//!
//! - `GET /health`       liveness: the process is up (no dependencies touched).
//! - `GET /health/ready` readiness: the process can reach Postgres.

use axum::{Router, extract::State, routing::get};
use serde::Serialize;
use utoipa::ToSchema;

use crate::{
    error::{AppError, ErrorBody},
    json::Json,
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(live))
        .route("/health/ready", get(ready))
}

#[derive(Debug, Serialize, ToSchema)]
pub struct Health {
    #[schema(example = "ok")]
    pub status: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    #[schema(example = "ok")]
    pub database: Option<&'static str>,
}

/// Liveness: the API process is running.
#[utoipa::path(get, path = "/health", tag = "health", responses((status = 200, body = Health)))]
pub async fn live() -> Json<Health> {
    Json(Health {
        status: "ok",
        database: None,
    })
}

/// Readiness: the API can reach its database.
#[utoipa::path(
    get, path = "/health/ready", tag = "health",
    responses(
        (status = 200, body = Health),
        (status = 500, description = "Database unreachable", body = ErrorBody),
    )
)]
pub async fn ready(State(state): State<AppState>) -> Result<Json<Health>, AppError> {
    // If this query fails, `?` converts the sqlx::Error into AppError::Database,
    // which responds with a 500.
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok(Json(Health {
        status: "ok",
        database: Some("ok"),
    }))
}
