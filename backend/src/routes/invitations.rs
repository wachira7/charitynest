//! Invitations: how people join an organisation.
//!
//! 1. An admin invites an email address with a role:
//!    `POST /orgs/{org_id}/invitations`. A one-time link, valid for 7 days, is emailed.
//!    Inviting the same address again replaces the earlier link (a "resend").
//! 2. The invitee opens the link. The frontend can show what they're joining with
//!    `POST /invitations/preview`, no login needed.
//! 3. They log in (or register) with the invited address and accept:
//!    `POST /invitations/accept`. They become a member with the invited role.
//!
//! Admins can list pending invitations and cancel them. Like password-reset links,
//! only a hash of the token is stored.
//!
//! Admin endpoints run in a tenant transaction (Row-Level Security applies). Preview
//! and accept run in system context, because until the token is looked up we don't
//! know which organisation it belongs to.

use axum::{
    Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, post},
};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use uuid::Uuid;

use crate::{
    audit::{self, AuditAction},
    auth::{AuthUser, OrgMember, session},
    email::Email,
    error::{AppError, ErrorBody, is_unique_violation},
    json::Json,
    rate_limit::{self, INVITATIONS_PER_ORG},
    roles::{Action, TenantRole},
    routes::auth::MyOrg,
    state::AppState,
    validate,
};

/// How long an invitation link stays valid.
pub const INVITATION_TTL_DAYS: i32 = 7;

const INVALID_LINK: &str = "this invitation is invalid, has expired or was cancelled";

pub fn router() -> Router<AppState> {
    Router::new()
        .route(
            "/orgs/{org_id}/invitations",
            post(create_invitation).get(list_invitations),
        )
        .route(
            "/orgs/{org_id}/invitations/{invitation_id}",
            delete(cancel_invitation),
        )
        .route("/invitations/preview", post(preview_invitation))
        .route("/invitations/accept", post(accept_invitation))
}

#[derive(Debug, Deserialize, ToSchema)]
pub struct CreateInvitationRequest {
    #[schema(example = "bob@example.org")]
    pub email: String,
    pub role: TenantRole,
}

/// A pending invitation, as admins see it.
#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct Invitation {
    pub id: Uuid,
    pub email: String,
    pub role: TenantRole,
    /// Name of the admin who sent it; `null` if they have since left.
    pub invited_by: Option<String>,
    pub expires_at: DateTime<Utc>,
    /// True once `expires_at` has passed. Invite the address again to send a new link.
    pub expired: bool,
    pub created_at: DateTime<Utc>,
}

/// The token from an invitation link.
#[derive(Debug, Deserialize, ToSchema)]
pub struct InvitationTokenRequest {
    pub token: String,
}

/// What an invitation link offers, shown before the invitee accepts.
#[derive(Debug, Serialize, ToSchema, sqlx::FromRow)]
pub struct InvitationPreview {
    #[schema(example = "St. Mark Parish")]
    pub organisation: String,
    /// The address invited. Only an account with this email can accept.
    pub email: String,
    pub role: TenantRole,
    pub invited_by: Option<String>,
    pub expires_at: DateTime<Utc>,
}

/// Invite someone to the organisation by email. Admins only.
///
/// Inviting an address that already has a pending invitation replaces it: the old
/// link stops working and a new one is sent, with the new role.
#[utoipa::path(
    post, path = "/orgs/{org_id}/invitations", tag = "invitations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    request_body = CreateInvitationRequest,
    responses(
        (status = 201, description = "Invitation created and emailed", body = Invitation),
        (status = 400, description = "Invalid email", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can invite", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
        (status = 409, description = "Already a member", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
        (status = 429, description = "Too many invitations from this organisation", body = ErrorBody),
    )
)]
pub async fn create_invitation(
    State(state): State<AppState>,
    member: OrgMember,
    Json(req): Json<CreateInvitationRequest>,
) -> Result<(StatusCode, Json<Invitation>), AppError> {
    member.require(Action::ManageMembers)?;
    let email = validate::email(&req.email)?;
    let org_key = member.tenant_id.to_string();
    rate_limit::check(&state.db, &INVITATIONS_PER_ORG, &org_key).await?;

    let token = session::generate_token();
    let mut tx = member.begin(&state.db).await?;

    // RLS limits memberships to this organisation, so this asks "is this address
    // already a member *here*?".
    let already_member: bool = sqlx::query_scalar(
        "SELECT EXISTS (
             SELECT 1 FROM memberships m JOIN users u ON u.id = m.user_id
             WHERE lower(u.email) = $1)",
    )
    .bind(&email)
    .fetch_one(&mut *tx)
    .await?;
    if already_member {
        return Err(AppError::Conflict(
            "this person is already a member of the organisation".into(),
        ));
    }

    // A new invitation replaces any pending one for the same address.
    sqlx::query("DELETE FROM invitations WHERE lower(email) = $1 AND accepted_at IS NULL")
        .bind(&email)
        .execute(&mut *tx)
        .await?;

    // `WITH ... RETURNING` inserts the row and hands it to the SELECT, which adds
    // the inviter's name, all in one round trip.
    let invitation: Invitation = sqlx::query_as(
        "WITH i AS (
             INSERT INTO invitations (tenant_id, email, role, token_hash, invited_by, expires_at)
             VALUES ($1, $2, $3, $4, $5, now() + make_interval(days => $6))
             RETURNING *)
         SELECT i.id, i.email, i.role, u.name AS invited_by, i.expires_at,
                i.expires_at <= now() AS expired, i.created_at
         FROM i LEFT JOIN users u ON u.id = i.invited_by",
    )
    .bind(member.tenant_id)
    .bind(&email)
    .bind(req.role)
    .bind(session::hash_token(&token))
    .bind(member.user.id)
    .bind(INVITATION_TTL_DAYS)
    .fetch_one(&mut *tx)
    .await
    .map_err(|e| {
        // Two admins inviting the same address at the same moment.
        if is_unique_violation(&e) {
            AppError::Conflict("an invitation for this address is already being sent".into())
        } else {
            e.into()
        }
    })?;

    let org_name: String = sqlx::query_scalar("SELECT name FROM tenants WHERE id = $1")
        .bind(member.tenant_id)
        .fetch_one(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        member.tenant_id,
        member.user.id,
        AuditAction::InvitationSent,
        json!({ "invitation_id": invitation.id, "email": invitation.email, "role": invitation.role }),
    )
    .await?;
    tx.commit().await?;
    rate_limit::record(&state.db, &INVITATIONS_PER_ORG, &org_key).await?;

    let inviter = invitation
        .invited_by
        .as_deref()
        .unwrap_or("An administrator");
    let role = invitation.role.as_str();
    let link = format!("{}/accept-invite?token={token}", state.settings.app_url);
    state.mailer.send_in_background(Email {
        to: email,
        subject: format!("You're invited to join {org_name} on CharityNest"),
        body: format!(
            "Hello,\n\n\
             {inviter} has invited you to join {org_name} on CharityNest as {role}.\n\
             To accept, open this link (valid for {INVITATION_TTL_DAYS} days) and log in or \
             create an account with this email address:\n\n\
             {link}\n\n\
             If you weren't expecting this, you can ignore this email.\n"
        ),
    });

    Ok((StatusCode::CREATED, Json(invitation)))
}

/// Pending (not yet accepted) invitations, newest first. Admins only.
#[utoipa::path(
    get, path = "/orgs/{org_id}/invitations", tag = "invitations",
    security(("bearer" = [])),
    params(("org_id" = Uuid, Path, description = "Organisation id")),
    responses(
        (status = 200, body = [Invitation]),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can see invitations", body = ErrorBody),
        (status = 404, description = "No such organisation, or not a member", body = ErrorBody),
    )
)]
pub async fn list_invitations(
    State(state): State<AppState>,
    member: OrgMember,
) -> Result<Json<Vec<Invitation>>, AppError> {
    member.require(Action::ManageMembers)?;
    let mut tx = member.begin(&state.db).await?;
    let invitations: Vec<Invitation> = sqlx::query_as(
        "SELECT i.id, i.email, i.role, u.name AS invited_by, i.expires_at,
                i.expires_at <= now() AS expired, i.created_at
         FROM invitations i LEFT JOIN users u ON u.id = i.invited_by
         WHERE i.accepted_at IS NULL
         ORDER BY i.created_at DESC",
    )
    .fetch_all(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(invitations))
}

/// Cancel a pending invitation; its link stops working. Admins only.
#[utoipa::path(
    delete, path = "/orgs/{org_id}/invitations/{invitation_id}", tag = "invitations",
    security(("bearer" = [])),
    params(
        ("org_id" = Uuid, Path, description = "Organisation id"),
        ("invitation_id" = Uuid, Path, description = "Invitation id"),
    ),
    responses(
        (status = 204, description = "Cancelled"),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Only admins can cancel invitations", body = ErrorBody),
        (status = 404, description = "No such pending invitation in this organisation", body = ErrorBody),
    )
)]
pub async fn cancel_invitation(
    State(state): State<AppState>,
    member: OrgMember,
    Path((_org_id, invitation_id)): Path<(String, String)>,
) -> Result<StatusCode, AppError> {
    member.require(Action::ManageMembers)?;
    let invitation_id: Uuid = invitation_id.parse().map_err(|_| AppError::NotFound)?;

    let mut tx = member.begin(&state.db).await?;
    // RLS: an id from another organisation matches nothing here, so it's a 404.
    let (email, role): (String, TenantRole) = sqlx::query_as(
        "DELETE FROM invitations WHERE id = $1 AND accepted_at IS NULL RETURNING email, role",
    )
    .bind(invitation_id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or(AppError::NotFound)?;
    audit::record(
        &mut tx,
        member.tenant_id,
        member.user.id,
        AuditAction::InvitationCancelled,
        json!({ "invitation_id": invitation_id, "email": email, "role": role }),
    )
    .await?;
    tx.commit().await?;

    Ok(StatusCode::NO_CONTENT)
}

/// What an invitation link is for: organisation, role and invited address.
/// No login needed, so the page can show it before the invitee signs in.
#[utoipa::path(
    post, path = "/invitations/preview", tag = "invitations",
    request_body = InvitationTokenRequest,
    responses(
        (status = 200, body = InvitationPreview),
        (status = 400, description = "Invalid, expired or cancelled link", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn preview_invitation(
    State(state): State<AppState>,
    Json(req): Json<InvitationTokenRequest>,
) -> Result<Json<InvitationPreview>, AppError> {
    // POST with the token in the body, not GET with it in the URL, so the token
    // doesn't end up in server and proxy logs.
    let preview: InvitationPreview = sqlx::query_as(
        "SELECT t.name AS organisation, i.email, i.role, u.name AS invited_by, i.expires_at
         FROM invitations i
         JOIN tenants t ON t.id = i.tenant_id
         LEFT JOIN users u ON u.id = i.invited_by
         WHERE i.token_hash = $1 AND i.accepted_at IS NULL AND i.expires_at > now()
           AND t.suspended_at IS NULL",
    )
    .bind(session::hash_token(req.token.trim()))
    .fetch_optional(&state.db)
    .await?
    .ok_or_else(|| AppError::BadRequest(INVALID_LINK.into()))?;
    Ok(Json(preview))
}

/// Accept an invitation and join the organisation with the invited role.
///
/// You must be logged in with the email address the invitation was sent to.
#[utoipa::path(
    post, path = "/invitations/accept", tag = "invitations",
    security(("bearer" = [])),
    request_body = InvitationTokenRequest,
    responses(
        (status = 200, description = "Joined; the organisation and your role in it", body = MyOrg),
        (status = 400, description = "Invalid, expired or cancelled link", body = ErrorBody),
        (status = 401, description = "Not logged in", body = ErrorBody),
        (status = 403, description = "Logged in as a different email address", body = ErrorBody),
        (status = 409, description = "Already a member", body = ErrorBody),
        (status = 422, description = "Body is valid JSON but the wrong shape (missing field, unknown value)", body = ErrorBody),
    )
)]
pub async fn accept_invitation(
    State(state): State<AppState>,
    auth: AuthUser,
    Json(req): Json<InvitationTokenRequest>,
) -> Result<Json<MyOrg>, AppError> {
    let token_hash = session::hash_token(req.token.trim());
    let mut tx = state.db.begin().await?;

    // `FOR UPDATE OF i` locks the invitation, so it can't be accepted twice at once.
    let (invitation_id, tenant_id, invited_email, role): (Uuid, Uuid, String, TenantRole) =
        sqlx::query_as(
            "SELECT i.id, i.tenant_id, i.email, i.role
             FROM invitations i JOIN tenants t ON t.id = i.tenant_id
             WHERE i.token_hash = $1 AND i.accepted_at IS NULL AND i.expires_at > now()
               AND t.suspended_at IS NULL
             FOR UPDATE OF i",
        )
        .bind(&token_hash)
        .fetch_optional(&mut *tx)
        .await?
        .ok_or_else(|| AppError::BadRequest(INVALID_LINK.into()))?;

    // The link proves access to the invited inbox; this makes sure it's used by the
    // account with that address, not by whoever the email was forwarded to.
    let my_email: String = sqlx::query_scalar("SELECT email FROM users WHERE id = $1")
        .bind(auth.id)
        .fetch_one(&mut *tx)
        .await?;
    if !my_email.eq_ignore_ascii_case(&invited_email) {
        return Err(AppError::ForbiddenBecause(format!(
            "this invitation was sent to {invited_email}; log in with that address to accept it"
        )));
    }

    let joined = sqlx::query(
        "INSERT INTO memberships (tenant_id, user_id, role) VALUES ($1, $2, $3)
         ON CONFLICT (tenant_id, user_id) DO NOTHING",
    )
    .bind(tenant_id)
    .bind(auth.id)
    .bind(role)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    if joined == 0 {
        return Err(AppError::Conflict(
            "you are already a member of this organisation".into(),
        ));
    }

    sqlx::query("UPDATE invitations SET accepted_at = now() WHERE id = $1")
        .bind(invitation_id)
        .execute(&mut *tx)
        .await?;
    audit::record(
        &mut tx,
        tenant_id,
        auth.id,
        AuditAction::InvitationAccepted,
        json!({ "invitation_id": invitation_id, "email": invited_email, "role": role }),
    )
    .await?;

    let org: MyOrg = sqlx::query_as(
        "SELECT t.id, t.name, t.slug, t.kind, m.role, t.suspended_at IS NOT NULL AS suspended
         FROM tenants t JOIN memberships m ON m.tenant_id = t.id
         WHERE t.id = $1 AND m.user_id = $2",
    )
    .bind(tenant_id)
    .bind(auth.id)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;

    Ok(Json(org))
}
