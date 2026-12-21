//! Organisation (tenant) endpoints.
//!
//! Creating an organisation happens in system context (it doesn't exist yet).
//! Everything under `/orgs/{org_id}` uses the [`OrgMember`] extractor and a tenant
//! transaction, so Row-Level Security applies.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    auth::{AuthUser, OrgMember},
    error::{AppError, ErrorBody, is_unique_violation},
    json::Json,
    roles::{Action, TenantRole},
    state::AppState,
    validate,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/orgs", post(create_org))
        .route("/orgs/{org_id}", get(get_org))
        .route("/orgs/{org_id}/members", get(list_members))
}

/// What kind of organisation this is. Kept broad on purpose: finer detail
/// (denomination, specialism) will go in a free-text field, not new values.
/// Must match the Postgres enum `tenant_kind` (see the migrations).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "tenant_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TenantKind {
    /// Churches, mosques, temples, synagogues, ministries.
    Religious,
    /// Registered NGOs and international charities.
    Ngo,
    /// Community-based organisations, self-help groups, chamas, youth and women's groups.
    Community,
    /// Foundations and trusts.
    Foundation,
    /// Schools, colleges, bursary and scholarship programmes.
    Education,
    /// Clinics, hospices, health outreach programmes.
    Health,
    /// Businesses with a social mission.
    SocialEnterprise,
    /// Anything else.
    Other,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateOrgRequest {
    #[schema(example = "St. Mark Parish")]
    pub name: String,
    /// Used in public URLs; lowercase letters, digits and hyphens.
    #[schema(example = "st-mark-parish")]
    pub slug: String,
    pub kind: TenantKind,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Org {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub kind: TenantKind,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Member {
    pub user_id: Uuid,
    pub name: String,
    pub email: String,
    pub role: TenantRole,
    pub joined_at: DateTime<Utc>,
}

/// Register an organisation. The caller becomes its first admin.
#[utoipa::path(
    post, path = "/orgs", tag = "organisations",
    security(("bearer" = [])),
    request_body = CreateOrgRequest,
    responses(
        (status = 201, description = "Organisation created", body = Org),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 409, description = "Slug already taken", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn create_org(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<CreateOrgRequest>,
) -> Result<(StatusCode, Json<Org>), AppError> {
    let name = validate::name(&req.name, "name")?;
    let slug = validate::slug(&req.slug)?;

    let mut tx = state.db.begin().await?;
    let org: Org = sqlx::query_as(
        "INSERT INTO tenants (name, slug, kind) VALUES ($1, $2, $3)
         RETURNING id, name, slug, kind, created_at",
    )
    .bind(&name)
    .bind(&slug)
    .bind(req.kind)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| {
        if is_unique_violation(&e) {
            AppError::Conflict("slug already taken".into())
        } else {
            e.into()
        }
    })?;

    sqlx::query("INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, $3)")
        .bind(org.id)
        .bind(auth.id)
        .bind(TenantRole::Admin)
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;

    Ok((StatusCode::CREATED, Json(org)))
}

/// An organisation's details. Any member.
#[utoipa::path(
    get, path = "/orgs/{org_id}", tag = "organisations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, body = Org),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn get_org(
    State(state): State<AppState>,
    member: OrgMember,
) -> Result<Json<Org>, AppError> {
    member.require(Action::ViewDashboard)?;
    let mut tx = member.begin(&state.db).await?;

    // RLS already limits `tenants` to this organisation; the WHERE is for clarity.
    let org: Org =
        sqlx::query_as("SELECT id, name, slug, kind, created_at FROM tenants WHERE id = $1")
            .bind(member.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
    tx.commit().await?;
    Ok(Json(org))
}

/// The organisation's members and their roles. Any member.
#[utoipa::path(
    get, path = "/orgs/{org_id}/members", tag = "organisations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, body = [Member]),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_members(
    State(state): State<AppState>,
    member: OrgMember,
) -> Result<Json<Vec<Member>>, AppError> {
    member.require(Action::ViewDashboard)?;
    let mut tx = member.begin(&state.db).await?;

    let members: Vec<Member> = sqlx::query_as(
        "SELECT m.user_id, u.name, u.email, m.role, m.created_at AS joined_at
         FROM memberships m JOIN users u ON u.id = m.user_id
         ORDER BY m.created_at",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(members))
}
