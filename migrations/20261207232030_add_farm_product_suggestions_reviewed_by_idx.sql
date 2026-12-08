-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent build per migration.)
--
-- Same foreign-key check as submitted_by, on user deletion. Partial, because
-- unreviewed rows have reviewed_by NULL and can never match the check; the
-- planner proves `reviewed_by = $1` implies NOT NULL, so the check still uses it.
CREATE INDEX CONCURRENTLY IF NOT EXISTS farm_product_suggestions_reviewed_by_idx
    ON farm_product_suggestions (reviewed_by)
    WHERE reviewed_by IS NOT NULL;
