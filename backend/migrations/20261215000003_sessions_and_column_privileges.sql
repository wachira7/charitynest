-- Login sessions, and tighter column privileges for the application role.

-- ---------------------------------------------------------------------------
-- Sessions: a random bearer token per login. Only its SHA-256 hash is stored,
-- so a database leak does not expose usable tokens. Deleting the row logs out.
-- ---------------------------------------------------------------------------
CREATE TABLE sessions (
    token_hash  bytea PRIMARY KEY,
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL
);
CREATE INDEX sessions_user_id_idx ON sessions (user_id);

-- Sessions are only touched in system context (login, logout, authentication).
-- Undo the default grant and enable RLS with no policies: deny-all for the app role.
REVOKE ALL ON sessions FROM charitynest_app;
ALTER TABLE sessions ENABLE ROW LEVEL SECURITY;

-- ---------------------------------------------------------------------------
-- Column privileges. Row policies decide WHICH rows the app role sees; these
-- decide WHICH columns it may read or change inside a tenant transaction.
-- ---------------------------------------------------------------------------

-- users: never expose password hashes to tenant code, and a user may only change
-- their own name (not their platform_role: no self-promotion to super_admin).
REVOKE SELECT, INSERT, UPDATE, DELETE ON users FROM charitynest_app;
GRANT SELECT (id, email, name, platform_role, created_at, updated_at) ON users TO charitynest_app;
GRANT UPDATE (name) ON users TO charitynest_app;

-- tenants: an organisation may edit its name and kind, but not its slug or its
-- suspension (platform admins only). Creating and deleting organisations is
-- done in system context.
REVOKE INSERT, UPDATE, DELETE ON tenants FROM charitynest_app;
GRANT UPDATE (name, kind) ON tenants TO charitynest_app;
