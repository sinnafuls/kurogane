-- Who else may use a server, SFTP passwords, and archive jobs.

CREATE TABLE server_members (
    server_id   uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    user_id     uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    -- Names from kurogane-core. One it does not know grants nothing.
    permissions text[] NOT NULL,
    created_at  timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (server_id, user_id)
);

CREATE INDEX server_members_user_id_idx ON server_members (user_id);

-- One password per person and server. The node sees the password, so it must open nothing on
-- another node.
CREATE TABLE sftp_credentials (
    -- New with every password, so that sessions opened with an older one end.
    id            uuid PRIMARY KEY,
    user_id       uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    server_id     uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    password_hash text NOT NULL,
    created_at    timestamptz NOT NULL DEFAULT now(),
    last_used_at  timestamptz,
    UNIQUE (server_id, user_id)
);

CREATE INDEX sftp_credentials_user_id_idx ON sftp_credentials (user_id);

-- As the node last reported them. Null while it offers no SFTP.
ALTER TABLE nodes
    ADD COLUMN sftp_port integer CHECK (sftp_port BETWEEN 1 AND 65535),
    ADD COLUMN sftp_host_key text;

ALTER TABLE jobs
    ADD COLUMN progress smallint CHECK (progress BETWEEN 0 AND 100),
    DROP CONSTRAINT jobs_kind_check,
    ADD CONSTRAINT jobs_kind_check
        CHECK (kind IN ('install', 'reinstall', 'delete', 'compress', 'extract'));

-- Archive work leaves the server's state alone, so it is counted apart.
DROP INDEX jobs_open_key;
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id)
    WHERE status IN ('pending', 'running') AND kind IN ('install', 'reinstall', 'delete');
CREATE UNIQUE INDEX jobs_open_archive_key ON jobs (server_id)
    WHERE status IN ('pending', 'running') AND kind IN ('compress', 'extract');
