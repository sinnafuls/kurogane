# Schedules contract

Work that a server does at set times. Sign-in, origin checks and the error format are in [`auth.md`](auth.md);
the naming of fields is in [`servers.md`](servers.md).

## Endpoints

Under `/api/v1/servers/{id}`. Each can also answer `401`, `403` and `404`.

| Request | Permission | Success | Errors |
| --- | --- | --- | --- |
| `GET /schedules` | `schedules.read` | `200`, list of `Schedule`, oldest first | |
| `POST /schedules` | `schedules.write` | `201` `Schedule` | `409 conflict` past 50, `422` |
| `PATCH /schedules/{schedule}` | `schedules.write` | `200` `Schedule` | `422` |
| `DELETE /schedules/{schedule}` | `schedules.write` | `204` | |
| `POST /schedules/{schedule}/run` | `schedules.write` | `202` `ScheduleRun` | `409 conflict` while it is running |
| `GET /schedules/{schedule}/runs` | `schedules.read` | `200`, list of the latest 20 `ScheduleRun` | |

The body is `{name, cron, time_zone, enabled, tasks}`, and each task `{kind, value, delay_seconds}`. A
`Schedule` also has `next_at` and `last_run`.

**What a schedule may do.** It runs without a person, so whoever saves one must be able to do by hand what it
does: `console.write` for a command, `power.start`, `power.stop`, `power.restart` or `power.kill` for a power
action, `backups.create` for a backup. That holds for every task, for making, changing, turning on and running
one, else `403`. Only pausing (`{enabled: false}` alone) and deleting need no more than `schedules.write`. Once
saved, a schedule goes on when that person loses access.

**Tasks.** 1 to 20, in order. `command` follows the rules of the console; `power` is `start`, `stop`, `restart` or
`kill`; `backup` is the name of the backup, 1 to 64 characters. `delay_seconds`, 0 to 3600, counts from when the
task before it was begun, and for the first from when the schedule fires.

## Times

- `cron` has five fields: minute, hour, day of month, month, day of week. Each takes `*`, numbers, ranges, lists
  and steps, and month and day names of three letters. Sunday is 0 or 7. If both days are restricted, either one
  is enough. One that never comes, such as 30 February, is a `422` on `cron`.
- `time_zone` is an IANA name, else `422`. The time zone data is part of the panel.
- **When the clocks go forward**, a time that is skipped fires once, at the first moment after the gap. Several
  that are skipped fire once together.
- **When they go back**, a time that comes twice fires the first time only. If the hour field begins with `*`, the
  schedule follows the clock as it runs, and fires in both hours.
- Each time fires once. The database allows one run for each schedule and time, also with a restart in between.
- While the panel was off, the latest time that was missed fires late if it is no more than 10 minutes ago.
  Otherwise it is listed as `missed`, once, however many there were.
- A time that comes while the schedule is still running is `missed`.

## Runs

A run is `running`, `succeeded`, `failed` or `missed`. A task that cannot be done, such as a command to a server
that is off or anything while the node is offline, fails the run, and the tasks after it are not done. `error`
names the task and why. A backup task has succeeded once the backup has begun.

A restart of the panel goes on with the next task. A task that was begun just before is not sent again: it may
be lost, but never happens twice. A suspended server's schedules do not fire, and its times are not listed as
missed.

## Recorded

In area `settings`: `schedule.create`, `schedule.update`, `schedule.delete`, `schedule.run`. What a schedule does is
recorded as the panel's own (`system`) `power.*`, `console.command` or `backup.create`, with `details.schedule`, the schedule's
name. For `schedule.*` the target is the server, and `details.name` the schedule's name. `schedule.update` also has
`enabled` when that changed.
