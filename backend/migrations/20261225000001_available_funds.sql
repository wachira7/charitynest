-- How much of a "pot" can still be spent. A pot is one funder's money, or (funder
-- NULL) money that isn't linked to any funder.
--
--   approved money in  (income, and reversals of expenses)
-- - approved money out (expenses, and reversals of income)
-- - pending money out  (reserved, so two pending expenses can't promise the same money)
--
-- Pending income isn't counted until it's approved. The API refuses an expense
-- bigger than this; reversals (corrections) are always allowed.
--
-- `(direction = 'income') = (reverses_id IS NULL)` is true for money coming in:
-- income that isn't a reversal, or the reversal of an expense.
CREATE FUNCTION available_funds(p_tenant_id uuid, p_funder_id uuid) RETURNS bigint
LANGUAGE sql STABLE AS $$
    SELECT (
        coalesce(sum(CASE WHEN (direction = 'income') = (reverses_id IS NULL)
                          THEN amount ELSE -amount END)
                 FILTER (WHERE status = 'approved'), 0)
      - coalesce(sum(amount)
                 FILTER (WHERE status = 'pending'
                           AND (direction = 'expense') = (reverses_id IS NULL)), 0)
    )::bigint
    FROM transactions
    WHERE tenant_id = p_tenant_id
      AND funder_id IS NOT DISTINCT FROM p_funder_id
$$;
