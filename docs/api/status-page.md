# Public status page

Shows people without an account which servers are up, what went wrong and what is planned. The counting, the data and the page
are part of the panel; the bundled extension `status-page` is where an admin sets it up. Errors are in [`auth.md`](auth.md).

**Nothing is public until an admin chooses it**, and what is shown is only what they typed for it.

## What is public

`GET /api/v1/status`, without sign-in: `404` unless the page is on, the extension is installed and on, and safe mode is off. The panel's page `/status` shows it.

`{title, text, updated_at, servers: [{label, state, uptime, days: [{date, uptime}]}], incidents, maintenance}`

- `label` is what the admin typed for the server. **The server's own name, its ID, address, port, node, template, owner, players, console
  and usage are never in it**, nor in an error or a header. The form begins empty and does not suggest the name.
- `state` is `up`, `starting`, `down`, `stopped` or `unknown`. A sleeping server is `up`. `stopped` is one that somebody turned off, or that is suspended;
  which of the two is not said. `down` is one that should be running and is not. `unknown` is one whose node is away.
- `uptime` is a percentage with two digits, or null without a count. `days` are the last 90 in UTC, also those with null.
- `incidents` are `{title, state, began_at, ended_at, updates: [{state, text, at}]}`, those not over and those of the last 90 days, newest first.
  `state` is `investigating`, `identified`, `watching` or `resolved`.
- `maintenance` are `{title, text, from, until}`: banners of kind `maintenance` for everyone that are not over. Only with `show_maintenance`,
  which is off at first. A banner for a node or a template is never shown.
- The answer is made at most once in 15 seconds and kept, so that visitors cost no database work. It has `Cache-Control: public, max-age=15`, and
  sets and reads no cookie. Texts are plain text.
- The page asks for nothing else but the panel's name and look, which are public already. It is not listed for search engines unless `indexed` is on.

## Counting

- Once a minute, for each chosen server: a minute that is `up` or `starting` after having been up counts as up, `down` and `unknown` as down. `stopped`, an install, a
  restore, a move and a maintenance for everyone that is shown count as neither.
- Counting begins a minute after the panel starts, so that nodes can connect again. An install, a restore or a move that has the
  server off shows as `stopped`; one that leaves it running, as a backup before a restore, shows as it is and is not counted.
- A restart of a running server shows as `starting`. A start that the panel forgot when it restarted shows as `down` until the
  node reports it.
- `uptime` is up / (up + down). Minutes in which the panel was off are not counted, and the page says since when it counts.
- It begins when the server is chosen. Taking it off deletes its counts; choosing it again begins anew. Kept for 90 days, one row for each server and day.
- Deleting a server takes it off.

## Setting it up

New grant `status`. All calls are by an admin, without a server, and not by an API key.

| `call` | Answer |
| --- | --- |
| `status.get` | `{on, title, text, show_maintenance, indexed, servers: [{id, name, label}], incidents}` |
| `status.set` `{on, title, text, show_maintenance, indexed}` | null |
| `status.servers` `{search}` | `[{id, name}]`, at most 50 |
| `status.set_servers` `{servers: [{id, label}]}` | null; in the order shown, at most 50, each label once |
| `status.incident` `{id?, title, state, text}` | its ID: opens one or adds an update |
| `status.remove_incident` `{id}` | null |

- `title` 1 to 100 characters, `text` at most 1000, `label` 1 to 64 under the rules for names, an incident's `text` 1 to 2000, at most 100 updates each.
- The page starts off, with no servers. `on` without a server is fine: it then shows only its text and incidents.
- An incident that is `resolved` can be opened again by an update.
- Removing the extension deletes all of it. Turning it off, or safe mode, takes the page away and stops the count.
- The page belongs to `status-page`: another extension with the grant is refused. `search` finds names that contain it.
- `status.get` answers at most 20 incidents, those not over first, each with its 5 newest updates, so that it fits a run's answer.
- A title has no line breaks. A change that changes nothing is not recorded.

Recorded in category `admin`: `status.settings`, `status.servers` and `status.incident`, `status.incident_remove`, with target kind `extension`.
