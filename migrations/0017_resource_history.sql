-- What servers used over days, and the alerts on it.

-- One row for each server and step that had readings. The panel thins and deletes them.
CREATE TABLE resource_samples (
    server_id  uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    -- The seconds that the row covers, from `at` on.
    step       smallint NOT NULL CHECK (step IN (60, 300, 3600)),
    at         timestamptz NOT NULL,
    -- How many readings the averages are of, so that longer steps weigh them right.
    readings   smallint NOT NULL,
    -- Percent of one core.
    cpu        real NOT NULL,
    cpu_max    real NOT NULL,
    memory     bigint NOT NULL,
    memory_max bigint NOT NULL,
    -- Bytes a second.
    network    real NOT NULL,
    disk       bigint NOT NULL,
    PRIMARY KEY (server_id, step, at)
);

-- Up to when each longer step has been made from the shorter one.
CREATE TABLE resource_thinning (
    step       smallint PRIMARY KEY,
    made_until timestamptz NOT NULL
);

INSERT INTO resource_thinning (step, made_until) VALUES (300, '-infinity'), (3600, '-infinity');

-- When a server started, stopped or crashed.
CREATE TABLE resource_marks (
    id            bigint PRIMARY KEY GENERATED ALWAYS AS IDENTITY,
    server_id     uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    at            timestamptz NOT NULL,
    kind          text NOT NULL CHECK (kind IN ('started', 'stopped', 'crashed')),
    exit_code     bigint,
    out_of_memory boolean NOT NULL DEFAULT false
);

CREATE INDEX resource_marks_server_id_idx ON resource_marks (server_id, at);

-- Whether one is active is a row of `notification_states` with its ID.
CREATE TABLE resource_alerts (
    id         uuid PRIMARY KEY,
    server_id  uuid NOT NULL REFERENCES servers (id) ON DELETE CASCADE,
    metric     text NOT NULL CHECK (metric IN ('cpu', 'memory', 'disk')),
    percent    smallint NOT NULL CHECK (percent BETWEEN 1 AND 100),
    minutes    smallint NOT NULL CHECK (minutes BETWEEN 1 AND 60),
    enabled    boolean NOT NULL,
    created_at timestamptz NOT NULL DEFAULT now()
);

CREATE INDEX resource_alerts_server_id_idx ON resource_alerts (server_id);
