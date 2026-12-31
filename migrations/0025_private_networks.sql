-- Private networks: Docker networks of their own that connect servers of one owner on one node.

CREATE TABLE private_networks (
    id         uuid PRIMARY KEY,
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    owner_id   uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    node_id    uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    created_at timestamptz NOT NULL DEFAULT now()
);
CREATE UNIQUE INDEX private_networks_name ON private_networks (owner_id, lower(name));

CREATE TABLE private_network_members (
    -- A server is in one network at most.
    server_id  uuid PRIMARY KEY REFERENCES servers (id) ON DELETE CASCADE,
    network_id uuid NOT NULL REFERENCES private_networks (id) ON DELETE CASCADE,
    alias      text NOT NULL CHECK (length(alias) BETWEEN 1 AND 32),
    -- What the node last said of this network and alias. Null while it has not.
    applied    boolean,
    UNIQUE (network_id, alias)
);

-- Whether the node's daemon, as last connected, knows private networks.
ALTER TABLE nodes ADD COLUMN private_networks boolean NOT NULL DEFAULT false;

ALTER TABLE audit_log
    DROP CONSTRAINT audit_log_target_kind_check,
    ADD CONSTRAINT audit_log_target_kind_check CHECK (target_kind IN
        ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings', 'backup_storage',
         'database_host', 'mount', 'ssh_key', 'dns_credential', 'shared_domain', 'notification_target',
         'integration', 'extension', 'private_network'));
