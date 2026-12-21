-- Funders: where an organisation's money comes from. External donors and grant
-- makers, and the organisation itself (offerings, member contributions, fundraising).

CREATE TYPE funder_kind AS ENUM (
    'individual',    -- a person
    'organisation',  -- foundation, NGO, company, church body, ...
    'government',    -- national or county government, public agencies
    'internal'       -- the organisation's own money: offerings, dues, fundraising
);

CREATE TABLE funders (
    id           uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    tenant_id    uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 200),
    kind         funder_kind NOT NULL,
    email        text,
    phone        text,
    notes        text CHECK (length(notes) <= 2000),
    -- Funders are archived, never deleted: transactions will keep pointing at them.
    archived_at  timestamptz,
    created_by   uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    updated_at   timestamptz NOT NULL DEFAULT now(),
    -- Lets transactions use a composite foreign key (tenant_id, funder_id), so the
    -- database itself refuses a transaction pointing at another organisation's funder.
    UNIQUE (tenant_id, id)
);
CREATE INDEX funders_tenant_name_idx ON funders (tenant_id, lower(name));
CREATE TRIGGER funders_updated_at BEFORE UPDATE ON funders
    FOR EACH ROW EXECUTE FUNCTION set_updated_at();

ALTER TABLE funders ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON funders
    USING (tenant_id = app_current_tenant())
    WITH CHECK (tenant_id = app_current_tenant());

-- Archive instead of delete; the tenant and creator never change.
REVOKE ALL ON funders FROM charitynest_app;
GRANT SELECT, INSERT ON funders TO charitynest_app;
GRANT UPDATE (name, kind, email, phone, notes, archived_at) ON funders TO charitynest_app;

-- Every organisation starts with an "Own funds" funder for money it raises itself.
CREATE FUNCTION add_own_funds_funder() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    INSERT INTO funders (tenant_id, name, kind) VALUES (NEW.id, 'Own funds', 'internal');
    RETURN NULL;
END
$$;
CREATE TRIGGER tenants_add_own_funds AFTER INSERT ON tenants
    FOR EACH ROW EXECUTE FUNCTION add_own_funds_funder();

-- ...including the organisations that already exist.
INSERT INTO funders (tenant_id, name, kind)
SELECT id, 'Own funds', 'internal' FROM tenants;
