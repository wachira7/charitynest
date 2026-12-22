//! Funders: who an organisation's money comes from. External donors, grant makers
//! and governments, and the organisation itself (kind `internal`: offerings, dues,
//! fundraising). Every organisation starts with an "Own funds" funder.
//!
//! Funders are archived rather than deleted, because transactions refer to them.
//! Each funder shows how much of its money is still `available`; an expense can't
//! be more than that.
//! Admins and treasurers manage funders; secretaries can see them too.

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::get,
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    audit::{self, AuditAction},
    auth::OrgMember,
    error::{AppError, ErrorBody},
    json::Json,
    query::Query,
    roles::Action,
    state::AppState,
    validate,
};

const NOTES_MAX: usize = 2000;

/// The columns of a `Funder`. A macro, not a `const`, so `concat!` can join it to
/// the rest of a query at compile time (SQLx only accepts fixed SQL strings).
macro_rules! funder_columns {
    () => {
        "id, name, kind, email, phone, notes, archived_at IS NOT NULL AS archived,
         available_funds(tenant_id, id) AS available, created_at"
    };
}

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/orgs/{org_id}/funders",
            get(list_funders).post(create_funder),
        )
        .route(
            "/orgs/{org_id}/funders/{funder_id}",
            get(get_funder).patch(update_funder),
        )
}

/// Must match the Postgres enum `funder_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "funder_kind", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum FunderKind {
    /// A person.
    Individual,
    /// A foundation, NGO, company, church body or other organisation.
    Organisation,
    /// National or county government, or a public agency.
    Government,
    /// The organisation's own money: offerings, member dues, fundraising.
    Internal,
}

#[derive(Debug, Clone, Serialize, ToSchema, sqlx::FromRow)]
pub struct Funder {
    pub id: Uuid,
    #[schema(example = "Wanjiru Family Foundation")]
    pub name: String,
    pub kind: FunderKind,
    pub email: Option<String>,
    pub phone: Option<String>,
    pub notes: Option<String>,
    /// Archived funders are hidden from the default list and can't receive new
    /// transactions; their history stays.
    pub archived: bool,
    /// What's left to spend from this funder's money, in the organisation
    /// currency's smallest unit: approved income minus approved and pending
    /// expenses. An expense bigger than this is refused.
    #[schema(example = 2300000)]
    pub available: i64,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateFunderRequest {
    #[schema(example = "Wanjiru Family Foundation")]
    pub name: String,
    pub kind: FunderKind,
    #[schema(example = "grants@wanjiru.org")]
    pub email: Option<String>,
    #[schema(example = "+254 712 345 678")]
    pub phone: Option<String>,
    pub notes: Option<String>,
}

/// Fields to change; leave a field out to keep it. `email`, `phone` and `notes`
/// can be cleared with `null`.
#[derive(Debug, Deserialize, ToSchema)]
pub struct UpdateFunderRequest {
    pub name: Option<String>,
    pub kind: Option<FunderKind>,
    #[serde(default, deserialize_with = "crate::json::present")]
    #[schema(value_type = Option<String>)]
    pub email: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::json::present")]
    #[schema(value_type = Option<String>)]
    pub phone: Option<Option<String>>,
    #[serde(default, deserialize_with = "crate::json::present")]
    #[schema(value_type = Option<String>)]
    pub notes: Option<Option<String>>,
    /// `true` to archive, `false` to bring back.
    pub archived: Option<bool>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListFundersParams {
    /// Include archived funders (default false).
    pub include_archived: Option<bool>,
}

fn parse_funder_id(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::NotFound)
}

/// One funder in the current organisation (RLS), optionally locked for update.
async fn fetch_funder(
    conn: &mut sqlx::PgConnection,
    funder_id: Uuid,
    for_update: bool,
) -> Result<Funder, AppError> {
    let sql = if for_update {
        concat!(
            "SELECT ",
            funder_columns!(),
            " FROM funders WHERE id = $1 FOR UPDATE"
        )
    } else {
        concat!("SELECT ", funder_columns!(), " FROM funders WHERE id = $1")
    };
    sqlx::query_as(sql)
        .bind(funder_id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)
}

/// The organisation's funders, by name. Admins, treasurers and secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/funders", tag = "funders",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id"), ListFundersParams),
    responses(
        (status = 200, body = [Funder]),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see funders", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_funders(
    State(state): State<AppState>,
    member: OrgMember,
    Query(params): Query<ListFundersParams>,
) -> Result<Json<Vec<Funder>>, AppError> {
    member.require(Action::ViewFinances)?;
    let mut tx = member.begin(&state.db).await?;
    let funders: Vec<Funder> = sqlx::query_as(concat!(
        "SELECT ",
        funder_columns!(),
        " FROM funders
          WHERE $1 OR archived_at IS NULL
          ORDER BY lower(name), created_at"
    ))
    .bind(params.include_archived.unwrap_or(false))
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(funders))
}

/// Add a funder. Admins and treasurers.
#[utoipa::path(
    post, path = "/orgs/{org_id}/funders", tag = "funders",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body = CreateFunderRequest,
    responses(
        (status = 201, description = "Funder added", body = Funder),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins and treasurers manage funders", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn create_funder(
    State(state): State<AppState>,
    member: OrgMember,
    Json(req): Json<CreateFunderRequest>,
) -> Result<(StatusCode, Json<Funder>), AppError> {
    member.require(Action::ManageFunders)?;
    let name = validate::name(&req.name, "name")?;
    let email = validate::optional_email(req.email.as_deref())?;
    let phone = validate::optional_phone(req.phone.as_deref())?;
    let notes = validate::optional_text(req.notes.as_deref(), "notes", NOTES_MAX)?;

    let mut tx = member.begin(&state.db).await?;
    let funder: Funder = sqlx::query_as(concat!(
        "INSERT INTO funders (tenant_id, name, kind, email, phone, notes, created_by)
         VALUES ($1, $2, $3, $4, $5, $6, $7)
         RETURNING ",
        funder_columns!()
    ))
    .bind(member.tenant_id)
    .bind(&name)
    .bind(req.kind)
    .bind(&email)
    .bind(&phone)
    .bind(&notes)
    .bind(member.user.id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        member.tenant_id,
        member.user.id,
        AuditAction::FunderCreated,
        json!({ "funder_id": funder.id, "name": funder.name, "kind": funder.kind }),
    )
    .await?;
    tx.commit().await?;

    Ok((StatusCode::CREATED, Json(funder)))
}

/// One funder. Admins, treasurers and secretaries.
#[utoipa::path(
    get, path = "/orgs/{org_id}/funders/{funder_id}", tag = "funders",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("funder_id" = Uuid, Path, description = "Funder id"),
    ),
    responses(
        (status = 200, body = Funder),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Members can't see funders", body = ErrorBody),
        (status = 404, description = "No such funder in this organisation", body = ErrorBody),
    )
)]
pub async fn get_funder(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, funder_id)): Path<(String, String)>,
) -> Result<Json<Funder>, AppError> {
    member.require(Action::ViewFinances)?;
    let funder_id = parse_funder_id(&funder_id)?;
    let mut tx = member.begin(&state.db).await?;
    let funder = fetch_funder(&mut tx, funder_id, false).await?;
    tx.commit().await?;
    Ok(Json(funder))
}

/// Edit, archive or restore a funder. Admins and treasurers.
#[utoipa::path(
    patch, path = "/orgs/{org_id}/funders/{funder_id}", tag = "funders",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("funder_id" = Uuid, Path, description = "Funder id"),
    ),
    request_body = UpdateFunderRequest,
    responses(
        (status = 200, description = "Updated (or unchanged)", body = Funder),
        (status = 400, description = "Invalid input", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins and treasurers manage funders", body = ErrorBody),
        (status = 404, description = "No such funder in this organisation", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn update_funder(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, funder_id)): Path<(String, String)>,
    Json(req): Json<UpdateFunderRequest>,
) -> Result<Json<Funder>, AppError> {
    member.require(Action::ManageFunders)?;
    let funder_id = parse_funder_id(&funder_id)?;

    let mut tx = member.begin(&state.db).await?;
    let old = fetch_funder(&mut tx, funder_id, true).await?;

    // Work out the new value of each field: the request's if given, else the current one.
    let name = match &req.name {
        Some(name) => validate::name(name, "name")?,
        None => old.name.clone(),
    };
    let kind = req.kind.unwrap_or(old.kind);
    let email = match &req.email {
        Some(email) => validate::optional_email(email.as_deref())?,
        None => old.email.clone(),
    };
    let phone = match &req.phone {
        Some(phone) => validate::optional_phone(phone.as_deref())?,
        None => old.phone.clone(),
    };
    let notes = match &req.notes {
        Some(notes) => validate::optional_text(notes.as_deref(), "notes", NOTES_MAX)?,
        None => old.notes.clone(),
    };
    let archived = req.archived.unwrap_or(old.archived);

    let mut changes = Map::new();
    let mut note = |field: &str, from: Value, to: Value| {
        if from != to {
            changes.insert(field.into(), json!({ "from": from, "to": to }));
        }
    };
    note("name", json!(old.name), json!(name));
    note("kind", json!(old.kind), json!(kind));
    note("email", json!(old.email), json!(email));
    note("phone", json!(old.phone), json!(phone));
    note("notes", json!(old.notes), json!(notes));
    note("archived", json!(old.archived), json!(archived));

    if !changes.is_empty() {
        sqlx::query(
            "UPDATE funders
             SET name = $1, kind = $2, email = $3, phone = $4, notes = $5,
                 archived_at = CASE WHEN $6 THEN coalesce(archived_at, now()) END
             WHERE id = $7",
        )
        .bind(&name)
        .bind(kind)
        .bind(&email)
        .bind(&phone)
        .bind(&notes)
        .bind(archived)
        .bind(funder_id)
        .execute(&mut *tx)
        .await?;
        audit::record(
            &mut tx,
            member.tenant_id,
            member.user.id,
            AuditAction::FunderUpdated,
            json!({ "funder_id": funder_id, "name": name, "changes": changes }),
        )
        .await?;
    }
    let funder = fetch_funder(&mut tx, funder_id, false).await?;
    tx.commit().await?;
    Ok(Json(funder))
}
