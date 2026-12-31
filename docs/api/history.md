# History and alerts

What a server used over days, and messages when it uses too much. Sign-in, origin checks and the error format are in
[`auth.md`](auth.md).

| Request | Needs | Success | Errors |
| --- | --- | --- | --- |
| `GET /servers/{id}/history?range=` | `console.read` | `200` `{step_seconds, samples, marks}` | `422` on `range` |
| `GET /servers/{id}/alerts` | `console.read` | `200` `Alert[]` | |
| `POST /servers/{id}/alerts` | `alerts.write` | `201` `Alert`; `{metric, percent, minutes, enabled}` | `409 conflict` past 10, `422` |
| `PATCH`, `DELETE /servers/{id}/alerts/{alert}` | `alerts.write` | `200`, `204` | `422` |

## History

- `range` is `day` (a sample for each minute), `week` (5 minutes) or `quarter` (90 days, an hour).
- A sample is `{at, cpu_percent, cpu_max, memory_bytes, memory_max, network_bytes_per_second, disk_bytes}`: averages over
  the step that begins at `at`, and the highest reading in it. `cpu_percent` is of one core.
- There is none for a time in which the server was not running or its node was away. It is a gap, not zero.
- `marks` are `{at, kind, exit_code, out_of_memory}` with `kind` `started`, `stopped` or `crashed`; the newest 500 in the range.
- Minutes are kept for 24 hours, 5 minutes for 7 days and hours for 90 days, marks for 90 days. A longer step is made from
  the shorter one before that is deleted. Neither a stop nor a crash deletes anything; deleting the server does.
- The minute that is being gathered is lost when the panel stops. Nothing else is.

## Alerts

- `metric` is `cpu`, `memory` or `disk`, `percent` 1 to 100 of the server's own limit and `minutes` 1 to 60.
- An `Alert` is `{id, metric, percent, minutes, enabled, active_since}`; `active_since` is null while it is not true.
- It becomes true when the average of every minute for `minutes` in a row was at or above `percent`. A minute without a
  sample begins the count anew. Then `resource.high` is sent once.
- It clears once a whole minute was 5 points or more below `percent`, or at 0 for a small one, or when it is changed,
  switched off or deleted. A stop or a node that is away does not clear it.
- What was already sent survives a restart of the panel.
- An alert for a metric without a limit is refused with `422` on `metric`.

`alerts.write` is a permission like the others: owners have it, members when it was given to them. Recorded in area
`settings`: `alert.create`, `alert.update` and `alert.delete`, with `details.metric`, `details.percent` and
`details.minutes`.
