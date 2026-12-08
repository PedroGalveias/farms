-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent build per migration.)
--
-- Replaces farm_products_product_id_idx (product_id) with (product_id, farm_id).
-- The product filter on GET /farms asks "which farms carry product X" and only
-- needs farm_id, which the composite index holds, so it becomes an index-only
-- scan instead of a heap visit per row. The old index is dropped in the next
-- migration, after this one exists, so the reverse lookup is never unindexed.
CREATE INDEX CONCURRENTLY IF NOT EXISTS farm_products_product_id_farm_id_idx
    ON farm_products (product_id, farm_id);
