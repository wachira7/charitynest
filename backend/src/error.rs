//! One error type for every HTTP handler.
//!
//! Handlers return `Result<T, AppError>`. Because `AppError` implements
//! `IntoResponse`, Axum turns an `Err` into a JSON error response for us, and the
//! `?` operator works on anything that converts into `AppError` (see `#[from]`).

use axum::{
    Json,
    http::{HeaderValue, StatusCode, header::RETRY_AFTER},
    response::{IntoResponse, Response},
};
use serde::Serialize;
use utoipa::ToSchema;

#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("{0}")]
    BadRequest(String),

    /// The JSON body or query string couldn't be read (see `crate::json`, `crate::query`).
    /// Keeps axum's status: 400 malformed, 415 wrong content type, 422 wrong shape.
    #[error("{message}")]
    InvalidRequest { status: StatusCode, message: String },

    /// Missing, invalid or expired credentials.
    #[error("unauthorized")]
    Unauthorized,

    /// Signed in, but this role may not do this.
    #[error("forbidden")]
    Forbidden,

    /// Also 403, with a reason the user can act on (e.g. "log in as the invited address").
    #[error("{0}")]
    ForbiddenBecause(String),

    #[error("not found")]
    NotFound,

    /// The request clashes with existing data (e.g. email already registered).
    #[error("{0}")]
    Conflict(String),

    /// Rate limit reached; the client may retry after this many seconds.
    #[error("too many attempts; try again later")]
    TooManyRequests { retry_after_secs: u64 },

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
            AppError::InvalidRequest { status, .. } => *status,
            AppError::Unauthorized => StatusCode::UNAUTHORIZED,
            AppError::Forbidden | AppError::ForbiddenBecause(_) => StatusCode::FORBIDDEN,
            AppError::NotFound => StatusCode::NOT_FOUND,
            AppError::Conflict(_) => StatusCode::CONFLICT,
            AppError::TooManyRequests { .. } => StatusCode::TOO_MANY_REQUESTS,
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
        let mut response = (status, Json(body)).into_response();
        // Tell the client how long to wait (standard `Retry-After` header).
        if let AppError::TooManyRequests { retry_after_secs } = self {
            response
                .headers_mut()
                .insert(RETRY_AFTER, HeaderValue::from(retry_after_secs));
        }
        response
    }
}

/// True if a query failed on the named constraint, e.g. the `tenant_has_admin` trigger.
pub fn is_constraint_violation(err: &sqlx::Error, constraint: &str) -> bool {
    err.as_database_error()
        .is_some_and(|db| db.constraint() == Some(constraint))
}

/// True if a query failed because of a UNIQUE constraint (e.g. duplicate email).
pub fn is_unique_violation(err: &sqlx::Error) -> bool {
    err.as_database_error()
        .is_some_and(|db| db.is_unique_violation())
}
