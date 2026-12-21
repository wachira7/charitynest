//! Reading the audit log: `GET /orgs/{org_id}/audit-log`. Entries are written by
//! the other handlers through [`crate::audit::record`].

use axum::{Router, extract::State, routing::get};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use utoipa::{IntoParams, ToSchema};
use uuid::Uuid;

use crate::{
    auth::OrgMember,
    error::{AppError, ErrorBody},
    json::Json,
    query::Query,
    roles::Action,
    state::AppState,
};

const DEFAULT_LIMIT: i64 = 50;
const MAX_LIMIT: i64 = 200;

pub fn router() -> Router<AppState> {
    Router::new().route("/orgs/{org_id}/audit-log", get(list_audit_log))
}

#[derive(Debug, Deserialize, IntoParams)]
pub struct AuditLogParams {
    /// Only entries older than this id: pass the last `id` of the previous page.
    pub before: Option<i64>,
    /// Entries per page, 1 to 200 (default 50).
    pub limit: Option<i64>,
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct AuditEntry {
    pub id: i64,
    /// What happened, e.g. `member_role_changed` (see `AuditAction`).
    #[schema(example = "approval_threshold_changed")]
    pub action: String,
    pub actor_id: Option<Uuid>,
    /// The actor's email at the time.
    pub actor_email: Option<String>,
    /// Event-specific facts, e.g. `{"from": null, "to": 5000000, "currency": "KES"}`.
    #[schema(value_type = Object)]
    pub details: Value,
    pub created_at: DateTime<Utc>,
}

/// The organisation's audit log, newest first. Admins and treasurers.
///
/// Pages: the first request has no `before`; each next request passes the last
/// entry's `id` as `before`. An empty page means you've reached the start.
#[utoipa::path(
    get, path = "/orgs/{org_id}/audit-log", tag = "organisations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id"), AuditLogParams),
    responses(
        (status = 200, body = [AuditEntry]),
        (status = 400, description = "Invalid query parameters", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins and treasurers can read the audit log", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_audit_log(
    State(state): State<AppState>,
    member: OrgMember,
    Query(params): Query<AuditLogParams>,
) -> Result<Json<Vec<AuditEntry>>, AppError> {
    member.require(Action::ViewAuditLog)?;
    let limit = params.limit.unwrap_or(DEFAULT_LIMIT).clamp(1, MAX_LIMIT);

    let mut tx = member.begin(&state.db).await?;
    // "Keyset" paging: `id < before` stays fast however deep you page, unlike OFFSET,
    // and doesn't skip or repeat entries when new ones are added meanwhile.
    let entries: Vec<AuditEntry> = sqlx::query_as(
        "SELECT id, action, actor_id, actor_email, details, created_at
         FROM audit_log
         WHERE ($1::bigint IS NULL OR id < $1)
         ORDER BY id DESC
         LIMIT $2",
    )
    .bind(params.before)
    .bind(limit)
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(entries))
}
