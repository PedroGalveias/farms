-- no-transaction
-- (sqlx directive: must stay the first line. CREATE INDEX CONCURRENTLY cannot
-- run inside a transaction, and a file with several statements also runs as
-- one implicit transaction, so each concurrent build gets its own migration.)
--
-- Deleting a farm cascades to its suggestions. The only existing index starting
-- with farm_id (farm_product_suggestions_unique_pending_idx) is partial on
-- PENDING, so the cascade could not use it and scanned the whole suggestion
-- history, which grows without bound.
--
-- If this fails part-way it leaves an INVALID index that IF NOT EXISTS would
-- then silently skip: DROP INDEX CONCURRENTLY it and re-run. Check with
--   SELECT indexrelid::regclass FROM pg_index WHERE NOT indisvalid;
CREATE INDEX CONCURRENTLY IF NOT EXISTS farm_product_suggestions_farm_id_idx
    ON farm_product_suggestions (farm_id);
