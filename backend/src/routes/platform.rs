//! Platform administration, for CharityNest's own staff (`/platform/...`).
//!
//! - Super admin (the owner): everything, including adding and removing platform admins.
//! - Platform admin: organisations (list, inspect, suspend, restore), stats, the log.
//!
//! Staff see **counts, never money**: how many organisations, members and
//! transactions there are, but not amounts, donors or descriptions. An
//! organisation's books belong to the organisation.
//!
//! These handlers work in system context (the pool directly, no tenant role), so
//! every query here spells out which organisation it means.
//!
//! The first super admin is made on the command line, never through the API:
//! `cargo run -- make-super-admin you@example.org` (see [`make_super_admin`]).

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{PgConnection, PgPool};
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use super::orgs::TenantKind;
use crate::{
    audit::{self, AuditAction},
    auth::PlatformStaff,
    email::Email,
    error::{AppError, ErrorBody},
    json::Json,
    query::Query,
    roles::PlatformRole,
    state::AppState,
    validate,
};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/platform/stats", get(stats))
        .route("/platform/orgs", get(list_orgs))
        .route("/platform/orgs/{org_id}", get(get_org))
        .route("/platform/orgs/{org_id}/suspend", post(suspend_org))
        .route("/platform/orgs/{org_id}/restore", post(restore_org))
        .route("/platform/staff", get(list_staff).post(add_staff))
        .route("/platform/staff/{user_id}", delete(remove_staff))
        .route("/platform/audit-log", get(platform_audit_log))
}

// ---------------------------------------------------------------------------
// Types
// ---------------------------------------------------------------------------

#[derive(Debug, Serialize, ToSchema)]
pub struct PlatformStats {
    pub organisations: OrgCounts,
    /// How many organisations of each kind, most common first.
    pub by_kind: Vec<KindCount>,
    pub users: UserCounts,
    /// Transactions recorded on the platform in the last 30 days (a count only).
    pub transactions_last_30_days: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct OrgCounts {
    pub total: i64,
    pub active: i64,
    pub suspended: i64,
    pub new_last_30_days: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct KindCount {
    pub kind: TenantKind,
    pub count: i64,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct UserCounts {
    pub total: i64,
    pub new_last_30_days: i64,
}

/// An organisation as platform staff see it.
#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct PlatformOrg {
    pub id: Uuid,
    pub name: String,
    pub slug: String,
    pub kind: TenantKind,
    pub currency: String,
    /// Number of members, all roles.
    pub members: i64,
    pub created_at: DateTime<Utc>,
    pub suspended_at: Option<DateTime<Utc>>,
    pub suspension_reason: Option<String>,
}

/// One organisation in detail: who to contact, and how active it is.
#[derive(Debug, Serialize, ToSchema)]
pub struct PlatformOrgDetail {
    /// `flatten`: the organisation's fields sit at the top level of the JSON,
    /// next to `admins` and the rest, instead of inside an `organisation` object.
    #[serde(flatten)]
    pub organisation: PlatformOrg,
    /// The organisation's admins: who to contact.
    pub admins: Vec<Contact>,
    /// Number of transactions ever recorded (a count, not amounts).
    pub transactions: i64,
    /// When anything was last recorded in its audit log.
    pub last_activity_at: Option<DateTime<Utc>>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Contact {
    pub name: String,
    pub email: String,
}

#[derive(Debug, Clone, Copy, Deserialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum OrgStatus {
    Active,
    Suspended,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct ListOrgsParams {
    /// Search in names and slugs.
    pub q: Option<String>,
    /// `active` or `suspended` (default both).
    pub status: Option<OrgStatus>,
    /// Only organisations created before this one: pass the last `id` of the
    /// previous page.
    pub before: Option<Uuid>,
    /// Organisations per page, 1 to 200 (default 50).
    pub limit: Option<i64>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct SuspendRequest {
    /// Shown to the organisation's members and emailed to its admins.
    #[schema(example = "Reported for misleading fundraising; under review")]
    pub reason: String,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct StaffMember {
    pub id: Uuid,
    pub name: String,
    pub email: String,
    pub platform_role: PlatformRole,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct AddStaffRequest {
    /// An existing account's email. They become a platform admin.
    #[schema(example = "support@charitynest.org")]
    pub email: String,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct PlatformAuditEntry {
    pub id: i64,
    #[schema(example = "organisation_suspended")]
    pub action: String,
    /// The organisation concerned; `null` for platform-wide events (staff changes).
    pub organisation_id: Option<Uuid>,
    pub organisation_name: Option<String>,
    pub actor_id: Option<Uuid>,
    pub actor_email: Option<String>,
    #[schema(value_type = Object)]
    pub details: Value,
    pub created_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct PlatformAuditLogParams {
    /// Only entries older than this id: pass the last `id` of the previous page.
    pub before: Option<i64>,
    /// Entries per page, 1 to 200 (default 50).
    pub limit: Option<i64>,
}

fn parse_id(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::NotFound)
}

// ---------------------------------------------------------------------------
// Stats
// ---------------------------------------------------------------------------

/// Platform-wide counts. Platform staff.
#[utoipa::path(
    get, path = "/platform/stats", tag = "platform",
    security(("bearer" = [])),
    responses(
        (status = 200, body = PlatformStats),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
    )
)]
pub async fn stats(
    State(state): State<AppState>,
    _staff: PlatformStaff,
) -> Result<Json<PlatformStats>, AppError> {
    let organisations: OrgCounts = sqlx::query_as(
        "SELECT count(*) AS total,
                count(*) FILTER (WHERE suspended_at IS NULL) AS active,
                count(*) FILTER (WHERE suspended_at IS NOT NULL) AS suspended,
                count(*) FILTER (WHERE created_at > now() - interval '30 days')
                    AS new_last_30_days
         FROM tenants",
    )
    .fetch_one(&state.db)
    .await?;
    let by_kind: Vec<KindCount> = sqlx::query_as(
        "SELECT kind, count(*) AS count FROM tenants GROUP BY kind ORDER BY count DESC, kind",
    )
    .fetch_all(&state.db)
    .await?;
    let users: UserCounts = sqlx::query_as(
        "SELECT count(*) AS total,
                count(*) FILTER (WHERE created_at > now() - interval '30 days')
                    AS new_last_30_days
         FROM users",
    )
    .fetch_one(&state.db)
    .await?;
    let transactions_last_30_days: i64 = sqlx::query_scalar(
        "SELECT count(*) FROM transactions WHERE created_at > now() - interval '30 days'",
    )
    .fetch_one(&state.db)
    .await?;

    Ok(Json(PlatformStats {
        organisations,
        by_kind,
        users,
        transactions_last_30_days,
    }))
}

// ---------------------------------------------------------------------------
// Organisations
// ---------------------------------------------------------------------------

/// A `SELECT` of `PlatformOrg` columns; `concat!` joins the rest at compile time.
macro_rules! select_platform_orgs {
    () => {
        "SELECT t.id, t.name, t.slug, t.kind, t.currency, t.created_at, t.suspended_at,
                t.suspension_reason,
                (SELECT count(*) FROM memberships m WHERE m.tenant_id = t.id) AS members
         FROM tenants t"
    };
}

/// Every organisation, newest first, with search and paging. Platform staff.
#[utoipa::path(
    get, path = "/platform/orgs", tag = "platform",
    security(("bearer" = [])),
    params(ListOrgsParams),
    responses(
        (status = 200, body = [PlatformOrg]),
        (status = 400, description = "Invalid query parameters", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
    )
)]
pub async fn list_orgs(
    State(state): State<AppState>,
    _staff: PlatformStaff,
    Query(params): Query<ListOrgsParams>,
) -> Result<Json<Vec<PlatformOrg>>, AppError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    // `%` and `_` are wildcards in LIKE; escape them so a search means what it says.
    let pattern = params
        .q
        .as_deref()
        .map(str::trim)
        .filter(|q| !q.is_empty())
        .map(|q| {
            let escaped = q
                .replace('\\', "\\\\")
                .replace('%', "\\%")
                .replace('_', "\\_");
            format!("%{escaped}%")
        });
    let suspended = params
        .status
        .map(|status| matches!(status, OrgStatus::Suspended));

    // Keyset paging on (created_at, id): Postgres compares the pairs left to right,
    // so organisations created at the same moment are still ordered, by id.
    let orgs: Vec<PlatformOrg> = sqlx::query_as(concat!(
        select_platform_orgs!(),
        " WHERE ($1::text IS NULL OR t.name ILIKE $1 OR t.slug ILIKE $1)
            AND ($2::bool IS NULL OR (t.suspended_at IS NOT NULL) = $2)
            AND ($3::uuid IS NULL
                 OR (t.created_at, t.id) < (SELECT created_at, id FROM tenants WHERE id = $3))
          ORDER BY t.created_at DESC, t.id DESC
          LIMIT $4"
    ))
    .bind(pattern)
    .bind(suspended)
    .bind(params.before)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(orgs))
}

async fn fetch_platform_org(
    conn: &mut PgConnection,
    org_id: Uuid,
) -> Result<PlatformOrg, AppError> {
    sqlx::query_as(concat!(select_platform_orgs!(), " WHERE t.id = $1"))
        .bind(org_id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)
}

async fn admins_of(conn: &mut PgConnection, org_id: Uuid) -> Result<Vec<Contact>, AppError> {
    Ok(sqlx::query_as(
        "SELECT u.name, u.email FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.tenant_id = $1 AND m.role = 'admin'
         ORDER BY u.email",
    )
    .bind(org_id)
    .fetch_all(conn)
    .await?)
}

/// One organisation: its admins and how active it is. Platform staff.
#[utoipa::path(
    get, path = "/platform/orgs/{org_id}", tag = "platform",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, body = PlatformOrgDetail),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
        (status = 404, description = "No such organisation", body = ErrorBody),
    )
)]
pub async fn get_org(
    State(state): State<AppState>,
    _staff: PlatformStaff,
    Path(org_id): Path<String>,
) -> Result<Json<PlatformOrgDetail>, AppError> {
    let org_id = parse_id(&org_id)?;
    let mut conn = state.db.acquire().await?;
    let organisation = fetch_platform_org(&mut conn, org_id).await?;
    let admins = admins_of(&mut conn, org_id).await?;
    let (transactions, last_activity_at): (i64, Option<DateTime<Utc>>) = sqlx::query_as(
        "SELECT (SELECT count(*) FROM transactions WHERE tenant_id = $1),
                (SELECT max(created_at) FROM audit_log WHERE tenant_id = $1)",
    )
    .bind(org_id)
    .fetch_one(&mut *conn)
    .await?;

    Ok(Json(PlatformOrgDetail {
        organisation,
        admins,
        transactions,
        last_activity_at,
    }))
}

/// Suspend an organisation. Platform staff.
///
/// Its members can't open it until it's restored; nothing is deleted. They see the
/// reason, and its admins are emailed. Recorded in the organisation's audit log.
#[utoipa::path(
    post, path = "/platform/orgs/{org_id}/suspend", tag = "platform",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body = SuspendRequest,
    responses(
        (status = 200, description = "Suspended", body = PlatformOrg),
        (status = 400, description = "No reason given", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
        (status = 404, description = "No such organisation", body = ErrorBody),
        (status = 409, description = "Already suspended", body = ErrorBody),
    )
)]
pub async fn suspend_org(
    State(state): State<AppState>,
    staff: PlatformStaff,
    Path(org_id): Path<String>,
    Json(req): Json<SuspendRequest>,
) -> Result<Json<PlatformOrg>, AppError> {
    let org_id = parse_id(&org_id)?;
    let reason = validate::optional_text(Some(&req.reason), "reason", 500)?
        .ok_or_else(|| AppError::BadRequest("give a reason for suspending".into()))?;

    let mut tx = state.db.begin().await?;
    let suspended: bool = lock_org(&mut tx, org_id).await?;
    if suspended {
        return Err(AppError::Conflict(
            "this organisation is already suspended".into(),
        ));
    }
    sqlx::query("UPDATE tenants SET suspended_at = now(), suspension_reason = $1 WHERE id = $2")
        .bind(&reason)
        .bind(org_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        org_id,
        staff.user.id,
        AuditAction::OrganisationSuspended,
        json!({ "reason": reason }),
    )
    .await?;
    let org = fetch_platform_org(&mut tx, org_id).await?;
    let admins = admins_of(&mut tx, org_id).await?;
    tx.commit().await?;

    for admin in admins {
        state.mailer.send_in_background(Email {
            to: admin.email,
            subject: format!("{} has been suspended on CharityNest", org.name),
            body: format!(
                "Hello {},\n\n\
                 CharityNest has suspended {}.\n\n\
                 Reason: {reason}\n\n\
                 While it's suspended, nobody can open it or change its records. \
                 Nothing has been deleted, and everything will be as it was if it's \
                 restored. If you think this is a mistake, reply to this email.\n",
                admin.name, org.name
            ),
        });
    }
    Ok(Json(org))
}

/// Restore a suspended organisation. Platform staff.
#[utoipa::path(
    post, path = "/platform/orgs/{org_id}/restore", tag = "platform",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, description = "Restored", body = PlatformOrg),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
        (status = 404, description = "No such organisation", body = ErrorBody),
        (status = 409, description = "Not suspended", body = ErrorBody),
    )
)]
pub async fn restore_org(
    State(state): State<AppState>,
    staff: PlatformStaff,
    Path(org_id): Path<String>,
) -> Result<Json<PlatformOrg>, AppError> {
    let org_id = parse_id(&org_id)?;

    let mut tx = state.db.begin().await?;
    if !lock_org(&mut tx, org_id).await? {
        return Err(AppError::Conflict(
            "this organisation isn't suspended".into(),
        ));
    }
    let reason: Option<String> =
        sqlx::query_scalar("SELECT suspension_reason FROM tenants WHERE id = $1")
            .bind(org_id)
            .fetch_one(&mut *tx)
            .await?;
    sqlx::query("UPDATE tenants SET suspended_at = NULL, suspension_reason = NULL WHERE id = $1")
        .bind(org_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        org_id,
        staff.user.id,
        AuditAction::OrganisationRestored,
        json!({ "was_suspended_for": reason }),
    )
    .await?;
    let org = fetch_platform_org(&mut tx, org_id).await?;
    let admins = admins_of(&mut tx, org_id).await?;
    tx.commit().await?;

    for admin in admins {
        state.mailer.send_in_background(Email {
            to: admin.email,
            subject: format!("{} is active again on CharityNest", org.name),
            body: format!(
                "Hello {},\n\n\
                 CharityNest has lifted the suspension of {}. You and its other \
                 members can use it again:\n\n{}\n",
                admin.name, org.name, state.settings.app_url
            ),
        });
    }
    Ok(Json(org))
}

/// Locks the organisation's row and returns whether it's suspended (404 if none).
/// The lock stops two staff members suspending or restoring it at the same time.
async fn lock_org(conn: &mut PgConnection, org_id: Uuid) -> Result<bool, AppError> {
    sqlx::query_scalar("SELECT suspended_at IS NOT NULL FROM tenants WHERE id = $1 FOR UPDATE")
        .bind(org_id)
        .fetch_optional(conn)
        .await?
        .ok_or(AppError::NotFound)
}

// ---------------------------------------------------------------------------
// Staff
// ---------------------------------------------------------------------------

/// CharityNest's staff: the super admin and platform admins. Platform staff.
#[utoipa::path(
    get, path = "/platform/staff", tag = "platform",
    security(("bearer" = [])),
    responses(
        (status = 200, body = [StaffMember]),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
    )
)]
pub async fn list_staff(
    State(state): State<AppState>,
    _staff: PlatformStaff,
) -> Result<Json<Vec<StaffMember>>, AppError> {
    let staff: Vec<StaffMember> = sqlx::query_as(
        "SELECT id, name, email, platform_role FROM users
         WHERE platform_role IS NOT NULL
         ORDER BY platform_role, email",
    )
    .fetch_all(&state.db)
    .await?;
    Ok(Json(staff))
}

/// Make an existing account a platform admin. Super admin only.
#[utoipa::path(
    post, path = "/platform/staff", tag = "platform",
    security(("bearer" = [])),
    request_body = AddStaffRequest,
    responses(
        (status = 201, description = "Now a platform admin", body = StaffMember),
        (status = 400, description = "Invalid email, or no account with it", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not the super admin", body = ErrorBody),
        (status = 409, description = "Already staff", body = ErrorBody),
    )
)]
pub async fn add_staff(
    State(state): State<AppState>,
    staff: PlatformStaff,
    Json(req): Json<AddStaffRequest>,
) -> Result<(StatusCode, Json<StaffMember>), AppError> {
    staff.require_super_admin()?;
    let email = validate::email(&req.email)?;

    let mut tx = state.db.begin().await?;
    let (user_id, current): (Uuid, Option<PlatformRole>) = sqlx::query_as(
        "SELECT id, platform_role FROM users WHERE lower(email) = lower($1) FOR UPDATE",
    )
    .bind(&email)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        AppError::BadRequest(format!(
            "there's no account for {email}; they need to register first"
        ))
    })?;
    if current.is_some() {
        return Err(AppError::Conflict(format!("{email} is already staff")));
    }
    let member: StaffMember = sqlx::query_as(
        "UPDATE users SET platform_role = 'platform_admin' WHERE id = $1
         RETURNING id, name, email, platform_role",
    )
    .bind(user_id)
    .fetch_one(&mut *tx)
    .await?;
    audit::record(
        &mut tx,
        None,
        staff.user.id,
        AuditAction::StaffAdded,
        json!({ "user_id": member.id, "email": member.email, "role": member.platform_role }),
    )
    .await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(member)))
}

/// Remove a platform admin (they keep their account and organisations). Super
/// admin only. The super admin can't be removed here.
#[utoipa::path(
    delete, path = "/platform/staff/{user_id}", tag = "platform",
    security(("bearer" = [])),
    params(("user_id" = Uuid, Path, description = "The staff member's user id")),
    responses(
        (status = 204, description = "No longer staff"),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not the super admin", body = ErrorBody),
        (status = 404, description = "Not a staff member", body = ErrorBody),
        (status = 409, description = "That's the super admin", body = ErrorBody),
    )
)]
pub async fn remove_staff(
    State(state): State<AppState>,
    staff: PlatformStaff,
    Path(user_id): Path<String>,
) -> Result<StatusCode, AppError> {
    staff.require_super_admin()?;
    let user_id = parse_id(&user_id)?;

    let mut tx = state.db.begin().await?;
    let (email, role): (String, Option<PlatformRole>) =
        sqlx::query_as("SELECT email, platform_role FROM users WHERE id = $1 FOR UPDATE")
            .bind(user_id)
            .fetch_optional(&mut *tx)
            .await?
            .ok_or(AppError::NotFound)?;
    match role {
        None => return Err(AppError::NotFound),
        Some(PlatformRole::SuperAdmin) => {
            return Err(AppError::Conflict(
                "the super admin can't be removed through the API".into(),
            ));
        }
        Some(PlatformRole::PlatformAdmin) => {}
    }
    sqlx::query("UPDATE users SET platform_role = NULL WHERE id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        None,
        staff.user.id,
        AuditAction::StaffRemoved,
        json!({ "user_id": user_id, "email": email }),
    )
    .await?;
    tx.commit().await?;
    Ok(StatusCode::NO_CONTENT)
}

// ---------------------------------------------------------------------------
// Audit log
// ---------------------------------------------------------------------------

/// What platform staff have done, newest first: suspensions, restores and staff
/// changes. Platform staff. Organisations' own activity stays in their own logs.
#[utoipa::path(
    get, path = "/platform/audit-log", tag = "platform",
    security(("bearer" = [])),
    params(PlatformAuditLogParams),
    responses(
        (status = 200, body = [PlatformAuditEntry]),
        (status = 400, description = "Invalid query parameters", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Not platform staff", body = ErrorBody),
    )
)]
pub async fn platform_audit_log(
    State(state): State<AppState>,
    _staff: PlatformStaff,
    Query(params): Query<PlatformAuditLogParams>,
) -> Result<Json<Vec<PlatformAuditEntry>>, AppError> {
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);
    let entries: Vec<PlatformAuditEntry> = sqlx::query_as(
        "SELECT a.id, a.action, a.tenant_id AS organisation_id,
                t.name AS organisation_name, a.actor_id, a.actor_email, a.details,
                a.created_at
         FROM audit_log a LEFT JOIN tenants t ON t.id = a.tenant_id
         WHERE (a.tenant_id IS NULL OR a.action = ANY($1))
           AND ($2::bigint IS NULL OR a.id < $2)
         ORDER BY a.id DESC
         LIMIT $3",
    )
    .bind([
        AuditAction::OrganisationSuspended.as_str(),
        AuditAction::OrganisationRestored.as_str(),
    ])
    .bind(params.before)
    .bind(limit)
    .fetch_all(&state.db)
    .await?;
    Ok(Json(entries))
}

// ---------------------------------------------------------------------------
// Command line
// ---------------------------------------------------------------------------

/// Makes the account with this email a super admin. Run by the owner on the
/// server (`cargo run -- make-super-admin you@example.org`), never over HTTP.
/// Returns the account's name.
pub async fn make_super_admin(db: &PgPool, email: &str) -> Result<String, AppError> {
    let mut tx = db.begin().await?;
    let (user_id, name): (Uuid, String) = sqlx::query_as(
        "UPDATE users SET platform_role = 'super_admin' WHERE lower(email) = lower($1)
         RETURNING id, name",
    )
    .bind(email.trim())
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| {
        AppError::BadRequest(format!("there's no account for {email}; register it first"))
    })?;
    audit::record(
        &mut tx,
        None,
        user_id,
        AuditAction::StaffAdded,
        json!({ "user_id": user_id, "email": email.trim(), "role": "super_admin",
                "via": "command line" }),
    )
    .await?;
    tx.commit().await?;
    Ok(name)
}
