//! Account endpoints: register, log in, log out, and "who am I".
//!
//! These run in system context (the pool directly, no RLS): there is no
//! organisation involved yet, and the user may belong to several.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::{AuthUser, ClientIp, password, session},
    error::{AppError, ErrorBody, is_unique_violation},
    json::Json,
    rate_limit::{
        self, LOGIN_FAILURES_PER_ACCOUNT_AND_IP, LOGIN_FAILURES_PER_IP, REGISTRATIONS_PER_IP,
    },
    roles::{PlatformRole, TenantRole},
    routes::orgs::TenantKind,
    state::AppState,
    validate,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/auth/register", post(register))
        .route("/auth/login", post(login))
        .route("/auth/logout", post(logout))
        .route("/auth/me", get(me))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct RegisterRequest {
    #[schema(example = "Alice Wanjiru")]
    pub name: String,
    #[schema(example = "alice@example.org")]
    pub email: String,
    #[schema(example = "correct horse battery staple")]
    pub password: String,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct LoginRequest {
    #[schema(example = "alice@example.org")]
    pub email: String,
    #[schema(example = "correct horse battery staple")]
    pub password: String,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct User {
    pub id: Uuid,
    pub email: String,
    pub name: String,
    pub platform_role: Option<PlatformRole>,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct AuthResponse {
    /// Send as `Authorization: Bearer <token>` on later requests.
    pub token: String,
    pub user: User,
}

/// An organisation the user belongs to, with their role in it.
#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct MyOrg {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub kind: TenantKind,
    pub role: TenantRole,
    /// Suspended by CharityNest: listed so you know, but closed until restored.
    pub suspended: bool,
}

#[derive(Debug, Serialize, ToSchema)]
pub struct MeResponse {
    pub user: User,
    pub organisations: Vec<MyOrg>,
}

/// Create an account and log in.
#[utoipa::path(
    post, path = "/auth/register", tag = "auth",
    request_body = RegisterRequest,
    responses(
        (status = 201, description = "Account created", body = AuthResponse),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 409, description = "Email already registered", body = ErrorBody),
        (status = 429, description = "Too many sign-ups from this address", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn register(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<RegisterRequest>,
) -> Result<(StatusCode, Json<AuthResponse>), AppError> {
    rate_limit::check(&state.db, &REGISTRATIONS_PER_IP, &ip).await?;
    let name = validate::name(&req.name, "name")?;
    let email = validate::email(&req.email)?;
    password::validate_new(&state.pwned, &req.password).await?;
    let password_hash = password::hash(req.password).await?;

    // One transaction: either the user and their first session both exist, or neither.
    let mut tx = state.db.begin().await?;
    let user: User = sqlx::query_as(
        "INSERT INTO users (email, name, password_hash) VALUES ($1, $2, $3)
         RETURNING id, email, name, platform_role",
    )
    .bind(&email)
    .bind(&name)
    .bind(&password_hash)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| {
        if is_unique_violation(&e) {
            AppError::Conflict("email already registered".into())
        } else {
            e.into()
        }
    })?;
    let token = session::create(&mut tx, user.id).await?;
    tx.commit().await?;
    // Only successful sign-ups count; typos in the form don't use up the limit.
    rate_limit::record(&state.db, &REGISTRATIONS_PER_IP, &ip).await?;

    Ok((StatusCode::CREATED, Json(AuthResponse { token, user })))
}

#[derive(sqlx::FromRow)]
struct UserWithHash {
    #[sqlx(flatten)]
    user: User,
    password_hash: String,
}

/// Log in with email and password.
#[utoipa::path(
    post, path = "/auth/login", tag = "auth",
    request_body = LoginRequest,
    responses(
        (status = 200, description = "Logged in", body = AuthResponse),
        (status = 401, description = "Wrong email or password", body = ErrorBody),
        (status = 429, description = "Too many failed attempts; see the Retry-After header", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn login(
    State(state): State<AppState>,
    ClientIp(ip): ClientIp,
    Json(req): Json<LoginRequest>,
) -> Result<Json<AuthResponse>, AppError> {
    let email = req.email.trim().to_lowercase();
    let account_and_ip = format!("{email}|{ip}");

    // Refuse before doing any (slow, CPU-heavy) password hashing.
    rate_limit::check(
        &state.db,
        &LOGIN_FAILURES_PER_ACCOUNT_AND_IP,
        &account_and_ip,
    )
    .await?;
    rate_limit::check(&state.db, &LOGIN_FAILURES_PER_IP, &ip).await?;

    let found: Option<UserWithHash> = sqlx::query_as(
        "SELECT id, email, name, platform_role, password_hash
         FROM users WHERE lower(email) = $1",
    )
    .bind(&email)
    .fetch_optional(&state.db)
    .await?;

    // Always run exactly one password check, even for unknown emails (see DUMMY_HASH).
    let (user, stored_hash) = match found {
        Some(row) => (Some(row.user), row.password_hash),
        None => (None, password::DUMMY_HASH.clone()),
    };
    let valid = password::verify(req.password, stored_hash).await?;
    let user = match user {
        Some(user) if valid => user,
        _ => {
            rate_limit::record(
                &state.db,
                &LOGIN_FAILURES_PER_ACCOUNT_AND_IP,
                &account_and_ip,
            )
            .await?;
            rate_limit::record(&state.db, &LOGIN_FAILURES_PER_IP, &ip).await?;
            return Err(AppError::Unauthorized);
        }
    };
    // A successful login wipes this account's failed attempts from this IP.
    rate_limit::clear(
        &state.db,
        &LOGIN_FAILURES_PER_ACCOUNT_AND_IP,
        &account_and_ip,
    )
    .await?;

    let mut conn = state.db.acquire().await?;
    let token = session::create(&mut conn, user.id).await?;
    Ok(Json(AuthResponse { token, user }))
}

/// End the current session. The token stops working immediately.
#[utoipa::path(
    post, path = "/auth/logout", tag = "auth",
    security(("bearer" = [])),
    responses(
        (status = 204, description = "Logged out"),
        (status = 401, description = "Not logged in", body = ErrorBody),
    )
)]
pub async fn logout(State(state): State<AppState>, user: AuthUser) -> Result<StatusCode, AppError> {
    sqlx::query("DELETE FROM sessions WHERE token_hash = $1")
        .bind(&user.token_hash)
        .execute(&state.db)
        .await?;
    Ok(StatusCode::NO_CONTENT)
}

/// The current user and the organisations they belong to.
#[utoipa::path(
    get, path = "/auth/me", tag = "auth",
    security(("bearer" = [])),
    responses(
        (status = 200, body = MeResponse),
        (status = 401, description = "Not logged in", body = ErrorBody),
    )
)]
pub async fn me(
    State(state): State<AppState>,
    auth: AuthUser,
) -> Result<Json<MeResponse>, AppError> {
    let user: User =
        sqlx::query_as("SELECT id, email, name, platform_role FROM users WHERE id = $1")
            .bind(auth.id)
            .fetch_one(&state.db)
            .await?;

    let organisations: Vec<MyOrg> = sqlx::query_as(
        "SELECT t.id, t.name, t.slug, t.kind, m.role, t.suspended_at IS NOT NULL AS suspended
         FROM memberships m JOIN tenants t ON t.id = m.tenant_id
         WHERE m.user_id = $1
         ORDER BY t.name",
    )
    .bind(auth.id)
    .fetch_all(&state.db)
    .await?;

    Ok(Json(MeResponse {
        user,
        organisations,
    }))
}
