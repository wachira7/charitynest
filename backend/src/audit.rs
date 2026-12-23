//! The audit log: an append-only record of who did what in an organisation.
//!
//! Handlers call [`record`] inside the same transaction as the change itself, so
//! the change and its log entry are saved together or not at all. The database
//! only lets the app add and read entries (see the migration), never edit them.

use serde::Serialize;
use serde_json::Value;
use sqlx::PgConnection;
use utoipa::ToSchema;
use uuid::Uuid;

/// What happened. Stored as text (e.g. `"member_role_changed"`), so new kinds of
/// event need no migration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum AuditAction {
    OrganisationCreated,
    OrganisationUpdated,
    ApprovalThresholdChanged,
    InvitationSent,
    InvitationCancelled,
    InvitationAccepted,
    MemberRoleChanged,
    MemberRemoved,
    MemberLeft,
    FunderCreated,
    FunderUpdated,
    TransactionRecorded,
    TransactionApproved,
    TransactionRejected,
    TransactionWithdrawn,
    /// By platform staff; also in the organisation's own log.
    OrganisationSuspended,
    OrganisationRestored,
    /// Platform-wide (no organisation).
    StaffAdded,
    StaffRemoved,
}

impl AuditAction {
    pub fn as_str(self) -> &'static str {
        match self {
            AuditAction::OrganisationCreated => "organisation_created",
            AuditAction::OrganisationUpdated => "organisation_updated",
            AuditAction::ApprovalThresholdChanged => "approval_threshold_changed",
            AuditAction::InvitationSent => "invitation_sent",
            AuditAction::InvitationCancelled => "invitation_cancelled",
            AuditAction::InvitationAccepted => "invitation_accepted",
            AuditAction::MemberRoleChanged => "member_role_changed",
            AuditAction::MemberRemoved => "member_removed",
            AuditAction::MemberLeft => "member_left",
            AuditAction::FunderCreated => "funder_created",
            AuditAction::FunderUpdated => "funder_updated",
            AuditAction::TransactionRecorded => "transaction_recorded",
            AuditAction::TransactionApproved => "transaction_approved",
            AuditAction::TransactionRejected => "transaction_rejected",
            AuditAction::TransactionWithdrawn => "transaction_withdrawn",
            AuditAction::OrganisationSuspended => "organisation_suspended",
            AuditAction::OrganisationRestored => "organisation_restored",
            AuditAction::StaffAdded => "staff_added",
            AuditAction::StaffRemoved => "staff_removed",
        }
    }
}

/// Adds an entry for `tenant_id`, made by `actor_id`, with event-specific `details`.
///
/// Pass the transaction that makes the change (`&mut *tx`), in tenant or system
/// context. The actor's current email is saved with the entry.
///
/// `tenant_id` is `impl Into<Option<Uuid>>`: callers pass a plain `Uuid` for an
/// organisation's entry, or `None` for a platform-wide one, without wrapping.
pub async fn record(
    conn: &mut PgConnection,
    tenant_id: impl Into<Option<Uuid>>,
    actor_id: Uuid,
    action: AuditAction,
    details: Value,
) -> Result<(), sqlx::Error> {
    sqlx::query(
        "INSERT INTO audit_log (tenant_id, actor_id, actor_email, action, details)
         VALUES ($1, $2, (SELECT email FROM users WHERE id = $2), $3, $4)",
    )
    .bind(tenant_id.into())
    .bind(actor_id)
    .bind(action.as_str())
    .bind(details)
    .execute(conn)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::AuditAction::*;

    #[test]
    fn as_str_matches_the_json_name() {
        for action in [
            OrganisationCreated,
            OrganisationUpdated,
            ApprovalThresholdChanged,
            InvitationSent,
            InvitationCancelled,
            InvitationAccepted,
            MemberRoleChanged,
            MemberRemoved,
            MemberLeft,
            FunderCreated,
            FunderUpdated,
            TransactionRecorded,
            TransactionApproved,
            TransactionRejected,
            TransactionWithdrawn,
            OrganisationSuspended,
            OrganisationRestored,
            StaffAdded,
            StaffRemoved,
        ] {
            let json = serde_json::to_value(action).unwrap();
            assert_eq!(json, action.as_str(), "{action:?}");
        }
    }
}
