-- A search of the audit log is for part of a word, which only trigrams can index. Without
-- this, a word that few entries have made each search read the whole log, twice: for the
-- page and for the count. Words of one or two letters still do.

-- Trusted since PostgreSQL 13: the owner of the database may add it.
CREATE EXTENSION IF NOT EXISTS pg_trgm;

CREATE INDEX audit_log_search_idx ON audit_log USING gin (
    actor_name gin_trgm_ops,
    api_key_name gin_trgm_ops,
    action gin_trgm_ops,
    target_name gin_trgm_ops,
    ip gin_trgm_ops
);
