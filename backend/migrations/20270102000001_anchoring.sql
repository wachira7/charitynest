-- Anchoring: each organisation's approved transactions, month by month, reduced to
-- one fingerprint (a Merkle root) that's published on a blockchain.
--
-- A transaction belongs to the month it was APPROVED in, Nairobi time, not the month
-- the money moved. So once a month is over, nothing can be added to it.
--
-- Written only by the background task, in system context. Organisations can read
-- their own rows. Nothing here ever changes once written.

CREATE TABLE anchors (
    tenant_id   uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    period      integer NOT NULL
                CHECK (period BETWEEN 200001 AND 999912 AND period % 100 BETWEEN 1 AND 12),
    root        bytea NOT NULL CHECK (length(root) = 32),
    records     integer NOT NULL CHECK (records > 0),
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (tenant_id, period)
);

-- The transactions behind each root. The salt is random, so that nobody can guess a
-- transaction's contents and confirm the guess against its hash.
CREATE TABLE anchor_records (
    tenant_id       uuid NOT NULL,
    transaction_id  uuid NOT NULL,
    period          integer NOT NULL,
    salt            bytea NOT NULL CHECK (length(salt) = 32),
    record_hash     bytea NOT NULL CHECK (length(record_hash) = 32),
    PRIMARY KEY (tenant_id, transaction_id),
    FOREIGN KEY (tenant_id, period) REFERENCES anchors (tenant_id, period) ON DELETE CASCADE,
    FOREIGN KEY (tenant_id, transaction_id) REFERENCES transactions (tenant_id, id)
        ON DELETE CASCADE
);
CREATE INDEX anchor_records_period_idx ON anchor_records (tenant_id, period);

-- Where each root was published. Keyed by chain and contract, so moving from a test
-- network to another one publishes every month again there.
CREATE TABLE anchor_publications (
    tenant_id     uuid NOT NULL,
    period        integer NOT NULL,
    chain_id      bigint NOT NULL,
    contract      text NOT NULL CHECK (contract ~ '^0x[0-9a-fA-F]{40}$'),
    -- NULL if the server stopped between publishing and saving this row.
    tx_hash       text CHECK (tx_hash ~ '^0x[0-9a-f]{64}$'),
    -- The blockchain's own time for it.
    published_at  timestamptz NOT NULL,
    PRIMARY KEY (tenant_id, period, chain_id, contract),
    FOREIGN KEY (tenant_id, period) REFERENCES anchors (tenant_id, period) ON DELETE CASCADE
);

CREATE FUNCTION anchoring_is_append_only() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    RAISE EXCEPTION '% rows can not be changed', TG_TABLE_NAME
        USING ERRCODE = 'insufficient_privilege';
END
$$;
CREATE TRIGGER anchors_no_update BEFORE UPDATE ON anchors
    FOR EACH ROW EXECUTE FUNCTION anchoring_is_append_only();
CREATE TRIGGER anchor_records_no_update BEFORE UPDATE ON anchor_records
    FOR EACH ROW EXECUTE FUNCTION anchoring_is_append_only();
CREATE TRIGGER anchor_publications_no_update BEFORE UPDATE ON anchor_publications
    FOR EACH ROW EXECUTE FUNCTION anchoring_is_append_only();

ALTER TABLE anchors ENABLE ROW LEVEL SECURITY;
ALTER TABLE anchor_records ENABLE ROW LEVEL SECURITY;
ALTER TABLE anchor_publications ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON anchors USING (tenant_id = app_current_tenant());
CREATE POLICY tenant_isolation ON anchor_records USING (tenant_id = app_current_tenant());
CREATE POLICY tenant_isolation ON anchor_publications USING (tenant_id = app_current_tenant());

REVOKE ALL ON anchors, anchor_records, anchor_publications FROM charitynest_app;
GRANT SELECT ON anchors, anchor_records, anchor_publications TO charitynest_app;
