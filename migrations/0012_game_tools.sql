-- Mod sources, installed mods, changes that can be undone, sleep and clones.

ALTER TABLE servers
    -- Null for never.
    ADD COLUMN sleep_after_minutes smallint CHECK (sleep_after_minutes BETWEEN 5 AND 1440),
    -- As the node reported it. Only ever true while the server is offline.
    ADD COLUMN asleep boolean NOT NULL DEFAULT false;

ALTER TABLE jobs
    DROP CONSTRAINT jobs_kind_check,
    ADD CONSTRAINT jobs_kind_check
        CHECK (kind IN ('install', 'reinstall', 'delete', 'compress', 'extract', 'backup', 'restore', 'move', 'import',
                        'clone'));

DROP INDEX jobs_open_key;
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id)
    WHERE status IN ('pending', 'running')
      AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move', 'import', 'clone');

CREATE TABLE integrations (
    source    text PRIMARY KEY CHECK (source IN ('modrinth', 'curseforge', 'ftb', 'hangar')),
    enabled   boolean NOT NULL,
    -- What the key is encrypted for.
    id        uuid NOT NULL,
    -- Encrypted with a key that is not in the database. Null without one, or once that key was lost.
    key       bytea,
    last_four text CHECK (length(last_four) = 4),
    tested_at timestamptz,
    problem   text
);

INSERT INTO integrations (source, enabled, id) VALUES
    ('modrinth', true, gen_random_uuid()),
    ('curseforge', false, gen_random_uuid()),
    ('ftb', true, gen_random_uuid()),
    ('hangar', true, gen_random_uuid());

CREATE TABLE integration_settings (
    only_row            boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    -- Which templates, by the slug that all versions of one share. Null for every Minecraft template.
    template_slugs      text[],
    members_may_install boolean NOT NULL DEFAULT true,
    backup_first        boolean NOT NULL DEFAULT true
);

INSERT INTO integration_settings DEFAULT VALUES;

CREATE TABLE server_changes (
    id             uuid PRIMARY KEY,
    server_id      uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    kind           text NOT NULL CHECK (kind IN ('software', 'update', 'modpack')),
    title          text NOT NULL,
    status         text NOT NULL CHECK (status IN
                       ('preparing', 'waiting_for_files', 'stopping', 'backing_up', 'installing', 'starting',
                        'succeeded', 'failed', 'rolling_back', 'rolled_back')),
    error          text,
    notes          text[] NOT NULL DEFAULT '{}',
    -- What was asked for, to go on after waiting for files.
    request        jsonb NOT NULL,
    -- Files that people have to bring: name, page, hashes and whether each has come.
    blocked        jsonb,
    -- Template, image, command and variables from before, to go back to.
    before         jsonb NOT NULL,
    was_on         boolean NOT NULL,
    created_by     uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    finished_at    timestamptz,
    CONSTRAINT server_changes_finished
        CHECK ((status IN ('succeeded', 'failed', 'rolled_back')) = (finished_at IS NOT NULL))
);

CREATE INDEX server_changes_server_id_idx ON server_changes (server_id, id DESC);
CREATE UNIQUE INDEX server_changes_open_key ON server_changes (server_id) WHERE finished_at IS NULL;

-- Made before a change. It does not count towards the limit. Without a reference: a backup may outlive the change.
ALTER TABLE backups ADD COLUMN change_id uuid;

CREATE TABLE installed_content (
    id           uuid PRIMARY KEY,
    server_id    uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    -- Without the ".disabled" of one that is turned off. Of a mod with several files, its first.
    path         text NOT NULL,
    -- All its files when there is more than one.
    files        text[] NOT NULL DEFAULT '{}',
    size_bytes   bigint NOT NULL CHECK (size_bytes >= 0),
    modified_at  timestamptz NOT NULL,
    sha512       bytea NOT NULL CHECK (octet_length(sha512) = 64),
    enabled      boolean NOT NULL,
    pinned       boolean NOT NULL DEFAULT false,
    from_pack    boolean NOT NULL DEFAULT false,
    -- Null when no source knows the file.
    source       text,
    project_id   text,
    version_id   text,
    installed_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (server_id, path),
    CONSTRAINT installed_content_source CHECK ((source IS NULL) = (project_id IS NULL))
);

CREATE TABLE server_packs (
    server_id    uuid PRIMARY KEY REFERENCES servers (id) ON DELETE CASCADE,
    -- Null for an uploaded one that names no project.
    source       text,
    project_id   text,
    version_id   text,
    name         text NOT NULL,
    version_name text NOT NULL,
    -- Each file it put in place with its SHA-1, to tell which were changed since.
    files        jsonb NOT NULL,
    installed_at timestamptz NOT NULL DEFAULT now()
);
