-- Automations: schedules that fire when something happens to their server, and a webhook step.

ALTER TABLE schedules
    ADD COLUMN trigger text NOT NULL DEFAULT 'time'
        CHECK (trigger IN ('time', 'server.crashed', 'server.running', 'server.offline',
                           'backup.succeeded', 'backup.failed', 'resource.high')),
    ALTER COLUMN cron DROP NOT NULL,
    ALTER COLUMN time_zone DROP NOT NULL,
    ADD COLUMN conditions jsonb NOT NULL DEFAULT '[]',
    ADD COLUMN cooldown_seconds integer CHECK (cooldown_seconds BETWEEN 60 AND 86400),
    ADD COLUMN runs_per_hour smallint CHECK (runs_per_hour BETWEEN 1 AND 20),
    -- When its runs of the last hour began, and the latest one whenever that was. Kept beside
    -- the list of runs, which only has the latest 20.
    ADD COLUMN began timestamptz[] NOT NULL DEFAULT '{}',
    -- When an event past the limit of an hour was last listed as missed.
    ADD COLUMN limit_listed_at timestamptz,
    -- It has started the server, and no crash or long run has followed yet.
    ADD COLUMN revived boolean NOT NULL DEFAULT false,
    -- Crashes in a row, each soon after it started the server. At 3 it is held.
    ADD COLUMN crashes_in_a_row smallint NOT NULL DEFAULT 0,
    ADD CONSTRAINT schedules_trigger_fields CHECK (CASE WHEN trigger = 'time'
        THEN cron IS NOT NULL AND time_zone IS NOT NULL AND conditions = '[]'
             AND cooldown_seconds IS NULL AND runs_per_hour IS NULL
        ELSE cron IS NULL AND time_zone IS NULL AND next_at IS NULL
             AND cooldown_seconds IS NOT NULL AND runs_per_hour IS NOT NULL END);

ALTER TABLE schedule_tasks
    DROP CONSTRAINT schedule_tasks_kind_check,
    ADD CONSTRAINT schedule_tasks_kind_check
        CHECK (kind IN ('command', 'power', 'backup', 'extension', 'webhook')),
    ADD COLUMN id uuid NOT NULL DEFAULT gen_random_uuid() UNIQUE,
    -- Of a webhook: the address and the signing secret, encrypted and bound to the task's ID.
    -- Null once the key to them was lost.
    ADD COLUMN address bytea,
    ADD COLUMN secret bytea,
    ADD COLUMN address_hint text,
    ADD CONSTRAINT schedule_tasks_webhook CHECK (kind <> 'webhook' OR value = '');

ALTER TABLE schedule_runs
    -- The trigger that fired it. Null for one by time or by hand.
    ADD COLUMN event text,
    -- What more there is to say of that event, in the panel's own words.
    ADD COLUMN detail text;

-- The webhooks of a run as they were when it fired, as its other tasks are.
CREATE TABLE schedule_run_webhooks (
    run_id  uuid NOT NULL REFERENCES schedule_runs (id) ON DELETE CASCADE,
    task_id uuid NOT NULL,
    address bytea,
    secret  bytea,
    PRIMARY KEY (run_id, task_id)
);
