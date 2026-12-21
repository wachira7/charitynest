//! Who may do what.
//!
//! Two independent kinds of role:
//! - [`PlatformRole`]: CharityNest staff, stored on the user (`users.platform_role`).
//! - [`TenantRole`]: a person's role inside one organisation, stored on the
//!   membership (`memberships.role`), so the same person can be an admin in one
//!   organisation and a member in another.
//!
//! Permissions are code, not data: [`TenantRole::can`] uses an exhaustive `match`,
//! so adding a role or an action fails to compile until every case is decided.

use serde::{Deserialize, Serialize};
use utoipa::ToSchema;

/// Platform-wide staff roles. Ordinary users have no platform role (`None`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "platform_role", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum PlatformRole {
    /// The platform owner: full control, including managing platform admins.
    SuperAdmin,
    /// Platform staff: support and moderation (e.g. suspending an organisation).
    PlatformAdmin,
}

/// A member's role within one organisation (tenant).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, ToSchema, sqlx::Type)]
#[sqlx(type_name = "tenant_role", rename_all = "snake_case")]
#[serde(rename_all = "snake_case")]
pub enum TenantRole {
    Admin,
    Treasurer,
    Secretary,
    Member,
}

/// Things a member can try to do inside their organisation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    /// Invite and remove members, change their roles.
    ManageMembers,
    /// Edit the organisation's name, profile and settings.
    ManageSettings,
    /// Add and edit funders (donors, grant makers, the org itself).
    ManageFunders,
    /// Record and edit incoming funds and expenses.
    RecordFinances,
    /// See financial records and reports.
    ViewFinances,
    /// Approve or reject transactions recorded by someone else.
    ApproveFinances,
    /// Read the organisation's audit log.
    ViewAuditLog,
    /// Manage projects, documents and announcements.
    ManageDocuments,
    /// See dashboards and published reports.
    ViewDashboard,
}

impl TenantRole {
    /// Every role, e.g. to find which roles may perform an action.
    pub const ALL: [TenantRole; 4] = [
        TenantRole::Admin,
        TenantRole::Treasurer,
        TenantRole::Secretary,
        TenantRole::Member,
    ];

    /// The roles allowed to perform `action`, e.g. who counts as an approver.
    pub fn allowed_to(action: Action) -> Vec<TenantRole> {
        Self::ALL
            .into_iter()
            .filter(|role| role.can(action))
            .collect()
    }

    /// The role's name as written in the API and the database, e.g. `"treasurer"`.
    pub fn as_str(self) -> &'static str {
        match self {
            TenantRole::Admin => "admin",
            TenantRole::Treasurer => "treasurer",
            TenantRole::Secretary => "secretary",
            TenantRole::Member => "member",
        }
    }

    /// Whether this role is allowed to perform `action`.
    pub fn can(self, action: Action) -> bool {
        use Action::*;
        use TenantRole::*;

        match (self, action) {
            (Admin, _) => true,

            (
                Treasurer,
                ManageFunders | RecordFinances | ViewFinances | ApproveFinances | ViewAuditLog
                | ViewDashboard,
            ) => true,
            (Treasurer, ManageMembers | ManageSettings | ManageDocuments) => false,

            (Secretary, ManageDocuments | ViewFinances | ViewDashboard) => true,
            (
                Secretary,
                ManageMembers | ManageSettings | ManageFunders | RecordFinances | ApproveFinances
                | ViewAuditLog,
            ) => false,

            (Member, ViewDashboard) => true,
            (Member, _) => false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{Action::*, TenantRole::*};

    #[test]
    fn admin_can_do_everything() {
        for action in [
            ManageMembers,
            ManageSettings,
            ManageFunders,
            RecordFinances,
            ViewFinances,
            ApproveFinances,
            ViewAuditLog,
            ManageDocuments,
            ViewDashboard,
        ] {
            assert!(Admin.can(action), "admin should be allowed {action:?}");
        }
    }

    #[test]
    fn only_admins_manage_members() {
        assert!(Admin.can(ManageMembers));
        assert!(!Treasurer.can(ManageMembers));
        assert!(!Secretary.can(ManageMembers));
        assert!(!Member.can(ManageMembers));
    }

    #[test]
    fn only_admin_and_treasurer_touch_money() {
        assert!(Treasurer.can(RecordFinances));
        assert!(!Secretary.can(RecordFinances));
        assert!(!Member.can(RecordFinances));
        // The secretary can read the books but not change them.
        assert!(Secretary.can(ViewFinances));
    }

    #[test]
    fn approvers_are_admins_and_treasurers() {
        assert_eq!(
            super::TenantRole::allowed_to(ApproveFinances),
            vec![Admin, Treasurer]
        );
        assert_eq!(
            super::TenantRole::allowed_to(ViewAuditLog),
            vec![Admin, Treasurer]
        );
    }

    #[test]
    fn members_only_view_dashboards() {
        assert!(Member.can(ViewDashboard));
        assert!(!Member.can(ViewFinances));
    }
}
