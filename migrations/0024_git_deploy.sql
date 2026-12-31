-- Git deploy (docs/api/git.md).

ALTER TABLE server_changes DROP CONSTRAINT server_changes_kind_check;
ALTER TABLE server_changes ADD CONSTRAINT server_changes_kind_check
    CHECK (kind IN ('software', 'update', 'modpack', 'wipe', 'deploy'));

CREATE TABLE git_links (
    id             uuid PRIMARY KEY,
    server_id      uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    url            text NOT NULL,
    branch         text NOT NULL,
    folder         text NOT NULL,
    subfolder      text NOT NULL,
    on_push        text NOT NULL CHECK (on_push IN ('nothing', 'check', 'deploy')),
    after          jsonb,
    public_key     text,
    -- Both sealed with the panel's secret key, bound to the link.
    private_key    bytea,
    hook_secret    bytea,
    host_key       text,
    host_confirmed boolean NOT NULL DEFAULT false,
    commit         text,
    deployed_at    timestamptz,
    waiting        text,
    problem        text,
    -- A push has arrived and has not been looked at.
    pushed         boolean NOT NULL DEFAULT false,
    created_at     timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX git_links_server_id_idx ON git_links (server_id, id);

-- The files that deploys of a link wrote, by their path in its folder. `hash` is the SHA-256 of
-- what a finished deploy wrote; `pending` of what a deploy at work means to write.
CREATE TABLE git_files (
    link_id uuid NOT NULL REFERENCES git_links (id) ON DELETE CASCADE,
    path    text NOT NULL,
    hash    bytea,
    pending bytea,
    PRIMARY KEY (link_id, path)
);

-- What a link's record was before a deploy, for a rollback.
CREATE TABLE git_deploys (
    change_id   uuid PRIMARY KEY REFERENCES server_changes (id) ON DELETE CASCADE,
    link_id     uuid NOT NULL REFERENCES git_links (id) ON DELETE CASCADE,
    before      jsonb NOT NULL,
    commit      text,
    deployed_at timestamptz
);

CREATE INDEX git_deploys_link_id_idx ON git_deploys (link_id);

-- Pushes of the last day, so that one delivery counts once.
CREATE TABLE git_deliveries (
    link_id uuid NOT NULL REFERENCES git_links (id) ON DELETE CASCADE,
    hash    bytea NOT NULL,
    at      timestamptz NOT NULL DEFAULT now(),
    PRIMARY KEY (link_id, hash)
);
