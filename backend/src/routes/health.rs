//! Health checks, used by Docker and later by the AWS load balancer.
//!
//! - `GET /health`       liveness: the process is up (no dependencies touched).
//! - `GET /health/ready` readiness: the process can reach Postgres.

use axum::{Json, Router, extract::State, routing::get};
use serde_json::{Value, json};

use crate::{error::AppError, state::AppState};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/health", get(live))
        .route("/health/ready", get(ready))
}

async fn live() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn ready(State(state): State<AppState>) -> Result<Json<Value>, AppError> {
    // If this query fails, `?` converts the sqlx::Error into AppError::Database,
    // which responds with a 500.
    sqlx::query("SELECT 1").execute(&state.db).await?;
    Ok(Json(json!({ "status": "ok", "database": "ok" })))
}
