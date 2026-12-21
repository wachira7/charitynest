//! "Forgot password" flow, in two steps:
//!
//! 1. `POST /auth/password/forgot` with an email. If an account exists, a one-time
//!    link valid for 1 hour is emailed. The response is identical either way, so
//!    this endpoint can't be used to find out who has an account.
//! 2. `POST /auth/password/reset` with the token from the link and a new password.
//!    The token is used up, and every session of that user is logged out.

use axum::{Router, extract::State, http::StatusCode, routing::post};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::{ClientIp, password, session},
    email::Email,
    error::{AppError, ErrorBody},
    json::Json,
    rate_limit::{self, PASSWORD_RESETS_PER_EMAIL, PASSWORD_RESETS_PER_IP},
    state::AppState,
    validate,
};

/// How long a reset link stays valid.
pub const RESET_TTL_MINUTES: i32 = 60;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/auth/password/forgot", post(forgot_password))
        .route("/auth/password/reset", post(reset_password))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ForgotPasswordRequest {
    #[schema(example = "alice@example.org")]
    pub email: String,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct ForgotPasswordResponse {
    #[schema(example = "If an account exists for that email, a reset link has been sent.")]
    pub message: &'static str,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ResetPasswordRequest {
    /// The `token` from the emailed link.
    pub token: String,
    #[schema(example = "a brand new passphrase")]
    pub password: String,
}

/// Email a password-reset link, if an account exists for the address.
#[utoipa::path(
    post, path = "/auth/password/forgot", tag = "auth",
    request_body = ForgotPasswordRequest,
    responses(
        (status = 202, description = "Accepted (same answer whether or not the account exists)", body = ForgotPasswordResponse),
        (status = 400, description = "Invalid email", body = ErrorBody),
        (status = 429, description = "Too many reset requests", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn forgot_password(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<ForgotPasswordRequest>,
) -> Result<(StatusCode, Json<ForgotPasswordResponse>), AppError> {
    let email = validate::email(&req.email)?;

    // Limits apply whether or not the account exists, so they reveal nothing.
    rate_limit::check(&state.db, &PASSWORD_RESETS_PER_EMAIL, &email).await?;
    rate_limit::check(&state.db, &PASSWORD_RESETS_PER_IP, &ip).await?;
    rate_limit::record(&state.db, &PASSWORD_RESETS_PER_EMAIL, &email).await?;
    rate_limit::record(&state.db, &PASSWORD_RESETS_PER_IP, &ip).await?;

    let user: Option<(Uuid, String)> =
        sqlx::query_as("SELECT id, name FROM users WHERE lower(email) = $1")
            .bind(&email)
            .fetch_optional(&state.db)
            .await?;

    if let Some((user_id, name)) = user {
        let token = session::generate_token();

        let mut tx = state.db.begin().await?;
        // Only the newest link works: requesting another cancels earlier ones.
        sqlx::query("DELETE FROM password_resets WHERE user_id = $1 AND used_at IS NULL")
            .bind(user_id)
            .execute(&mut *tx)
            .await?;
        sqlx::query(
            "INSERT INTO password_resets (token_hash, user_id, expires_at)
             VALUES ($1, $2, now() + make_interval(mins => $3))",
        )
        .bind(session::hash_token(&token))
        .bind(user_id)
        .bind(RESET_TTL_MINUTES)
        .execute(&mut *tx)
        .await?;
        tx.commit().await?;

        let link = format!("{}/reset-password?token={token}", state.settings.app_url);
        // In the background, so the response time doesn't reveal that the account exists.
        state.mailer.send_in_background(Email {
            to: email,
            subject: "Reset your CharityNest password".into(),
            body: format!(
                "Hello {name},\n\n\
                 Someone asked to reset the password for your CharityNest account.\n\
                 To choose a new password, open this link (valid for {RESET_TTL_MINUTES} minutes):\n\n\
                 {link}\n\n\
                 If this wasn't you, ignore this email; your password stays the same.\n"
            ),
        });
    }

    Ok((
        StatusCode::ACCEPTED,
        Json(ForgotPasswordResponse {
            message: "If an account exists for that email, a reset link has been sent.",
        }),
    ))
}

/// Set a new password using the token from a reset link. Logs out every session.
#[utoipa::path(
    post, path = "/auth/password/reset", tag = "auth",
    request_body = ResetPasswordRequest,
    responses(
        (status = 204, description = "Password changed; log in with the new password"),
        (status = 400, description = "Invalid/expired link, or unacceptable password", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn reset_password(
    State(state): State<AppState>,
    Json(req): Json<ResetPasswordRequest>,
) -> Result<StatusCode, AppError> {
    password::validate_new(&state.pwned, &req.password).await?;
    let new_hash = password::hash(req.password).await?;
    let token_hash = session::hash_token(req.token.trim());

    let mut tx = state.db.begin().await?;
    // `FOR UPDATE` locks the row, so two simultaneous requests can't both use one token.
    let user_id: Uuid = sqlx::query_scalar(
        "SELECT user_id FROM password_resets
         WHERE token_hash = $1 AND used_at IS NULL AND expires_at > now()
         FOR UPDATE",
    )
    .bind(&token_hash)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| AppError::BadRequest("this reset link is invalid or has expired".into()))?;

    sqlx::query("UPDATE users SET password_hash = $1 WHERE id = $2")
        .bind(&new_hash)
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    sqlx::query("UPDATE password_resets SET used_at = now() WHERE token_hash = $1")
        .bind(&token_hash)
        .execute(&mut *tx)
        .await?;
    // Whoever might have had the old password is logged out everywhere.
    sqlx::query("DELETE FROM sessions WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok(StatusCode::NO_CONTENT)
}
