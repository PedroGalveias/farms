-- Trigram index over farm name and address for GET /farms?q=.
--
-- `ILIKE '%term%'` cannot use a B-tree index, so without this every search reads
-- the whole table. One multi-column GIN index serves both columns: the query's
-- `name ILIKE $1 OR address ILIKE $1` becomes a BitmapOr of two scans of it.
-- Measured at 100k farms, a search with few matches went from ~86 ms reading
-- every farm to ~0.3 ms. Terms shorter than 3 characters produce no trigrams,
-- which is why the API rejects `q` under 3 characters.
--
-- fastupdate = off: by default GIN queues new entries in a "pending list" that
-- every search must scan in full until vacuum merges it (up to 4 MB). Measured
-- at 100k farms right after a bulk insert, that made the 0.3 ms search above
-- take ~60 ms. Farms are read on every directory request and written rarely,
-- so entries go straight into the index instead, at a small cost per write.
--
-- Only built when the previous migration could install pg_trgm; otherwise
-- search runs without it. That condition needs a DO block, and a DO block runs
-- inside a transaction, so this cannot be CREATE INDEX CONCURRENTLY: it takes a
-- write lock on farms while it builds. That is milliseconds at today's size. On
-- a large live table, build it by hand first with the same name,
--   CREATE INDEX CONCURRENTLY farms_name_address_trgm_idx
--       ON farms USING gin (name gin_trgm_ops, address gin_trgm_ops)
--       WITH (fastupdate = off);
-- and IF NOT EXISTS turns this migration into a no-op.
DO
$$
    BEGIN
        IF EXISTS (SELECT 1 FROM pg_extension WHERE extname = 'pg_trgm') THEN
            CREATE INDEX IF NOT EXISTS farms_name_address_trgm_idx
                ON farms USING gin (name gin_trgm_ops, address gin_trgm_ops)
                WITH (fastupdate = off);
        ELSE
            RAISE WARNING 'pg_trgm is not installed; skipping farms_name_address_trgm_idx. Free-text farm search still works, without the index.';
        END IF;
    END;
$$;
