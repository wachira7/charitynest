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
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),

    /// Missing, invalid or expired credentials.
    #[error("unauthorized")]
    Unauthorized,

    /// Signed in, but this role may not do this.
    #[error("forbidden")]
    Forbidden,

    #[error("not found")]
    NotFound,

    /// The request clashes with existing data (e.g. email already registered).
    #[error("{0}")]
    Conflict(String),

    /// Any database failure. `#[from]` lets `?` convert a `sqlx::Error` automatically.
    #[error("internal server error")]
    Database(#[from] sqlx::Error),

    /// Any other unexpected failure; the message is logged, never sent to the client.
    #[error("internal server error")]
    Internal(String),
}

/// The JSON body of every error response.
#[derive(Debug, Serialize, ToSchema)]
pub struct ErrorBody {
    pub error: String,
}

impl IntoResponse for AppError {
    fn into_response(self) -> Response {
        let status = match &self {
            AppError::BadRequest(_) => StatusCode::BAD_REQUEST,
            AppError::Unauthorized => StatusCode::UNAUTHORIZED,
            AppError::Forbidden => StatusCode::FORBIDDEN,
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::Database(e) => {
                // Log the real cause server-side; never send it to the client.
                tracing::error!(error = %e, "database error");
                StatusCode::INTERNAL_SERVER_ERROR
            }
            AppError::Internal(msg) => {
                tracing::error!(error = %msg, "internal error");
                StatusCode::INTERNAL_SERVER_ERROR
            }
        };
        let body = ErrorBody {
            error: self.to_string(),
        };
        (status, Json(body)).into_response()
    }
}

/// True if a query failed because of a UNIQUE constraint (e.g. duplicate email).
pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .is_some_and(|db| db.is_unique_violation())
}
