-- Tenancy and auth: users, organisations (tenants), memberships with roles, invitations.
--
-- Isolation model: shared tables + PostgreSQL Row-Level Security (RLS).
-- Request handlers run inside a "tenant transaction" that switches to the
-- `charitynest_app` role and sets `app.tenant_id` / `app.user_id`. The RLS policies
-- below then make other tenants' rows invisible, even if a query forgets a
-- `WHERE tenant_id = ...`.

-- ---------------------------------------------------------------------------
-- Application role (no login; the server switches to it with SET LOCAL ROLE).
-- Roles are cluster-wide, so creation must tolerate the role already existing.
-- ---------------------------------------------------------------------------
DO $$
BEGIN
    CREATE ROLE charitynest_app NOLOGIN NOSUPERUSER NOBYPASSRLS;
EXCEPTION
    WHEN duplicate_object THEN NULL;
    WHEN unique_violation THEN NULL;  -- two migrations racing (parallel test DBs)
END
$$;

-- The login user must be a member of the role to switch to it (superusers
-- already can; managed Postgres such as AWS RDS needs the explicit grant).
DO $$
BEGIN
    EXECUTE format('GRANT charitynest_app TO %I', current_user);
EXCEPTION
    WHEN others THEN NULL;
END
$$;

-- Current tenant/user for this transaction, or NULL when unset.
-- (After a SET LOCAL ends, an unset custom setting reads as '' rather than NULL.)
CREATE FUNCTION app_current_tenant() RETURNS uuid
    LANGUAGE sql STABLE
    AS $$ SELECT NULLIF(current_setting('app.tenant_id', true), '')::uuid $$;

CREATE FUNCTION app_current_user() RETURNS uuid
    LANGUAGE sql STABLE
    AS $$ SELECT NULLIF(current_setting('app.user_id', true), '')::uuid $$;

-- ---------------------------------------------------------------------------
-- Types
-- ---------------------------------------------------------------------------
CREATE TYPE platform_role AS ENUM ('super_admin', 'platform_admin');
CREATE TYPE tenant_kind   AS ENUM ('religious', 'ngo', 'other');
CREATE TYPE tenant_role   AS ENUM ('admin', 'treasurer', 'secretary', 'member');

-- ---------------------------------------------------------------------------
-- Users: one row per person, across all organisations.
-- ---------------------------------------------------------------------------
CREATE TABLE users (
    id             uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    email          text NOT NULL,
    name           text NOT NULL,
    password_hash  text NOT NULL,
    platform_role  platform_role,          -- NULL for ordinary users
    created_at     timestamptz NOT NULL DEFAULT now(),
    updated_at     timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX users_email_key ON users (lower(email));
CREATE TRIGGER users_updated_at BEFORE UPDATE ON users
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- ---------------------------------------------------------------------------
-- Tenants: the organisations (churches, mosques, NGOs, ...).
-- ---------------------------------------------------------------------------
CREATE TABLE tenants (
    id            uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    name          text NOT NULL,
    slug          text NOT NULL UNIQUE CHECK (slug ~ '^[a-z0-9]+(-[a-z0-9]+)*$'),
    kind          tenant_kind NOT NULL,
    suspended_at  timestamptz,             -- set by platform admins
    created_at    timestamptz NOT NULL DEFAULT now(),
    updated_at    timestamptz NOT NULL DEFAULT now()
);
CREATE TRIGGER tenants_updated_at BEFORE UPDATE ON tenants
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- ---------------------------------------------------------------------------
-- Memberships: which user belongs to which tenant, and with what role.
-- ---------------------------------------------------------------------------
CREATE TABLE memberships (
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    role        tenant_role NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    updated_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, user_id)
);
CREATE INDEX memberships_user_id_idx ON memberships (user_id);
CREATE TRIGGER memberships_updated_at BEFORE UPDATE ON memberships
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

-- An organisation must never be left without an admin: block any update or
-- delete that removes the last one (unless the whole tenant is being deleted).
CREATE FUNCTION ensure_tenant_has_admin() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.role = 'admin'
       AND EXISTS (SELECT 1 FROM tenants WHERE id = OLD.tenant_id)
       AND NOT EXISTS (
           SELECT 1 FROM memberships
           WHERE tenant_id = OLD.tenant_id AND role = 'admin'
       )
    THEN
        RAISE EXCEPTION 'organisation % must keep at least one admin', OLD.tenant_id
            USING ERRCODE = 'check_violation', CONSTRAINT = 'tenant_has_admin';
    END IF;
    RETURN NULL;
END
$$;
CREATE TRIGGER memberships_keep_admin AFTER UPDATE OR DELETE ON memberships
    FOR EACH ROW EXECUTE FUNCTION ensure_tenant_has_admin();

-- ---------------------------------------------------------------------------
-- Invitations: an admin invites an email address with a role. Only a hash of
-- the token is stored, so a database leak does not expose usable invite links.
-- ---------------------------------------------------------------------------
CREATE TABLE invitations (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    email        text NOT NULL,
    role         tenant_role NOT NULL,
    token_hash   bytea NOT NULL UNIQUE,
    invited_by   uuid REFERENCES users (id) ON DELETE SET NULL,
    expires_at   timestamptz NOT NULL,
    accepted_at  timestamptz,
    created_at   timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX invitations_tenant_id_idx ON invitations (tenant_id);
-- At most one open invitation per email per organisation.
CREATE UNIQUE INDEX invitations_open_email_key ON invitations (tenant_id, lower(email))
    WHERE accepted_at IS NULL;

-- ---------------------------------------------------------------------------
-- Row-Level Security
-- ---------------------------------------------------------------------------
GRANT SELECT, INSERT, UPDATE, DELETE ON users, tenants, memberships, invitations
    TO charitynest_app;
-- Tables created by later migrations get the same grants automatically.
ALTER DEFAULT PRIVILEGES IN SCHEMA public
    GRANT SELECT, INSERT, UPDATE, DELETE ON TABLES TO charitynest_app;

ALTER TABLE tenants     ENABLE ROW LEVEL SECURITY;
ALTER TABLE memberships ENABLE ROW LEVEL SECURITY;
ALTER TABLE invitations ENABLE ROW LEVEL SECURITY;
ALTER TABLE users       ENABLE ROW LEVEL SECURITY;

-- A tenant sees and changes only its own organisation row.
CREATE POLICY tenant_isolation ON tenants
    USING (id = app_current_tenant())
    WITH CHECK (id = app_current_tenant());

CREATE POLICY tenant_isolation ON memberships
    USING (tenant_id = app_current_tenant())
    WITH CHECK (tenant_id = app_current_tenant());

CREATE POLICY tenant_isolation ON invitations
    USING (tenant_id = app_current_tenant())
    WITH CHECK (tenant_id = app_current_tenant());

-- Users: you can see yourself and the members of the current organisation,
-- and update only yourself. Creating users (sign-up) happens outside tenant context.
CREATE POLICY users_visible ON users FOR SELECT
    USING (
        id = app_current_user()
        OR EXISTS (
            SELECT 1 FROM memberships m
            WHERE m.user_id = users.id AND m.tenant_id = app_current_tenant()
        )
    );
CREATE POLICY users_update_self ON users FOR UPDATE
    USING (id = app_current_user())
    WITH CHECK (id = app_current_user());
