-- The public status page (docs/api/status-page.md).

-- At most one row, of the extension `status-page`. Removing the extension removes all of it.
CREATE TABLE status_page (
    extension_id     text PRIMARY KEY REFERENCES extensions (id) ON DELETE CASCADE
                     CHECK (extension_id = 'status-page'),
    is_on            boolean NOT NULL DEFAULT false,
    title            text NOT NULL DEFAULT '' CHECK (length(title) <= 100),
    body             text NOT NULL DEFAULT '' CHECK (length(body) <= 1000),
    show_maintenance boolean NOT NULL DEFAULT false,
    indexed          boolean NOT NULL DEFAULT false,
    -- The last minute that was counted, so that none is counted twice.
    counted_to       timestamptz
);

CREATE TABLE status_servers (
    server_id    uuid PRIMARY KEY REFERENCES servers (id) ON DELETE CASCADE,
    extension_id text NOT NULL REFERENCES status_page (extension_id) ON DELETE CASCADE,
    position     smallint NOT NULL,
    label        text NOT NULL CHECK (length(label) BETWEEN 1 AND 64),
    -- Whether it was up at its last count, which a start after that still counts as.
    was_up       boolean NOT NULL DEFAULT false
);

CREATE TABLE status_days (
    server_id    uuid NOT NULL REFERENCES status_servers (server_id) ON DELETE CASCADE,
    day          date NOT NULL,
    up_minutes   integer NOT NULL,
    down_minutes integer NOT NULL,
    PRIMARY KEY (server_id, day)
);

CREATE TABLE status_incidents (
    id           uuid PRIMARY KEY,
    extension_id text NOT NULL REFERENCES status_page (extension_id) ON DELETE CASCADE,
    title        text NOT NULL CHECK (length(title) BETWEEN 1 AND 100),
    state        text NOT NULL
                 CHECK (state IN ('investigating', 'identified', 'watching', 'resolved')),
    began_at     timestamptz NOT NULL DEFAULT now(),
    ended_at     timestamptz CHECK ((ended_at IS NOT NULL) = (state = 'resolved'))
);

CREATE TABLE status_updates (
    -- Version 7, so that they sort by when they were written.
    id          uuid PRIMARY KEY,
    incident_id uuid NOT NULL REFERENCES status_incidents (id) ON DELETE CASCADE,
    state       text NOT NULL
                CHECK (state IN ('investigating', 'identified', 'watching', 'resolved')),
    body        text NOT NULL CHECK (length(body) BETWEEN 1 AND 2000),
    at          timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX status_updates_incident_id_idx ON status_updates (incident_id, id);
