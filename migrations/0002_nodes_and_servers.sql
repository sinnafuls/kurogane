-- Nodes, their ports, templates, servers and long-running work.

CREATE TABLE nodes (
    id                      uuid PRIMARY KEY,
    name                    text NOT NULL,
    -- Host name or IP address players connect to.
    public_address          text NOT NULL,
    -- SHA-256 of the client certificate. Null until the node enrols and after it is revoked.
    certificate_fingerprint bytea,
    version                 text,
    os                      text,
    arch                    text,
    cpu_cores               integer,
    memory_bytes            bigint,
    disk_bytes              bigint,
    last_seen_at            timestamptz,
    created_at              timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT nodes_name_format CHECK (name ~ '^[A-Za-z0-9][A-Za-z0-9_.-]{0,63}$'),
    CONSTRAINT nodes_public_address_length CHECK (length(public_address) BETWEEN 1 AND 253),
    CONSTRAINT nodes_fingerprint_length CHECK (octet_length(certificate_fingerprint) = 32)
);

CREATE UNIQUE INDEX nodes_name_key ON nodes (lower(name));
CREATE UNIQUE INDEX nodes_certificate_fingerprint_key ON nodes (certificate_fingerprint);

-- At most one open token per node. Using a token deletes its row, so it works once.
CREATE TABLE node_enrollments (
    node_id    uuid PRIMARY KEY REFERENCES nodes (id) ON DELETE CASCADE,
    -- SHA-256 of the token's secret part. The secret itself is never stored.
    token_hash bytea NOT NULL UNIQUE,
    expires_at timestamptz NOT NULL,
    CONSTRAINT node_enrollments_token_hash_length CHECK (octet_length(token_hash) = 32)
);

-- One row per published version. A row never changes, so a server keeps what it was made with.
CREATE TABLE templates (
    id         uuid PRIMARY KEY,
    slug       text NOT NULL,
    version    integer NOT NULL CHECK (version > 0),
    source     text NOT NULL CHECK (source IN ('native', 'egg')),
    definition jsonb NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    UNIQUE (slug, version)
);

CREATE TABLE servers (
    id               uuid PRIMARY KEY,
    name             text NOT NULL,
    owner_id         uuid NOT NULL REFERENCES users (id),
    node_id          uuid NOT NULL REFERENCES nodes (id),
    template_id      uuid NOT NULL REFERENCES templates (id),
    image            text NOT NULL,
    memory_bytes     bigint NOT NULL CHECK (memory_bytes > 0),
    -- Percent of one core.
    cpu_percent      integer NOT NULL CHECK (cpu_percent > 0),
    disk_bytes       bigint NOT NULL CHECK (disk_bytes > 0),
    process_limit    integer NOT NULL CHECK (process_limit > 0),
    -- What the user wants; the daemon reports what is true.
    desired_state    text NOT NULL DEFAULT 'offline'
                     CHECK (desired_state IN ('offline', 'running', 'deleted')),
    observed_state   text NOT NULL DEFAULT 'created'
                     CHECK (observed_state IN ('created', 'installing', 'install_failed', 'offline',
                                               'starting', 'running', 'stopping', 'crashed')),
    state_changed_at timestamptz NOT NULL DEFAULT now(),
    started_at       timestamptz,
    exit_code        bigint,
    out_of_memory    boolean NOT NULL DEFAULT false,
    problem          text,
    suspended        boolean NOT NULL DEFAULT false,
    created_at       timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT servers_name_length CHECK (length(name) BETWEEN 1 AND 64),
    -- Lets allocations prove that a port and its server are on the same node.
    UNIQUE (id, node_id)
);

CREATE INDEX servers_owner_id_idx ON servers (owner_id);
CREATE INDEX servers_node_id_idx ON servers (node_id);

CREATE TABLE allocations (
    id         uuid PRIMARY KEY,
    node_id    uuid NOT NULL REFERENCES nodes (id) ON DELETE CASCADE,
    ip         inet NOT NULL,
    port       integer NOT NULL CHECK (port BETWEEN 1024 AND 65535),
    protocol   text NOT NULL CHECK (protocol IN ('tcp', 'udp')),
    server_id  uuid,
    -- Means nothing while server_id is null. Set it whenever a port is assigned.
    is_primary boolean NOT NULL DEFAULT false,
    UNIQUE (node_id, ip, port, protocol),
    FOREIGN KEY (server_id, node_id) REFERENCES servers (id, node_id)
        ON DELETE SET NULL (server_id),
    CONSTRAINT allocations_ip_is_one_address CHECK (masklen(ip) = CASE family(ip) WHEN 4 THEN 32 ELSE 128 END)
);

CREATE INDEX allocations_server_id_idx ON allocations (server_id);
CREATE UNIQUE INDEX allocations_primary_key ON allocations (server_id, protocol)
    WHERE is_primary AND server_id IS NOT NULL;

CREATE TABLE server_variables (
    server_id uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    key       text NOT NULL,
    value     text NOT NULL,
    PRIMARY KEY (server_id, key)
);

CREATE TABLE jobs (
    id          uuid PRIMARY KEY,
    kind        text NOT NULL CHECK (kind IN ('install', 'reinstall', 'delete')),
    -- Kept without a reference, so that the record of a deletion outlives the server.
    server_id   uuid NOT NULL,
    created_by  uuid REFERENCES users (id) ON DELETE SET NULL,
    status      text NOT NULL DEFAULT 'pending'
                CHECK (status IN ('pending', 'running', 'succeeded', 'failed')),
    error       text,
    created_at  timestamptz NOT NULL DEFAULT now(),
    finished_at timestamptz,
    CONSTRAINT jobs_finished CHECK ((status IN ('succeeded', 'failed')) = (finished_at IS NOT NULL))
);

-- One piece of work per server at a time.
CREATE UNIQUE INDEX jobs_open_key ON jobs (server_id) WHERE status IN ('pending', 'running');

-- Answers a repeated create with the first result. Rows are deleted after a day.
CREATE TABLE idempotency_keys (
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    key          text NOT NULL CHECK (length(key) BETWEEN 1 AND 255),
    -- SHA-256 of the request body, so that a key cannot be reused for another request.
    request_hash bytea NOT NULL,
    server_id    uuid NOT NULL,
    job_id       uuid NOT NULL,
    created_at   timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (user_id, key)
);
