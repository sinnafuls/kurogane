-- Two-factor sign-in, API keys, one-time links and the audit log.

ALTER TABLE users
    ADD COLUMN password_changed_at timestamptz NOT NULL DEFAULT now(),
    -- Encrypted with a key that is not in the database. Null while two-factor is off.
    ADD COLUMN totp_secret bytea,
    -- The last step a code was accepted for. It and older ones are never accepted again.
    ADD COLUMN totp_last_step bigint NOT NULL DEFAULT 0,
    -- A setup that has not been confirmed with a code yet, encrypted too.
    ADD COLUMN totp_pending_secret bytea,
    ADD COLUMN totp_pending_at timestamptz,
    ADD CONSTRAINT users_totp_pending
        CHECK ((totp_pending_secret IS NULL) = (totp_pending_at IS NULL));

UPDATE users SET password_changed_at = created_at;

-- Deleted when used.
CREATE TABLE recovery_codes (
    user_id   uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    code_hash bytea NOT NULL CHECK (octet_length(code_hash) = 32),
    PRIMARY KEY (user_id, code_hash)
);

-- Set at sign-in. Such a session can do nothing but set two-factor up.
ALTER TABLE sessions ADD COLUMN two_factor_setup_required boolean NOT NULL DEFAULT false;

CREATE TABLE api_keys (
    id           uuid PRIMARY KEY,
    user_id      uuid NOT NULL REFERENCES users (id) ON DELETE CASCADE,
    name         text NOT NULL CHECK (length(name) BETWEEN 1 AND 64),
    -- The first characters, to tell keys apart by.
    prefix       text NOT NULL,
    key_hash     bytea NOT NULL CHECK (octet_length(key_hash) = 32),
    -- Names from kurogane-core. One it does not know grants nothing.
    permissions  text[] NOT NULL,
    -- Null for every server its owner may use. IDs of deleted servers may stay.
    server_ids   uuid[],
    admin        boolean NOT NULL,
    -- Addresses or CIDR ranges. Empty for anywhere.
    allowed_ips  text[] NOT NULL DEFAULT '{}',
    created_at   timestamptz NOT NULL DEFAULT now(),
    expires_at   timestamptz,
    last_used_at timestamptz,
    last_ip      text
);

CREATE UNIQUE INDEX api_keys_key_hash_key ON api_keys (key_hash);
CREATE INDEX api_keys_user_id_idx ON api_keys (user_id);

-- Both hold links that still work or have expired; a used one is deleted.
CREATE TABLE invites (
    id         uuid PRIMARY KEY,
    email      text NOT NULL,
    is_admin   boolean NOT NULL,
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    created_by uuid REFERENCES users (id) ON DELETE SET NULL,
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL,
    CONSTRAINT invites_email_format CHECK (length(email) <= 254 AND position('@' IN email) > 1)
);

CREATE UNIQUE INDEX invites_email_key ON invites (lower(email));
CREATE UNIQUE INDEX invites_token_hash_key ON invites (token_hash);

CREATE TABLE password_resets (
    user_id    uuid PRIMARY KEY REFERENCES users (id) ON DELETE CASCADE,
    token_hash bytea NOT NULL CHECK (octet_length(token_hash) = 32),
    created_at timestamptz NOT NULL DEFAULT now(),
    expires_at timestamptz NOT NULL
);

CREATE UNIQUE INDEX password_resets_token_hash_key ON password_resets (token_hash);

CREATE TABLE sign_in_rules (
    only_row           boolean PRIMARY KEY DEFAULT true CHECK (only_row),
    require_two_factor text NOT NULL DEFAULT 'admins'
                       CHECK (require_two_factor IN ('nobody', 'admins', 'everyone')),
    invite_days        smallint NOT NULL DEFAULT 3 CHECK (invite_days IN (1, 3, 7))
);

INSERT INTO sign_in_rules DEFAULT VALUES;

-- No references, so that an entry outlives what it is about and is never changed by a deletion.
CREATE TABLE audit_log (
    id            uuid PRIMARY KEY,
    created_at    timestamptz NOT NULL DEFAULT now(),
    category      text NOT NULL CHECK (category IN ('sign_in', 'admin', 'key', 'server')),
    -- Where it is listed in the activity of a server.
    area          text CHECK (area IN ('power', 'files', 'console', 'settings')),
    action        text NOT NULL,
    actor_kind    text NOT NULL
                  CHECK (actor_kind IN ('user', 'api_key', 'system', 'node', 'unknown')),
    actor_id      uuid,
    actor_name    text,
    api_key_id    uuid,
    api_key_name  text,
    target_kind   text CHECK (target_kind IN
                      ('user', 'invite', 'api_key', 'server', 'node', 'template', 'settings')),
    target_id     uuid,
    target_name   text,
    server_id     uuid,
    ip            text,
    details       jsonb NOT NULL DEFAULT '{}' CHECK (jsonb_typeof(details) = 'object'),
    CONSTRAINT audit_log_area CHECK (area IS NULL OR (category = 'server' AND server_id IS NOT NULL))
);

CREATE INDEX audit_log_category_idx ON audit_log (category, id DESC);
CREATE INDEX audit_log_server_id_idx ON audit_log (server_id, id DESC) WHERE server_id IS NOT NULL;
-- For the networks someone has signed in from.
CREATE INDEX audit_log_sign_ins_idx ON audit_log (actor_id, id DESC) WHERE action = 'auth.login';

CREATE FUNCTION audit_log_is_append_only() RETURNS trigger LANGUAGE plpgsql AS $$
BEGIN
    RAISE EXCEPTION 'the audit log cannot be changed';
END
$$;

CREATE TRIGGER audit_log_append_only BEFORE UPDATE OR DELETE OR TRUNCATE ON audit_log
    FOR EACH STATEMENT EXECUTE FUNCTION audit_log_is_append_only();
