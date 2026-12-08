-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent statement per migration.)
--
-- Superseded by farm_products_product_id_farm_id_idx, which has product_id as
-- its leading column and so serves every lookup this one did.
DROP INDEX CONCURRENTLY IF EXISTS farm_products_product_id_idx;
