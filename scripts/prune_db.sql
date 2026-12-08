-- Drop the per-test databases left behind by `cargo test`.
--
-- The test harness creates one database per test, named with a random UUID
-- (`Uuid::new_v4()` in tests/common/mod.rs), and never drops it. Only names that
-- are a complete, lowercase, hyphenated UUID match, so `farms`, `postgres`, the
-- templates and any other database you created (e.g. a `farms_scale` copy) are
-- never touched.
--
-- Run against the maintenance database, not one of the targets:
--   docker exec -i <postgres-container> psql -U postgres -d postgres < scripts/prune_db.sql
--
-- Each DROP runs as its own statement via \gexec (DROP DATABASE cannot run in a
-- transaction). A database still in use, e.g. by a test run in progress, fails
-- with "is being accessed by other users" and is skipped; the rest still drop.
-- No WITH (FORCE), so a running test suite is never disconnected.

-- What will be dropped.
SELECT count(*)                                           AS test_databases,
       pg_size_pretty(sum(pg_database_size(datname)))     AS total_size
FROM pg_database
WHERE NOT datistemplate
  AND datname ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$';

SELECT format('DROP DATABASE %I;', datname)
FROM pg_database
WHERE NOT datistemplate
  AND datname ~ '^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$'
ORDER BY datname
\gexec
