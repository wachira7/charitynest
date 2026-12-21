-- Transactions: money in (income) and out (expenses), in the organisation's currency,
-- with the approval rule from `tenants.approval_threshold`.
--
-- Life of a transaction:
--   recorded → approved                      (no approval needed: approved at once)
--   recorded → pending → approved | rejected (needs a second person)
--                      → withdrawn           (by whoever recorded it, or an admin)
-- Approved transactions never change. Mistakes are corrected with a reversing
-- entry (`reverses_id`), which cancels the original in every total.

CREATE TYPE transaction_direction AS ENUM ('income', 'expense');
CREATE TYPE transaction_status AS ENUM ('pending', 'approved', 'rejected', 'withdrawn');
CREATE TYPE payment_method AS ENUM (
    'cash', 'mobile_money', 'bank', 'card', 'cheque', 'crypto', 'other'
);

CREATE TABLE transactions (
    id                 uuid PRIMARY KEY DEFAULT gen_random_uuid(),
    -- Recording order, for paging.
    seq                bigint GENERATED ALWAYS AS IDENTITY UNIQUE,
    tenant_id          uuid NOT NULL REFERENCES tenants (id) ON DELETE CASCADE,
    direction          transaction_direction NOT NULL,
    -- In the organisation's currency, smallest unit (cents). Always positive; the
    -- direction says which way it went.
    amount             bigint NOT NULL CHECK (amount > 0),
    currency           char(3) NOT NULL,
    occurred_on        date NOT NULL,
    -- Income: who gave it. Expense: whose money paid for it (e.g. a grant). Optional
    -- (anonymous gifts, general expenses).
    funder_id          uuid,
    -- Expense: who was paid.
    payee              text CHECK (length(payee) <= 200),
    method             payment_method NOT NULL,
    -- Receipt number, M-Pesa code, cheque number, blockchain transaction hash, ...
    reference          text CHECK (length(reference) <= 200),
    description        text NOT NULL CHECK (length(description) BETWEEN 1 AND 500),

    -- Money that arrived in another currency (USD, ETH, ...): what was actually sent.
    -- `numeric` holds any precision exactly, including ETH's 18 decimal places.
    original_amount    numeric CHECK (original_amount > 0),
    original_currency  text CHECK (original_currency ~ '^[A-Z0-9]{2,10}$'),
    -- The rate used, if known. Not expected to multiply out exactly: fees.
    fx_rate            numeric CHECK (fx_rate > 0),

    reverses_id        uuid,

    needs_approval     boolean NOT NULL,
    status             transaction_status NOT NULL,
    recorded_by        uuid NOT NULL REFERENCES users (id),
    reviewed_by        uuid REFERENCES users (id),
    reviewed_at        timestamptz,
    review_note        text CHECK (length(review_note) <= 1000),
    created_at         timestamptz NOT NULL DEFAULT now(),

    UNIQUE (tenant_id, id),
    -- Composite keys: the funder, and the reversed transaction, must belong to the
    -- same organisation. Row-Level Security doesn't apply to foreign-key checks, so
    -- this is what stops a reference across organisations.
    FOREIGN KEY (tenant_id, funder_id) REFERENCES funders (tenant_id, id),
    FOREIGN KEY (tenant_id, reverses_id) REFERENCES transactions (tenant_id, id),

    CONSTRAINT original_amount_and_currency_together
        CHECK ((original_amount IS NULL) = (original_currency IS NULL)),
    CONSTRAINT fx_rate_needs_original_amount
        CHECK (fx_rate IS NULL OR original_amount IS NOT NULL),
    CONSTRAINT payee_only_on_expenses
        CHECK (payee IS NULL OR direction = 'expense'),
    -- Without approval a transaction is approved at once.
    CONSTRAINT approved_unless_approval_needed
        CHECK (needs_approval OR status = 'approved'),
    -- Every decision after `pending` says who made it and when.
    CONSTRAINT decisions_are_signed
        CHECK (status = 'pending' OR NOT needs_approval
               OR (reviewed_by IS NOT NULL AND reviewed_at IS NOT NULL)),
    -- Four eyes: nobody approves or rejects their own transaction.
    CONSTRAINT four_eyes
        CHECK (status NOT IN ('approved', 'rejected') OR NOT needs_approval
               OR reviewed_by <> recorded_by),
    CONSTRAINT rejections_have_a_reason
        CHECK (status <> 'rejected' OR review_note IS NOT NULL)
);
CREATE INDEX transactions_tenant_seq_idx ON transactions (tenant_id, seq DESC);
CREATE INDEX transactions_tenant_funder_idx ON transactions (tenant_id, funder_id);
CREATE INDEX transactions_tenant_status_idx ON transactions (tenant_id, status);
-- At most one live (pending or approved) reversal per transaction.
CREATE UNIQUE INDEX transactions_one_reversal ON transactions (reverses_id)
    WHERE reverses_id IS NOT NULL AND status IN ('pending', 'approved');

ALTER TABLE transactions ENABLE ROW LEVEL SECURITY;
CREATE POLICY tenant_isolation ON transactions
    USING (tenant_id = app_current_tenant())
    WITH CHECK (tenant_id = app_current_tenant());

-- The app records transactions and decides pending ones; nothing else changes.
REVOKE ALL ON transactions FROM charitynest_app;
GRANT SELECT, INSERT ON transactions TO charitynest_app;
GRANT UPDATE (status, reviewed_by, reviewed_at, review_note) ON transactions TO charitynest_app;

-- Once decided, a transaction is final, for everyone (even the table owner).
CREATE FUNCTION transactions_only_pending_change() RETURNS trigger
    LANGUAGE plpgsql
    AS $$
BEGIN
    IF OLD.status <> 'pending' THEN
        RAISE EXCEPTION 'transaction % is % and can no longer change', OLD.id, OLD.status
            USING ERRCODE = 'insufficient_privilege';
    END IF;
    IF NEW.status = 'pending' THEN
        RAISE EXCEPTION 'a pending transaction can only be approved, rejected or withdrawn'
            USING ERRCODE = 'check_violation';
    END IF;
    RETURN NEW;
END
$$;
CREATE TRIGGER transactions_only_pending_change BEFORE UPDATE ON transactions
    FOR EACH ROW EXECUTE FUNCTION transactions_only_pending_change();
