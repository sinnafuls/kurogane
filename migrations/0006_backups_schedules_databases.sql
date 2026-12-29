-- Backups and where they are stored, schedules, and databases for servers.

-- S3-compatible storage. Backups on a node's own disk have no row here.
CREATE TABLE backup_storages (
    id            uuid PRIMARY KEY,
    -- Null for the panel's own, which every server may use. Otherwise only servers of this person.
    owner_id      uuid REFERENCES users (id),
    name          text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    endpoint      text NOT NULL,
    region        text NOT NULL,
    bucket        text NOT NULL,
    -- Put before every object's name. Empty, or ends in a slash.
    prefix        text NOT NULL DEFAULT '',
    path_style    boolean NOT NULL,
    access_key_id text NOT NULL,
    -- Encrypted with a key that is not in the database. Null once that key was lost.
    secret_key    bytea,
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX backup_storages_name_key
    ON backup_storages (owner_id, lower(name)) NULLS NOT DISTINCT;

ALTER TABLE servers
    -- Null for the node's own disk.
    ADD COLUMN backup_storage_id uuid REFERENCES backup_storages (id),
    ADD COLUMN backup_limit smallint NOT NULL DEFAULT 10 CHECK (backup_limit BETWEEN 0 AND 100),
    ADD COLUMN database_limit smallint NOT NULL DEFAULT 5 CHECK (database_limit BETWEEN 0 AND 100);

ALTER TABLE jobs
    DROP CONSTRAINT jobs_kind_check,
    ADD CONSTRAINT jobs_kind_check
        CHECK (kind IN ('install', 'reinstall', 'delete', 'compress', 'extract', 'backup', 'restore')),
    -- What a restore restores. Kept without a reference: the record outlives the backup.
    ADD COLUMN backup_id uuid,
    ADD CONSTRAINT jobs_backup CHECK ((kind = 'restore') = (backup_id IS NOT NULL));

-- A restore replaces the server's files, so nothing else may work on the server meanwhile.
DROP INDEX jobs_open_key;
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id)
    WHERE status IN ('pending', 'running') AND kind IN ('install', 'reinstall', 'delete', 'restore');
-- A backup reads all files, so it takes turns with archives.
DROP INDEX jobs_open_archive_key;
CREATE UNIQUE INDEX jobs_open_archive_key ON jobs (server_id)
    WHERE status IN ('pending', 'running') AND kind IN ('compress', 'extract', 'backup');

CREATE TABLE schedules (
    id         uuid PRIMARY KEY,
    server_id  uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    cron       text NOT NULL,
    -- An IANA name, such as Europe/London.
    time_zone  text NOT NULL,
    enabled    boolean NOT NULL,
    -- Null while paused, or when no such time comes.
    next_at    timestamptz,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX schedules_server_id_idx ON schedules (server_id);
CREATE INDEX schedules_next_at_idx ON schedules (next_at) WHERE next_at IS NOT NULL;

CREATE TABLE schedule_tasks (
    schedule_id   uuid NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    position      smallint NOT NULL CHECK (position BETWEEN 1 AND 20),
    kind          text NOT NULL CHECK (kind IN ('command', 'power', 'backup')),
    -- The command, the power action, or the backup's name.
    value         text NOT NULL,
    -- After the task before it was begun.
    delay_seconds integer NOT NULL CHECK (delay_seconds BETWEEN 0 AND 3600),
    PRIMARY KEY (schedule_id, position)
);

-- One row per time a schedule fired. The latest 20 of each are kept.
CREATE TABLE schedule_runs (
    id            uuid PRIMARY KEY,
    schedule_id   uuid NOT NULL REFERENCES schedules (id) ON DELETE CASCADE,
    -- Null when someone ran it by hand.
    scheduled_for timestamptz,
    -- As they were when it fired, so that an edit does not change a run under way.
    tasks         jsonb NOT NULL,
    -- How many were begun. Counted before each is sent, so that none is sent twice.
    tasks_begun   smallint NOT NULL DEFAULT 0,
    next_task_at  timestamptz,
    status        text NOT NULL CHECK (status IN ('running', 'succeeded', 'failed', 'missed')),
    error         text,
    created_at    timestamptz NOT NULL DEFAULT now(),
    finished_at   timestamptz,
    CONSTRAINT schedule_runs_finished CHECK ((status = 'running') = (finished_at IS NULL)),
    -- What makes a schedule fire once for each of its times.
    CONSTRAINT schedule_runs_once UNIQUE (schedule_id, scheduled_for)
);

CREATE INDEX schedule_runs_next_task_idx ON schedule_runs (next_task_at) WHERE status = 'running';
-- A schedule never overlaps itself.
CREATE UNIQUE INDEX schedule_runs_open_key ON schedule_runs (schedule_id) WHERE status = 'running';

CREATE TABLE backups (
    -- Also the ID of the job that makes it.
    id          uuid PRIMARY KEY,
    -- Kept without a reference: a row outlives its server until what is stored has been removed.
    server_id   uuid NOT NULL,
    node_id     uuid NOT NULL REFERENCES nodes (id),
    name        text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- Null for the node's own disk.
    storage_id  uuid REFERENCES backup_storages (id),
    object_key  text,
    -- Of the upload while it is under way, to end or discard it by.
    upload_id   text,
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    schedule_id uuid REFERENCES schedules (id) ON DELETE SET NULL,
    scheduled   boolean NOT NULL,
    status      text NOT NULL DEFAULT 'running'
                CHECK (status IN ('running', 'complete', 'failed', 'deleting')),
    locked      boolean NOT NULL DEFAULT false,
    -- Whether something of it may still be stored. False only for a failed one that was cleaned up.
    stored      boolean NOT NULL DEFAULT true,
    size_bytes  bigint CHECK (size_bytes >= 0),
    sha256      bytea CHECK (octet_length(sha256) = 32),
    -- Why it failed, or what was left out.
    log         text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    CONSTRAINT backups_object CHECK ((storage_id IS NULL) = (object_key IS NULL)),
    CONSTRAINT backups_complete
        CHECK (status <> 'complete' OR (size_bytes IS NOT NULL AND sha256 IS NOT NULL))
);

CREATE INDEX backups_server_id_idx ON backups (server_id, id DESC);
CREATE INDEX backups_storage_id_idx ON backups (storage_id);
CREATE INDEX backups_unsettled_idx ON backups (id)
    WHERE status = 'deleting' OR (status = 'failed' AND stored);

-- MySQL or MariaDB servers that an admin registered.
CREATE TABLE database_hosts (
    id             uuid PRIMARY KEY,
    name           text NOT NULL,
    -- Where the panel connects.
    address        text NOT NULL,
    port           integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    -- Where game servers connect, when that is another address.
    public_address text,
    public_port    integer CHECK (public_port BETWEEN 1 AND 65535),
    tls            text NOT NULL CHECK (tls IN ('off', 'required', 'verified')),
    username       text NOT NULL,
    -- Encrypted with a key that is not in the database. Null once that key was lost.
    password       bytea,
    -- Only for servers on this node. Null for every node.
    node_id        uuid REFERENCES nodes (id),
    created_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT database_hosts_name_format CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$')
);

CREATE UNIQUE INDEX database_hosts_name_key ON database_hosts (lower(name));

CREATE TABLE databases (
    id           uuid PRIMARY KEY,
    -- Kept without a reference: a row outlives its server until its host has removed the user.
    server_id    uuid NOT NULL,
    host_id      uuid NOT NULL REFERENCES database_hosts (id),
    name         text NOT NULL,
    note         text NOT NULL DEFAULT '' CHECK (length(note) <= 100),
    username     text NOT NULL,
    -- Encrypted with a key that is not in the database. Null once that key was lost.
    password     bytea,
    -- The host part of the user: an address, or a pattern with %.
    connect_from text NOT NULL,
    -- Stored before the host is asked for anything, so that nothing on it is ever unknown here.
    status       text NOT NULL DEFAULT 'creating' CHECK (status IN ('creating', 'ready', 'deleting')),
    created_at   timestamptz NOT NULL DEFAULT now(),
    UNIQUE (host_id, name),
    UNIQUE (host_id, username)
);

CREATE INDEX databases_server_id_idx ON databases (server_id);
CREATE INDEX databases_unsettled_idx ON databases (id) WHERE status <> 'ready';

-- A repeated create of a backup is answered with the first one.
CREATE TABLE backup_idempotency_keys (
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key          text NOT NULL CHECK (length(key) BETWEEN 1 AND 255),
    request_hash bytea NOT NULL CHECK (octet_length(request_hash) = 32),
    backup_id    uuid NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, key)
);

ALTER TABLE audit_log
    DROP CONSTRAINT audit_log_target_kind_check,
    ADD CONSTRAINT audit_log_target_kind_check CHECK (target_kind IN
        ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings',
         'backup_storage', 'database_host')),
    DROP CONSTRAINT audit_log_area_check,
    ADD CONSTRAINT audit_log_area_check
        CHECK (area IN ('power', 'files', 'console', 'settings', 'data'));
