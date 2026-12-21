//! Our own `Query` wrapper for query strings (`?limit=20`), used instead of
//! `axum::extract::Query` for the same reason as [`crate::json::Json`]: a bad
//! query string then gets our usual JSON error body instead of plain text.

use axum::extract::{FromRequestParts, rejection::QueryRejection};

use crate::error::AppError;

/// Query-string parameters, e.g. `Query(params): Query<AuditLogParams>`.
#[derive(Debug, FromRequestParts)]
#[from_request(via(axum::extract::Query), rejection(AppError))]
pub struct Query<T>(pub T);

impl From<QueryRejection> for AppError {
    fn from(rejection: QueryRejection) -> Self {
        AppError::InvalidRequest {
            status: rejection.status(),
            message: rejection.body_text(),
        }
    }
}
