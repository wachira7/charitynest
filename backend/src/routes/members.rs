//! Members of an organisation: list them, change a member's role, remove a member,
//! or leave. People join through invitations (`invitations.rs`).
//!
//! Every endpoint runs in a tenant transaction, so Row-Level Security limits it to
//! this organisation's memberships. The database also guarantees that every
//! organisation keeps at least one admin (trigger `tenant_has_admin`); here that
//! surfaces as 409 Conflict.

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{get, patch},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    audit::{self, AuditAction},
    auth::OrgMember,
    error::{AppError, ErrorBody, is_constraint_violation},
    json::Json,
    roles::{Action, TenantRole},
    state::AppState,
};

pub fn router() -> Router<AppState> {
    Router::new()
        .route("/orgs/{org_id}/members", get(list_members))
        .route(
            "/orgs/{org_id}/members/{user_id}",
            patch(change_role).delete(remove_member),
        )
}

#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Member {
    pub user_id: Uuid,
    pub name: String,
    pub email: String,
    pub role: TenantRole,
    pub joined_at: DateTime<Utc>,
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct ChangeRoleRequest {
    pub role: TenantRole,
}

/// The 409 for any change that would leave the organisation without an admin.
fn last_admin_error(err: sqlx::Error) -> AppError {
    if is_constraint_violation(&err, "tenant_has_admin") {
        AppError::Conflict(
            "an organisation must keep at least one admin; make someone else admin first".into(),
        )
    } else {
        err.into()
    }
}

/// The member's email and current role, locked until the transaction ends so a
/// concurrent change can't slip in between reading and writing. 404 if not a member.
async fn lock_member(
    conn: &mut sqlx::PgConnection,
    user_id: Uuid,
) -> Result<(String, TenantRole), AppError> {
    sqlx::query_as(
        "SELECT u.email, m.role FROM memberships m JOIN users u ON u.id = m.user_id
         WHERE m.user_id = $1
         FOR UPDATE OF m",
    )
    .bind(user_id)
    .fetch_optional(conn)
    .await?
    .ok_or(AppError::NotFound)
}

/// The `{user_id}` from the path; a malformed id is just "not found".
fn parse_user_id(raw: &str) -> Result<Uuid, AppError> {
    raw.parse().map_err(|_| AppError::NotFound)
}

/// The organisation's members and their roles. Any member.
#[utoipa::path(
    get, path = "/orgs/{org_id}/members", tag = "members",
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

/// Change a member's role. Admins only.
///
/// Admins may change their own role too (step down), as long as another admin remains.
#[utoipa::path(
    patch, path = "/orgs/{org_id}/members/{user_id}", tag = "members",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("user_id" = Uuid, Path, description = "The member's user id"),
    ),
    request_body = ChangeRoleRequest,
    responses(
        (status = 200, description = "Role changed", body = Member),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can change roles", body = ErrorBody),
        (status = 404, description = "No such member in this organisation", body = ErrorBody),
        (status = 409, description = "Would leave the organisation without an admin", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn change_role(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, user_id)): Path<(String, String)>,
    Json(req): Json<ChangeRoleRequest>,
) -> Result<Json<Member>, AppError> {
    member.require(Action::ManageMembers)?;
    let user_id = parse_user_id(&user_id)?;

    let mut tx = member.begin(&state.db).await?;
    let (email, old_role) = lock_member(&mut tx, user_id).await?;

    // `WITH ... RETURNING` updates the row and returns it with the user's details.
    let updated: Member = sqlx::query_as(
        "WITH m AS (
             UPDATE memberships SET role = $1 WHERE user_id = $2
             RETURNING user_id, role, created_at)
         SELECT m.user_id, u.name, u.email, m.role, m.created_at AS joined_at
         FROM m JOIN users u ON u.id = m.user_id",
    )
    .bind(req.role)
    .bind(user_id)
    .fetch_optional(&mut *tx)
    .await
    .map_err(last_admin_error)?
    .ok_or(AppError::NotFound)?;
    if old_role != req.role {
        audit::record(
            &mut tx,
            member.tenant_id,
            member.user.id,
            AuditAction::MemberRoleChanged,
            json!({ "user_id": user_id, "email": email, "from": old_role, "to": req.role }),
        )
        .await?;
    }
    tx.commit().await?;

    Ok(Json(updated))
}

/// Remove a member. Admins can remove anyone; any member can remove themselves
/// (leave the organisation). The last admin can do neither.
#[utoipa::path(
    delete, path = "/orgs/{org_id}/members/{user_id}", tag = "members",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("user_id" = Uuid, Path, description = "The member's user id (your own to leave)"),
    ),
    responses(
        (status = 204, description = "Removed"),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can remove other members", body = ErrorBody),
        (status = 404, description = "No such member in this organisation", body = ErrorBody),
        (status = 409, description = "Would leave the organisation without an admin", body = ErrorBody),
    )
)]
pub async fn remove_member(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, user_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    let user_id = parse_user_id(&user_id)?;
    let leaving = user_id == member.user.id;
    if !leaving {
        member.require(Action::ManageMembers)?;
    }

    let mut tx = member.begin(&state.db).await?;
    let (email, role) = lock_member(&mut tx, user_id).await?;
    sqlx::query("DELETE FROM memberships WHERE user_id = $1")
        .bind(user_id)
        .execute(&mut *tx)
        .await
        .map_err(last_admin_error)?;
    let action = if leaving {
        AuditAction::MemberLeft
    } else {
        AuditAction::MemberRemoved
    };
    audit::record(
        &mut tx,
        member.tenant_id,
        member.user.id,
        action,
        json!({ "user_id": user_id, "email": email, "role": role }),
    )
    .await?;
    tx.commit().await?;

    Ok(StatusCode::NO_CONTENT)
}
