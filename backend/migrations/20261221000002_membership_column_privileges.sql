-- Inside an organisation the app role may change a member's role, nothing else:
-- a membership can't be moved to another user or organisation by an UPDATE.
REVOKE UPDATE ON memberships FROM charitynest_app;
GRANT UPDATE (role) ON memberships TO charitynest_app;

-- Invitations are created, listed and cancelled in tenant context, but only ever
-- accepted in system context, so the app role never needs to update them.
REVOKE UPDATE ON invitations FROM charitynest_app;
