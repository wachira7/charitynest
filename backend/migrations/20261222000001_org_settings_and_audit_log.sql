-- Organisation settings for funds, and an append-only audit log.

-- ---------------------------------------------------------------------------
-- Base currency: the currency the organisation keeps its books in (ISO 4217).
-- Chosen at registration; the API offers a fixed list (see `currency.rs`).
-- Approval threshold, in the currency's smallest unit (cents):
--   NULL = no approval needed, 0 = every transaction needs a second person,
--   N    = transactions above N need a second person.
-- ---------------------------------------------------------------------------
ALTER TABLE tenants
    ADD COLUMN currency char(3) NOT NULL DEFAULT 'KES'
        CONSTRAINT tenants_currency_format CHECK (currency ~ '^[A-Z]{3}$'),
    ADD COLUMN approval_threshold bigint
        CONSTRAINT tenants_approval_threshold_not_negative CHECK (approval_threshold >= 0);

-- Admins may change the threshold. The currency stays fixed (changing it would
-- silently change the meaning of every amount already recorded).
GRANT UPDATE (approval_threshold) ON tenants TO charitynest_app;

-- ---------------------------------------------------------------------------
-- Audit log: who did what, when. Rows are only ever added.
-- ---------------------------------------------------------------------------
CREATE TABLE audit_log (
    id          bigint GENERATED ALWAYS AS IDENTITY PRIMARY KEY,
    -- NULL for platform-wide events (e.g. a platform admin's actions, later).
    tenant_id   uuid REFERENCES tenants (id) ON DELETE CASCADE,
    -- No foreign key: the entry must survive whatever happens to the user row.
    actor_id    uuid,
    -- The actor's email when it happened, so the entry still reads correctly later.
    actor_email text,
    action      text NOT NULL,
    details     jsonb NOT NULL DEFAULT '{}',
    created_at  timestamptz NOT NULL DEFAULT now()
);
CREATE INDEX audit_log_tenant_id_idx ON audit_log (tenant_id, id DESC);

-- The app role may add and read entries, never change or remove them.
REVOKE ALL ON audit_log FROM charitynest_app;
GRANT SELECT, INSERT ON audit_log TO charitynest_app;

ALTER TABLE audit_log ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON audit_log
    USING (tenant_id = app_current_tenant())
    WITH CHECK (tenant_id = app_current_tenant());

-- Not even system context (the table owner) may rewrite history. Deleting an
-- organisation still removes its entries, through the cascade above.
CREATE FUNCTION audit_log_is_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION 'audit log entries cannot be changed'
        USING ERRCODE = 'insufficient_privilege';
END
$$;
CREATE TRIGGER audit_log_no_update BEFORE UPDATE ON audit_log
    FOR EACH ROW EXECUTE FUNCTION audit_log_is_append_only();
