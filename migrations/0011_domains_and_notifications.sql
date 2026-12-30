-- DNS records for servers through Cloudflare, and notifications.

CREATE TABLE dns_credentials (
    id         uuid PRIMARY KEY,
    -- Null for the panel's own.
    owner_id   uuid REFERENCES users (id),
    name       text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- Encrypted with a key that is not in the database. Null once that key was lost.
    token      bytea,
    last_four  text NOT NULL CHECK (length(last_four) = 4),
    tested_at  timestamptz NOT NULL,
    -- Why the last test failed. Null when it worked.
    problem    text,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE UNIQUE INDEX dns_credentials_name_key ON dns_credentials (owner_id, lower(name)) NULLS NOT DISTINCT;

-- Domains that everyone may use, each through one of the panel's own credentials.
CREATE TABLE dns_zones (
    id            uuid PRIMARY KEY,
    credential_id uuid NOT NULL REFERENCES dns_credentials (id),
    -- Cloudflare's ID.
    zone_id       text NOT NULL UNIQUE,
    domain        text NOT NULL UNIQUE,
    enabled       boolean NOT NULL DEFAULT true,
    per_server    smallint NOT NULL DEFAULT 1 CHECK (per_server BETWEEN 0 AND 100),
    -- On top of those that are always reserved.
    reserved      text[] NOT NULL DEFAULT '{}' CHECK (cardinality(reserved) <= 200),
    created_at    timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX dns_zones_credential_id_idx ON dns_zones (credential_id);

CREATE TABLE server_domains (
    id             uuid PRIMARY KEY,
    -- Without a reference: a row outlives its server until its records are gone.
    server_id      uuid NOT NULL,
    credential_id  uuid NOT NULL REFERENCES dns_credentials (id),
    -- Null on a person's own domain.
    shared_zone_id uuid REFERENCES dns_zones (id),
    -- Cloudflare's ID.
    zone_id        text NOT NULL,
    hostname       text NOT NULL,
    kind           text NOT NULL CHECK (kind IN ('minecraft', 'address')),
    -- Null for the server's own node.
    target         text,
    status         text NOT NULL DEFAULT 'updating' CHECK (status IN ('active', 'updating', 'failed', 'deleting')),
    problem        text,
    attempts       integer NOT NULL DEFAULT 0,
    next_try_at    timestamptz NOT NULL DEFAULT now(),
    created_by     uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at     timestamptz NOT NULL DEFAULT now(),
    CONSTRAINT server_domains_shared_to_node CHECK (shared_zone_id IS NULL OR target IS NULL)
);

CREATE UNIQUE INDEX server_domains_hostname_key ON server_domains (lower(hostname));
CREATE INDEX server_domains_server_id_idx ON server_domains (server_id);
CREATE INDEX server_domains_credential_id_idx ON server_domains (credential_id);
CREATE INDEX server_domains_unsettled_idx ON server_domains (next_try_at) WHERE status <> 'active';

CREATE TABLE dns_records (
    -- Also in the record's comment. Stored before Cloudflare is asked to make it.
    id        uuid PRIMARY KEY,
    domain_id uuid NOT NULL REFERENCES server_domains (id) ON DELETE CASCADE,
    -- Cloudflare's ID. Null until its answer came.
    record_id text,
    kind      text NOT NULL CHECK (kind IN ('A', 'AAAA', 'CNAME', 'SRV')),
    name      text NOT NULL,
    -- What it leads to, as last sent: an address or a host name, and the port of an SRV record.
    content   text NOT NULL,
    port      integer CHECK (port BETWEEN 1 AND 65535)
);

CREATE INDEX dns_records_domain_id_idx ON dns_records (domain_id);

CREATE TABLE notification_targets (
    id           uuid PRIMARY KEY,
    -- Null for the panel's own.
    owner_id     uuid REFERENCES users (id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    channel      text NOT NULL CHECK (channel IN ('discord', 'email', 'webhook')),
    -- Encrypted with a key that is not in the database. Null for mail to the owner, or once that key was lost.
    address      bytea,
    address_hint text NOT NULL,
    -- What a webhook's messages are signed with, encrypted in the same way.
    secret       bytea,
    events       text[] NOT NULL CHECK (cardinality(events) >= 1),
    enabled      boolean NOT NULL DEFAULT true,
    last_sent_at timestamptz,
    problem      text,
    created_at   timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX notification_targets_owner_id_idx ON notification_targets (owner_id);

-- What is the case now, so that it is told once. The row goes when it is over.
CREATE TABLE notification_states (
    event      text NOT NULL,
    subject_id uuid NOT NULL,
    since      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (event, subject_id)
);

-- One message to one target, stored together with the state that caused it.
CREATE TABLE notification_deliveries (
    id          uuid PRIMARY KEY,
    target_id   uuid NOT NULL REFERENCES notification_targets (id) ON DELETE CASCADE,
    -- What to send, as the webhook's JSON has it.
    message     jsonb NOT NULL,
    -- The server it is about, so that it goes when the server goes. Null for a node.
    server_id   uuid REFERENCES servers (id) ON DELETE CASCADE,
    status      text NOT NULL DEFAULT 'waiting' CHECK (status IN ('waiting', 'sent', 'failed')),
    attempts    smallint NOT NULL DEFAULT 0,
    next_try_at timestamptz NOT NULL DEFAULT now(),
    created_at  timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX notification_deliveries_waiting_idx ON notification_deliveries (next_try_at) WHERE status = 'waiting';
CREATE INDEX notification_deliveries_target_id_idx ON notification_deliveries (target_id);

ALTER TABLE audit_log
    DROP CONSTRAINT audit_log_target_kind_check,
    ADD CONSTRAINT audit_log_target_kind_check CHECK (target_kind IN
        ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings', 'backup_storage',
         'database_host', 'mount', 'ssh_key', 'dns_credential', 'shared_domain', 'notification_target',
         'integration'));
