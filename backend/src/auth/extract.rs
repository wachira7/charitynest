//! Extractors: add one of these as a handler argument and Axum runs it before the
//! handler. If it fails, the handler never runs and the client gets the error.
//!
//! - [`AuthUser`]: any signed-in user (401 otherwise).
//! - [`OrgMember`]: a signed-in member of the organisation in the URL's `{org_id}`
//!   (404 otherwise, so outsiders can't even tell whether the organisation exists).
//! - [`PlatformStaff`]: a signed-in user with a platform role (403 otherwise).

use std::collections::HashMap;

use axum::{
    extract::{FromRequestParts, Path},
    http::{header::AUTHORIZATION, request::Parts},
};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

use super::session::hash_token;
use crate::{
    db::begin_tenant_tx,
    error::AppError,
    roles::{Action, PlatformRole, TenantRole},
    state::AppState,
};

/// The user who sent this request, from their bearer token.
#[derive(Debug, Clone)]
pub struct AuthUser {
    pub id: Uuid,
    pub platform_role: Option<PlatformRole>,
    /// Hash of the presented token; logout deletes the session by it.
    pub token_hash: Vec<u8>,
}

impl FromRequestParts<AppState> for AuthUser {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let token = parts
            .headers
            .get(AUTHORIZATION)
            .and_then(|value| value.to_str().ok())
            .and_then(|value| value.strip_prefix("Bearer "))
            .ok_or(AppError::Unauthorized)?;
        let token_hash = hash_token(token);

        // System context: sessions are invisible to the tenant role.
        let (id, platform_role): (Uuid, Option<PlatformRole>) = sqlx::query_as(
            "SELECT u.id, u.platform_role
             FROM sessions s JOIN users u ON u.id = s.user_id
             WHERE s.token_hash = $1 AND s.expires_at > now()",
        )
        .bind(&token_hash)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::Unauthorized)?;

        Ok(AuthUser {
            id,
            platform_role,
            token_hash,
        })
    }
}

/// A signed-in user acting inside the organisation named by `{org_id}` in the path.
#[derive(Debug, Clone)]
pub struct OrgMember {
    pub tenant_id: Uuid,
    pub user: AuthUser,
    pub role: TenantRole,
}

impl OrgMember {
    /// Fails with 403 unless this member's role allows `action`.
    pub fn require(&self, action: Action) -> Result<(), AppError> {
        if self.role.can(action) {
            Ok(())
        } else {
            Err(AppError::Forbidden)
        }
    }

    /// A transaction in which Postgres only shows this organisation's rows.
    pub async fn begin(&self, pool: &PgPool) -> Result<Transaction<'static, Postgres>, AppError> {
        Ok(begin_tenant_tx(pool, self.tenant_id, self.user.id).await?)
    }
}

impl FromRequestParts<AppState> for OrgMember {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let user = AuthUser::from_request_parts(parts, state).await?;

        let Path(params) = Path::<HashMap<String, String>>::from_request_parts(parts, state)
            .await
            .map_err(|_| AppError::NotFound)?;
        let tenant_id: Uuid = params
            .get("org_id")
            .and_then(|id| id.parse().ok())
            .ok_or(AppError::NotFound)?;

        let (role, name, suspension_reason): (TenantRole, String, Option<String>) = sqlx::query_as(
            "SELECT m.role, t.name, t.suspension_reason
                 FROM memberships m JOIN tenants t ON t.id = m.tenant_id
                 WHERE m.tenant_id = $1 AND m.user_id = $2",
        )
        .bind(tenant_id)
        .bind(user.id)
        .fetch_optional(&state.db)
        .await?
        .ok_or(AppError::NotFound)?;

        // Suspended organisations are closed to their members. They're told why;
        // outsiders still get 404 above.
        if let Some(reason) = suspension_reason {
            return Err(AppError::ForbiddenBecause(format!(
                "{name} is suspended: {reason}. Contact CharityNest support"
            )));
        }

        Ok(OrgMember {
            tenant_id,
            user,
            role,
        })
    }
}

/// A signed-in member of CharityNest's own staff: a super admin or platform admin.
///
/// The role is read from the database on every request (in [`AuthUser`]), so
/// removing someone's platform role takes effect at once, even mid-session.
#[derive(Debug, Clone)]
pub struct PlatformStaff {
    pub user: AuthUser,
    pub role: PlatformRole,
}

impl PlatformStaff {
    /// Fails with 403 unless this is the super admin.
    pub fn require_super_admin(&self) -> Result<(), AppError> {
        if self.role == PlatformRole::SuperAdmin {
            Ok(())
        } else {
            Err(AppError::ForbiddenBecause(
                "only the super admin can do this".into(),
            ))
        }
    }
}

impl FromRequestParts<AppState> for PlatformStaff {
    type Rejection = AppError;

    async fn from_request_parts(parts: &mut Parts, state: &AppState) -> Result<Self, AppError> {
        let user = AuthUser::from_request_parts(parts, state).await?;
        // `let ... else`: take the role out of the Option, or leave with 403.
        let Some(role) = user.platform_role else {
            return Err(AppError::Forbidden);
        };
        Ok(PlatformStaff { user, role })
    }
}
