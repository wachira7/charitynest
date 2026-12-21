//! Our own `Json` wrapper, used instead of `axum::Json` in every handler.
//!
//! `axum::Json` rejects a bad request body with a *plain-text* response, e.g.
//! `Failed to deserialize the JSON body into the target type: kind: unknown variant`.
//! Every other error from this API is JSON (`{"error": "..."}`), so clients would
//! have to handle two formats. This wrapper extracts exactly like `axum::Json`
//! (`via(axum::Json)`), but turns its rejection into an [`AppError`], which
//! responds with our usual JSON error body. Axum's status codes are kept:
//! 400 malformed JSON, 415 missing `Content-Type: application/json`, 422 valid
//! JSON of the wrong shape (missing field, unknown enum value, ...).

use axum::{
    extract::{FromRequest, rejection::JsonRejection},
    response::{IntoResponse, Response},
};
use serde::{Deserialize, Deserializer, Serialize};

use crate::error::AppError;

/// A JSON request body or response. Use it like `axum::Json`: `Json(req): Json<MyRequest>`.
#[derive(Debug, FromRequest)]
#[from_request(via(axum::Json), rejection(AppError))]
pub struct Json<T>(pub T);

/// Responses: identical to `axum::Json`.
impl<T: Serialize> IntoResponse for Json<T> {
    fn into_response(self) -> Response {
        axum::Json(self.0).into_response()
    }
}

/// Lets the derive above (and `?`) turn axum's rejection into our error type.
impl From<JsonRejection> for AppError {
    fn from(rejection: JsonRejection) -> Self {
        AppError::InvalidRequest {
            status: rejection.status(),
            message: rejection.body_text(),
        }
    }
}

/// For optional fields in PATCH bodies that can also be cleared. Use on an
/// `Option<Option<T>>` field with `#[serde(default, deserialize_with = "crate::json::present")]`:
///
/// - field left out → `None` (keep the current value; `default` does this)
/// - `"field": null` → `Some(None)` (clear it)
/// - `"field": value` → `Some(Some(value))` (set it)
///
/// Plain serde can't tell the first two apart: both become `None`.
pub fn present<'de, T, D>(deserializer: D) -> Result<Option<T>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    T::deserialize(deserializer).map(Some)
}
