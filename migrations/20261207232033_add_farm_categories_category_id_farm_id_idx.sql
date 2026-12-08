-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent build per migration.)
--
-- Replaces farm_categories_category_id_idx (category_id) with
-- (category_id, farm_id), for the same reason as farm_products: the category
-- filter on GET /farms and the counts on GET /facets only need farm_id, so this
-- allows index-only scans. The old index is dropped in the next migration.
CREATE INDEX CONCURRENTLY IF NOT EXISTS farm_categories_category_id_farm_id_idx
    ON farm_categories (category_id, farm_id);
