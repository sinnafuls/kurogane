-- Copying servers from a Pterodactyl panel, and the template catalogue.

ALTER TABLE jobs
    DROP CONSTRAINT jobs_kind_check,
    ADD CONSTRAINT jobs_kind_check
        CHECK (kind IN ('install', 'reinstall', 'delete', 'compress', 'extract', 'backup', 'restore', 'move', 'import'));

DROP INDEX jobs_open_key;
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id)
    WHERE status IN ('pending', 'running')
      AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import');

-- One connection to a source. Its key and password are only ever in memory.
CREATE TABLE migrations (
    id         uuid PRIMARY KEY,
    url        text NOT NULL,
    created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE migration_servers (
    id           uuid PRIMARY KEY,
    migration_id uuid NOT NULL REFERENCES migrations (id) ON DELETE CASCADE,
    source_id    text NOT NULL,
    name         text NOT NULL,
    status       text NOT NULL DEFAULT 'waiting'
                 CHECK (status IN ('waiting', 'copying', 'done', 'failed', 'cancelled')),
    -- Without a reference: a copy that failed is deleted, and the record stays.
    server_id    uuid,
    job_id       uuid REFERENCES jobs (id) ON DELETE SET NULL,
    error        text,
    notes        text[] NOT NULL DEFAULT '{}',
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX migration_servers_migration_id_idx ON migration_servers (migration_id);
CREATE UNIQUE INDEX migration_servers_open_key ON migration_servers (migration_id, source_id)
    WHERE status IN ('waiting', 'copying');

-- Which entry of the catalogue a template was added from.
ALTER TABLE templates ADD COLUMN catalogue_id text;
