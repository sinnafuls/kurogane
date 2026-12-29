-- Ports people add, server settings, mounts, moves between nodes, SSH keys and email.

ALTER TABLE servers
    -- Extra ports that people may add by themselves.
    ADD COLUMN port_limit smallint NOT NULL DEFAULT 0 CHECK (port_limit BETWEEN 0 AND 100),
    ADD COLUMN tags text[] NOT NULL DEFAULT '{}' CHECK (cardinality(tags) <= 10);

ALTER TABLE jobs
    DROP CONSTRAINT jobs_kind_check,
    ADD CONSTRAINT jobs_kind_check
        CHECK (kind IN ('install', 'reinstall', 'delete', 'compress', 'extract', 'backup', 'restore', 'move'));

DROP INDEX jobs_open_key;
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id)
    WHERE status IN ('pending', 'running') AND kind IN ('install', 'reinstall', 'delete', 'restore', 'move');

ALTER TABLE allocations
    ADD COLUMN note text NOT NULL DEFAULT '' CHECK (length(note) <= 64),
    -- Held for a server that is being moved here. A port is free only without this and server_id.
    ADD COLUMN move_id uuid REFERENCES jobs (id) ON DELETE SET NULL,
    ADD CONSTRAINT allocations_held_or_used CHECK (move_id IS NULL OR server_id IS NULL);

-- What a node still has to delete: a server's files, or one backup of it. Stored before the node is
-- asked to make it, and removed once the node says that it is gone.
CREATE TABLE node_leftovers (
    id         uuid PRIMARY KEY,
    node_id    uuid NOT NULL REFERENCES nodes (id),
    -- Without a reference: it may be deleted before this is.
    server_id  uuid NOT NULL,
    -- Null for the server itself.
    backup_id  uuid,
    -- While this move goes on, nothing is deleted.
    move_id    uuid REFERENCES jobs (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE NULLS NOT DISTINCT (node_id, server_id, backup_id)
);

CREATE TABLE server_moves (
    job_id       uuid PRIMARY KEY REFERENCES jobs (id) ON DELETE CASCADE,
    from_node_id uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    to_node_id   uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    CHECK (from_node_id <> to_node_id)
);

-- Directories the node allows to be mounted, as it last reported them.
ALTER TABLE nodes ADD COLUMN mounts text[] NOT NULL DEFAULT '{}';

CREATE TABLE mounts (
    id         uuid PRIMARY KEY,
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    source     text NOT NULL CHECK (source LIKE '/%'),
    target     text NOT NULL CHECK (target LIKE '/%'),
    read_only  boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX mounts_name_key ON mounts (lower(name));

CREATE TABLE mount_nodes (
    mount_id uuid NOT NULL REFERENCES mounts (id) ON DELETE CASCADE,
    node_id  uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    PRIMARY KEY (mount_id, node_id)
);

CREATE TABLE server_mounts (
    server_id uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    mount_id  uuid NOT NULL REFERENCES mounts (id),
    PRIMARY KEY (server_id, mount_id)
);

CREATE INDEX server_mounts_mount_id_idx ON server_mounts (mount_id);

CREATE TABLE ssh_keys (
    id           uuid PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- As in the SSH protocol, without the comment.
    public_key   bytea NOT NULL,
    fingerprint  text NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    last_used_at timestamptz
);

-- Not across accounts: anyone can add a public key that is not theirs, and must not keep its owner from adding it.
CREATE UNIQUE INDEX ssh_keys_user_id_public_key_key ON ssh_keys (user_id, public_key);

-- One link of an admin and one that was asked for on the sign-in page, so that a stranger who asks for one does not
-- void the admin's.
ALTER TABLE password_resets
    ADD COLUMN by_admin boolean NOT NULL DEFAULT true,
    DROP CONSTRAINT password_resets_pkey,
    ADD PRIMARY KEY (user_id, by_admin);
ALTER TABLE password_resets ALTER COLUMN by_admin DROP DEFAULT;

CREATE TABLE email_settings (
    only_row     boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    -- What the password is encrypted for.
    id           uuid NOT NULL,
    host         text NOT NULL,
    port         integer NOT NULL CHECK (port BETWEEN 1 AND 65535),
    security     text NOT NULL CHECK (security IN ('tls', 'starttls', 'off')),
    username     text,
    -- Encrypted with a key that is not in the database. Null without a username, or once that key was lost.
    password     bytea,
    from_address text NOT NULL,
    from_name    text NOT NULL
);

-- Invites to one server. Accepting one makes the account, if need be, and the membership.
CREATE TABLE member_invites (
    id          uuid PRIMARY KEY,
    server_id   uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    email       text NOT NULL CHECK (length(email) <= 254 AND position('@' IN email) > 1),
    permissions text[] NOT NULL,
    token_hash  bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    -- One whose inviter is gone gives nothing.
    created_by  uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    created_at  timestamptz NOT NULL DEFAULT now(),
    expires_at  timestamptz NOT NULL
);

CREATE UNIQUE INDEX member_invites_email_key ON member_invites (server_id, lower(email));
CREATE UNIQUE INDEX member_invites_token_hash_key ON member_invites (token_hash);

ALTER TABLE audit_log
    DROP CONSTRAINT audit_log_target_kind_check,
    ADD CONSTRAINT audit_log_target_kind_check CHECK (target_kind IN
        ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings', 'backup_storage',
         'database_host', 'mount', 'ssh_key'));

-- For the activity of an account.
CREATE INDEX audit_log_actor_id_idx ON audit_log (actor_id, id DESC) WHERE actor_id IS NOT NULL;
