-- Platform administration: why an organisation was suspended.
--
-- Platform staff work in system context (the pool directly, no tenant role), so
-- the app role gets no new privileges here: organisations still can't suspend or
-- restore themselves.

ALTER TABLE tenants
    ADD COLUMN suspension_reason text
        CHECK (char_length(suspension_reason) BETWEEN 1 AND 500),
    -- Both set (suspended) or both empty (active).
    ADD CONSTRAINT suspension_has_a_reason
        CHECK ((suspended_at IS NULL) = (suspension_reason IS NULL));

-- Platform-wide audit entries (tenant_id NULL), newest first.
CREATE INDEX audit_log_platform_idx ON audit_log (id DESC) WHERE tenant_id IS NULL;
