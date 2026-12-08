-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent statement per migration.)
--
-- Superseded by farm_categories_category_id_farm_id_idx (same leading column).
DROP INDEX CONCURRENTLY IF EXISTS farm_categories_category_id_idx;
