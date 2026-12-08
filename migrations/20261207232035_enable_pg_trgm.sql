-- Trigram matching, so GET /farms?q= (ILIKE '%term%') can use an index instead
-- of reading every farm. See the next migration for the index itself.
--
-- Optional, like pg_cron: the extension ships with Postgres' contrib package
-- and is a trusted extension (a database owner can create it without being
-- superuser), but a server built without contrib, or a role without CREATE on
-- the database, should not block the rest of the schema. Search gives the same
-- results without it, only without the index.
--   0A000 feature_not_supported  "extension ... is not available" (PG 15+)
--   58P01 undefined_file         missing control file (older servers)
--   42501 insufficient_privilege no CREATE on the database
DO
$$
    BEGIN
        CREATE EXTENSION IF NOT EXISTS pg_trgm;
    EXCEPTION
        WHEN feature_not_supported OR undefined_file OR insufficient_privilege THEN
            RAISE WARNING 'pg_trgm is not available on this Postgres instance (%); skipping. Free-text farm search still works, without the trigram index.', SQLERRM;
    END;
$$;
