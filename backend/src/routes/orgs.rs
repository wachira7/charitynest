//! Organisation (tenant) endpoints: create, view, edit, approval threshold, and the
//! list of currencies. Members are in `members.rs`.
//!
//! Creating an organisation happens in system context (it doesn't exist yet).
//! Everything under `/orgs/{org_id}` uses the [`OrgMember`] extractor and a tenant
//! transaction, so Row-Level Security applies. Every change is written to the
//! audit log in the same transaction.

use axum::{
    Router,
    extract::State,
    http::StatusCode,
    routing::{get, post, put},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    audit::{self, AuditAction},
    auth::{AuthUser, OrgMember},
    currency::{self, Currency},
    error::{AppError, ErrorBody, is_unique_violation},
    json::Json,
    roles::{Action, TenantRole},
    state::AppState,
    validate,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/orgs", post(create_org))
        .route("/orgs/{org_id}", get(get_org).patch(update_org))
        .route(
            "/orgs/{org_id}/approval-threshold",
            put(set_approval_threshold),
        )
        .route("/currencies", get(list_currencies))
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
    /// The currency the books are kept in (see `GET /currencies`). Defaults to KES.
    /// It can't be changed later.
    #[schema(example = "KES")]
    pub currency: Option<String>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Org {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub kind: TenantKind,
    /// ISO 4217 code. All amounts are in this currency's smallest unit.
    #[schema(example = "KES")]
    pub currency: String,
    /// Transactions above this amount (in the smallest unit, e.g. cents) need a
    /// second person's approval. `0` = every transaction; `null` = no approval.
    pub approval_threshold: Option<i64>,
    pub created_at: DateTime<Utc>,
}

/// Fields to change; leave a field out to keep it.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateOrgRequest {
    #[schema(example = "St. Mark Catholic Parish")]
    pub name: Option<String>,
    pub kind: Option<TenantKind>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ApprovalThresholdRequest {
    /// In the currency's smallest unit: `5000000` is KES 50,000.00. `0` makes every
    /// transaction need approval; `null` turns approval off. Must be present.
    //
    // `deserialize_with = "Option::deserialize"` makes the field required: without it
    // serde treats a missing `Option` field as `null`, and a typo like `"treshold"`
    // would silently turn approval off.
    #[serde(deserialize_with = "Option::deserialize")]
    #[schema(example = 5000000)]
    pub threshold: Option<i64>,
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
    let currency = currency::parse(req.currency.as_deref().unwrap_or(currency::DEFAULT))?;

    let mut tx = state.db.begin().await?;
    let org: Org = sqlx::query_as(
        "INSERT INTO tenants (name, slug, kind, currency) VALUES ($1, $2, $3, $4)
         RETURNING id, name, slug, kind, currency, approval_threshold, created_at",
    )
    .bind(&name)
    .bind(&slug)
    .bind(req.kind)
    .bind(currency.code)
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
    audit::record(
        &mut tx,
        org.id,
        auth.id,
        AuditAction::OrganisationCreated,
        json!({ "name": org.name, "slug": org.slug, "kind": org.kind, "currency": org.currency }),
    )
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
    let org = fetch_org(&mut tx, member.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(org))
}

async fn fetch_org(conn: &mut sqlx::PgConnection, tenant_id: Uuid) -> Result<Org, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, name, slug, kind, currency, approval_threshold, created_at
         FROM tenants WHERE id = $1",
    )
    .bind(tenant_id)
    .fetch_one(conn)
    .await
}

/// Rename the organisation or change its kind. Admins only.
#[utoipa::path(
    patch, path = "/orgs/{org_id}", tag = "organisations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body = UpdateOrgRequest,
    responses(
        (status = 200, description = "Updated (or unchanged)", body = Org),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can change settings", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn update_org(
    State(state): State<AppState>,
    member: OrgMember,
    Json(req): Json<UpdateOrgRequest>,
) -> Result<Json<Org>, AppError> {
    member.require(Action::ManageSettings)?;
    let new_name = req
        .name
        .as_deref()
        .map(|name| validate::name(name, "name"))
        .transpose()?;

    let mut tx = member.begin(&state.db).await?;
    // `FOR UPDATE` locks the row so two admins editing at once can't interleave.
    let (old_name, old_kind): (String, TenantKind) =
        sqlx::query_as("SELECT name, kind FROM tenants WHERE id = $1 FOR UPDATE")
            .bind(member.tenant_id)
            .fetch_one(&mut *tx)
            .await?;

    // Only what actually changes goes in the update and the audit entry.
    let mut changes = Map::new();
    if let Some(name) = &new_name
        && *name != old_name
    {
        changes.insert("name".into(), json!({ "from": old_name, "to": name }));
    }
    if let Some(kind) = req.kind
        && kind != old_kind
    {
        changes.insert("kind".into(), json!({ "from": old_kind, "to": kind }));
    }

    if !changes.is_empty() {
        sqlx::query("UPDATE tenants SET name = $1, kind = $2 WHERE id = $3")
            .bind(new_name.unwrap_or(old_name))
            .bind(req.kind.unwrap_or(old_kind))
            .bind(member.tenant_id)
            .execute(&mut *tx)
            .await?;
        audit::record(
            &mut tx,
            member.tenant_id,
            member.user.id,
            AuditAction::OrganisationUpdated,
            Value::Object(changes),
        )
        .await?;
    }
    let org = fetch_org(&mut tx, member.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(org))
}

/// Set when transactions need a second person's approval. Admins only.
///
/// Turning approval on needs at least two people who can approve (admins and
/// treasurers), because nobody approves their own transaction. Turning it off is
/// always allowed.
#[utoipa::path(
    put, path = "/orgs/{org_id}/approval-threshold", tag = "organisations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body = ApprovalThresholdRequest,
    responses(
        (status = 200, description = "Saved (or unchanged)", body = Org),
        (status = 400, description = "Negative threshold", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can change settings", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
        (status = 409, description = "Fewer than two people who can approve", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn set_approval_threshold(
    State(state): State<AppState>,
    member: OrgMember,
    Json(req): Json<ApprovalThresholdRequest>,
) -> Result<Json<Org>, AppError> {
    member.require(Action::ManageSettings)?;
    if req.threshold.is_some_and(|t| t < 0) {
        return Err(AppError::BadRequest("threshold can't be negative".into()));
    }

    let mut tx = member.begin(&state.db).await?;
    let current: Option<i64> =
        sqlx::query_scalar("SELECT approval_threshold FROM tenants WHERE id = $1 FOR UPDATE")
            .bind(member.tenant_id)
            .fetch_one(&mut *tx)
            .await?;

    if current != req.threshold {
        if req.threshold.is_some() {
            // Who counts as an approver comes from the permission rules in `roles.rs`.
            let approver_roles: Vec<&str> = TenantRole::allowed_to(Action::ApproveFinances)
                .into_iter()
                .map(TenantRole::as_str)
                .collect();
            let approvers: i64 =
                sqlx::query_scalar("SELECT count(*) FROM memberships WHERE role::text = ANY($1)")
                    .bind(&approver_roles)
                    .fetch_one(&mut *tx)
                    .await?;
            if approvers < 2 {
                return Err(AppError::Conflict(format!(
                    "approval needs at least two people who can approve ({}), because nobody \
                     approves their own transactions; invite a treasurer first",
                    approver_roles.join(" or ")
                )));
            }
        }

        sqlx::query("UPDATE tenants SET approval_threshold = $1 WHERE id = $2")
            .bind(req.threshold)
            .bind(member.tenant_id)
            .execute(&mut *tx)
            .await?;
        let currency: String = sqlx::query_scalar("SELECT currency FROM tenants WHERE id = $1")
            .bind(member.tenant_id)
            .fetch_one(&mut *tx)
            .await?;
        audit::record(
            &mut tx,
            member.tenant_id,
            member.user.id,
            AuditAction::ApprovalThresholdChanged,
            json!({ "from": current, "to": req.threshold, "currency": currency }),
        )
        .await?;
    }
    let org = fetch_org(&mut tx, member.tenant_id).await?;
    tx.commit().await?;
    Ok(Json(org))
}

/// Currencies an organisation can keep its books in. No login needed.
#[utoipa::path(
    get, path = "/currencies", tag = "organisations",
    responses((status = 200, body = [Currency]))
)]
pub async fn list_currencies() -> Json<&'static [Currency]> {
    Json(currency::SUPPORTED)
}
