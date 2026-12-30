-- Extensions with what they keep, and the panel's own look.

CREATE TABLE extensions (
    id           text PRIMARY KEY CHECK (id ~ '^[a-z0-9-]{3,40}$'),
    version      text NOT NULL,
    manifest     jsonb NOT NULL,
    -- The zip as it was approved, so that a backup of the database holds it too.
    package      bytea NOT NULL,
    -- SHA-256 of the package, in hex.
    hash         text NOT NULL CHECK (hash ~ '^[0-9a-f]{64}$'),
    -- What an admin approved.
    grants       text[] NOT NULL,
    settings     jsonb NOT NULL DEFAULT '{}',
    enabled      boolean NOT NULL DEFAULT true,
    last_error   text,
    failed_at    timestamptz,
    -- The failures of the last 10 minutes, to switch it off at the third.
    failures     timestamptz[] NOT NULL DEFAULT '{}',
    installed_at timestamptz NOT NULL DEFAULT now()
);

CREATE TABLE extension_storage (
    extension_id text NOT NULL REFERENCES extensions (id) ON DELETE CASCADE,
    -- Null for what it keeps for the whole panel.
    server_id    uuid REFERENCES servers (id) ON DELETE CASCADE,
    key          text NOT NULL CHECK (length(key) BETWEEN 1 AND 200),
    value        jsonb NOT NULL,
    UNIQUE NULLS NOT DISTINCT (extension_id, server_id, key)
);

CREATE INDEX extension_storage_server_id_idx ON extension_storage (server_id) WHERE server_id IS NOT NULL;

ALTER TABLE schedule_tasks
    DROP CONSTRAINT schedule_tasks_kind_check,
    ADD CONSTRAINT schedule_tasks_kind_check CHECK (kind IN ('command', 'power', 'backup', 'extension'));

-- What an extension had when a step for it was saved, so that an update that adds a grant stops
-- the step until someone saves the schedule again.
ALTER TABLE schedule_tasks ADD COLUMN grants text[] NOT NULL DEFAULT '{}';

ALTER TABLE audit_log
    DROP CONSTRAINT audit_log_target_kind_check,
    ADD CONSTRAINT audit_log_target_kind_check CHECK (target_kind IN
        ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings', 'backup_storage',
         'database_host', 'mount', 'ssh_key', 'dns_credential', 'shared_domain', 'notification_target',
         'integration', 'extension'));

CREATE TABLE branding (
    only_row      boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    -- Null for "Kurogane".
    name          text CHECK (length(name) BETWEEN 1 AND 40),
    -- Null for copper.
    accent_dark   text CHECK (accent_dark ~ '^#[0-9a-f]{6}$'),
    accent_light  text CHECK (accent_light ~ '^#[0-9a-f]{6}$'),
    default_theme text NOT NULL DEFAULT 'dark' CHECK (default_theme IN ('dark', 'light', 'system')),
    -- PNGs that the panel wrote itself.
    logo          bytea,
    icon          bytea
);

INSERT INTO branding DEFAULT VALUES;
