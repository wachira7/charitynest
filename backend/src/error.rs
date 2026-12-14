//! One error type for every HTTP handler.
//!
//! Handlers return `Result<T, AppError>`. Because `AppError` implements
//! `IntoResponse`, Axum turns an `Err` into a JSON error response for us, and the
//! `?` operator works on anything that converts into `AppError` (see `#[from]`).

use axum::{
    Json,
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde_json::json;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("not found")]
    NotFound,

    #[error("{0}")]
    BadRequest(String),

    /// Any database failure. `#[from]` lets `?` convert a `sqlx::Error` automatically.
    #[error("database error")]
    Database(#[from] sqlx::Error),
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match &self {
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Database(e) => {
                // Log the real cause server-side; never send it to the client.
                tracing::error!(error = %e, "database error");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        (status, Json(json!({ "error": self.to_string() }))).into_response()
    }
}
