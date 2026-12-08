-- no-transaction
-- (sqlx directive, see 20261207232022: one concurrent build per migration.)
--
-- Deleting a user checks this foreign key; without an index that check scans
-- every suggestion. Also serves a future "my suggestions" listing.
CREATE INDEX CONCURRENTLY IF NOT EXISTS farm_product_suggestions_submitted_by_idx
    ON farm_product_suggestions (submitted_by);
